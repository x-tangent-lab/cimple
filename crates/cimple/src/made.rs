//! The machine that the steps of a change make: its text, as a machine
//! file, and the flat machine that runs.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use machine::syntax::{
    Argument, Arm, Body, Cap, Definition, Dep, Ending, Field, Head, Imported, Limit, Literal,
    MachineDefinition, Module, ModulePath, Parameter, Pattern, PatternField, Place,
    StateDefinition, States, Step as MachineStep, Target, Term, TypeBody, TypeDefinition,
    TypeExpression, TypeField, TypeParameter, Use,
};
use machine::{Diagnostic, Does, Flat, Program};

use crate::order::{self, Scheduled};
use crate::plan::Plan;
use crate::steps::{
    FieldType, FinallyOn, Foreach, ForeachFormat, Guard, Segment, SkipOn, Step, Steps,
    TemplateSpec, WHOLE, parse_template,
};

/// Which execution phase [`Steps::machine_for_phase`] compiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum MachinePhase {
    /// The main and `finally` step DAG (default).
    #[default]
    Main,
    /// The pre-execution conditional-guard evaluation machine (`guard.files`).
    Guard,
}

/// Role of a `Does::Work` state inside a compiled [`Made`] flat machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkRole {
    /// The step's main command (`run` or `exec`).
    Step,
    /// The step's runtime guard (`guard.run` or `guard.exec`).
    Guard,
    /// The discovery command of a dynamic `foreach` step (`foreach.run` or `foreach.exec`).
    Discover,
    /// One parallel item invocation inside a dynamic `foreach` fan-out.
    ForeachItem,
}

/// Ownership and role of one `Does::Work` state in `Made::flat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StateWork {
    pub(crate) step: String,
    pub(crate) role: WorkRole,
}

/// Per-step execution metadata carried alongside the compiled flat machine.
#[derive(Debug, Clone)]
pub(crate) struct StepMeta {
    pub(crate) dir: Option<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) retries: u32,
    pub(crate) allow_failure: bool,
    pub(crate) guard_skip: Option<SkipOn>,
    pub(crate) guard_matched_files: Vec<String>,
    pub(crate) foreach: Option<Foreach>,
}

/// A compiled `machine` representing the needed steps and their DAG order.
///
/// Built by [`Steps::machine`], [`Steps::machine_with`],
/// [`Steps::machine_for_plan`], or [`Steps::machine_for_phase`], and executed
/// via [`Made::run`], [`Made::run_with`], [`Made::run_report`], or
/// [`Steps::run_plan`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Made {
    /// Canonical `.machine` source text formatted by `machine::format_module`.
    pub text: String,
    /// Names of the steps included in this machine, sorted alphabetically.
    pub steps: Vec<String>,
    pub(crate) flat: Flat,
    pub(crate) state_work: BTreeMap<String, StateWork>,
    pub(crate) foreach_prefixes: Vec<(String, String)>,
    pub(crate) step_meta: BTreeMap<String, StepMeta>,
    pub(crate) main_steps: BTreeSet<String>,
    pub(crate) failure_only: BTreeSet<String>,
    pub(crate) main_order: Vec<String>,
    pub(crate) finally_order: Vec<String>,
    pub(crate) deps: BTreeMap<String, Vec<String>>,
    pub(crate) hard_deps: BTreeMap<String, Vec<String>>,
    pub(crate) is_guard_phase: bool,
}

impl Steps {
    /// Compiles the steps named by `needed` into a [`Made`] machine, or
    /// returns `Ok(None)` when `needed` is empty.
    ///
    /// Equivalent to [`Steps::machine_with`] with `fail_fast = false`.
    ///
    /// # Errors
    ///
    /// Returns an error if `needed` names an unknown step or if `machine`
    /// rejects the generated module.
    pub fn machine<'a>(
        &self,
        needed: impl IntoIterator<Item = &'a str>,
    ) -> Result<Option<Made>, Vec<String>> {
        self.machine_with(needed, false)
    }

    /// Compiles the steps named by `needed` into a [`Made`] machine, or
    /// returns `Ok(None)` when `needed` is empty.
    ///
    /// When two or more steps are needed, they form one static dependency
    /// graph under `all(...)` (or `fail-fast(...)` when `fail_fast` is `true`)
    /// in wave/topological order, with minimal `<` edges between steps. Any
    /// step omitted from `needed` is bypassed transitively: steps waiting on
    /// it still wait on its included ancestors.
    ///
    /// # Errors
    ///
    /// Returns an error if `needed` names an unknown step or if `machine`
    /// rejects the generated module during formatting, loading, flattening,
    /// or checking.
    pub fn machine_with<'a>(
        &self,
        needed: impl IntoIterator<Item = &'a str>,
        fail_fast: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        let needed_raw: BTreeSet<&str> = needed.into_iter().collect();
        let active_guards: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| self.has_unconditional_guard(name))
            .collect();
        self.compile_machine(needed_raw, &active_guards, fail_fast, false)
    }

    /// Compiles the scheduled main and `finally` steps from a [`Plan`] into a
    /// [`Made`] machine, activating inline unconditional `guard` states where
    /// [`StepPlan::guarded`](crate::StepPlan::guarded) is `true`.
    ///
    /// Returns `Ok(None)` when `plan.order` is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if `plan` names an unknown step or if `machine`
    /// rejects the generated module.
    pub fn machine_for_plan(
        &self,
        plan: &Plan,
        fail_fast: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        self.compile_main_for_run(plan, fail_fast, false)
    }

    /// Compiles either the pre-execution conditional-guard phase
    /// ([`MachinePhase::Guard`]) or the main and `finally` DAG
    /// ([`MachinePhase::Main`]) for `plan`.
    ///
    /// Returns `Ok(None)` when the requested phase has no steps to run.
    ///
    /// # Errors
    ///
    /// Returns an error if `plan` names an unknown step or if `machine`
    /// rejects the generated module.
    pub fn machine_for_phase(
        &self,
        plan: &Plan,
        phase: MachinePhase,
        fail_fast: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        match phase {
            MachinePhase::Main => self.machine_for_plan(plan, fail_fast),
            MachinePhase::Guard => {
                self.compile_guard_machine(&plan.pending_guards, plan, fail_fast)
            }
        }
    }

    /// Internal entry point used by [`Steps::run_plan`] once conditional guards
    /// have resolved, propagating whether any main step already failed during
    /// the guard phase so `finally` `on = "failure"` steps still execute.
    pub(crate) fn compile_main_for_run(
        &self,
        plan: &Plan,
        fail_fast: bool,
        prior_main_failed: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        let needed_raw: BTreeSet<&str> = plan.order.iter().map(String::as_str).collect();
        let active_guards: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| plan.steps.get(*name).is_some_and(|step| step.guarded))
            .collect();
        self.compile_machine(needed_raw, &active_guards, fail_fast, prior_main_failed)
    }

    /// Compiles a standalone Phase 0 guard-evaluation machine for every step in
    /// `pending` (the exact undecided conditional guard set `U`), or returns
    /// `Ok(None)` when `pending` is empty.
    pub(crate) fn compile_guard_machine(
        &self,
        pending: &[String],
        plan: &Plan,
        fail_fast: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        if pending.is_empty() {
            return Ok(None);
        }
        let mut names: BTreeSet<&str> = BTreeSet::new();
        for name in pending {
            let Some(step) = self.all().get(name.as_str()) else {
                return Err(vec![format!("`{name}` is not a step")]);
            };
            if step.guard.is_none() {
                return Err(vec![format!("`{name}` has no `guard`")]);
            }
            names.insert(name.as_str());
        }

        let mut step_meta = BTreeMap::new();
        let mut def_map: BTreeMap<String, MachineDefinition> = BTreeMap::new();
        let mut reserved_names: BTreeSet<String> = names.iter().map(|&n| n.to_owned()).collect();
        reserved_names.insert(WHOLE.to_owned());

        let mut any_can_fail = false;
        for &name in &names {
            let step = &self.all()[name];
            let guard = step.guard.as_ref().expect("checked guard present");
            let skip = self.guard_skip(name).expect("validated skip_on");
            let guard_timeout = self.guard_timeout(name);
            let allow_failure = step.allows_failure();
            let matched_files = plan
                .steps
                .get(name)
                .map(|sp| sp.guard_files.clone())
                .unwrap_or_default();
            step_meta.insert(
                name.to_owned(),
                StepMeta {
                    dir: step.dir.clone(),
                    env: step.env.clone(),
                    retries: 0,
                    allow_failure,
                    guard_skip: Some(skip.clone()),
                    guard_matched_files: matched_files,
                    foreach: None,
                },
            );
            let (def, can_fail) = build_guard_only_machine(
                name,
                GuardSpec {
                    step: guard_work(guard),
                    timeout: guard_timeout,
                    skip,
                },
                allow_failure,
            );
            any_can_fail |= can_fail;
            def_map.insert(name.to_owned(), def);
        }

        let ordered_names: Vec<&str> = names.iter().copied().collect();
        let mut definitions: Vec<Definition> =
            def_map.into_values().map(Definition::Machine).collect();
        let whole = if ordered_names.len() == 1 {
            call(ordered_names[0])
        } else {
            let comb_name = if !any_can_fail {
                let n = unique_machine_name("run-all-ok", &mut reserved_names);
                definitions.push(Definition::Machine(guarded_combinator(&n, false, false)));
                n
            } else if fail_fast {
                let n = unique_machine_name("run-fail-fast", &mut reserved_names);
                definitions.push(Definition::Machine(guarded_combinator(&n, true, true)));
                n
            } else {
                let n = unique_machine_name("run-all", &mut reserved_names);
                definitions.push(Definition::Machine(guarded_combinator(&n, false, true)));
                n
            };
            let branches: Vec<Term> = ordered_names.iter().map(|&n| call(n)).collect();
            Term::Name {
                module: None,
                name: comb_name,
                arguments: Some(vec![Argument::Given(Term::Side(branches))]),
                place: Place::default(),
            }
        };
        definitions.push(Definition::Machine(MachineDefinition {
            name: WHOLE.to_owned(),
            type_parameters: Vec::new(),
            parameters: Vec::new(),
            ends: None,
            body: Body::Step(MachineStep::Run(whole)),
            place: Place::default(),
        }));

        let module = Module {
            uses: Vec::new(),
            definitions,
        };
        let text = machine::format_module(&module).map_err(|wrong| vec![wrong.to_string()])?;
        let refused = |mut wrong: Vec<String>| {
            wrong.push(format!("in the guard machine of the steps:\n{text}"));
            wrong
        };
        let program =
            Program::of(module, &BTreeMap::new()).map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let checked = diagnostics(program.check(Some(WHOLE), &BTreeMap::new()));
        if !checked.is_empty() {
            return Err(refused(checked));
        }
        let flat = program
            .flatten(Some(WHOLE), &BTreeMap::new())
            .map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let mut wrong = diagnostics(flat.check());
        wrong.extend(flat.shell_check());
        if !wrong.is_empty() {
            return Err(refused(wrong));
        }

        let fake_sched: Vec<Scheduled<'_>> = ordered_names
            .iter()
            .map(|&step| Scheduled {
                step,
                wave: 0,
                hard: Vec::new(),
                soft: Vec::new(),
                after: Vec::new(),
            })
            .collect();
        let guarded_set: BTreeSet<&str> = names.clone();
        let empty_dynamic = BTreeSet::new();
        let mut state_work = BTreeMap::new();
        let mut foreach_prefixes = Vec::new();
        index_work_states(
            &flat,
            &fake_sched,
            &guarded_set,
            &empty_dynamic,
            &mut state_work,
            &mut foreach_prefixes,
        );

        let steps: Vec<String> = ordered_names.iter().map(|&n| n.to_owned()).collect();
        let main_steps: BTreeSet<String> = ordered_names
            .iter()
            .copied()
            .filter(|n| self.finally_on(n).is_none())
            .map(str::to_owned)
            .collect();
        Ok(Some(Made {
            text,
            steps: steps.clone(),
            flat,
            state_work,
            foreach_prefixes,
            step_meta,
            main_steps,
            failure_only: BTreeSet::new(),
            main_order: steps,
            finally_order: Vec::new(),
            deps: BTreeMap::new(),
            hard_deps: BTreeMap::new(),
            is_guard_phase: true,
        }))
    }

    fn compile_machine(
        &self,
        needed_raw: BTreeSet<&str>,
        active_guards: &BTreeSet<&str>,
        fail_fast: bool,
        prior_main_failed: bool,
    ) -> Result<Option<Made>, Vec<String>> {
        if needed_raw.is_empty() {
            return Ok(None);
        }

        // Validate every step name first, then partition into main vs finally phases.
        for &name in &needed_raw {
            if !self.all().contains_key(name) {
                return Err(vec![format!("`{name}` is not a step")]);
            }
        }
        let main_set: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| self.finally_on(name).is_none())
            .collect();
        let always_set: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| self.finally_on(name) == Some(FinallyOn::Always))
            .collect();
        let main_can_fail = prior_main_failed
            || main_set
                .iter()
                .any(|name| !self.all()[*name].allows_failure());
        let failure_set: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| main_can_fail && self.finally_on(name) == Some(FinallyOn::Failure))
            .collect();
        let needed: BTreeSet<&str> = main_set
            .iter()
            .chain(&always_set)
            .chain(&failure_set)
            .copied()
            .collect();
        if needed.is_empty() {
            return Ok(None);
        }

        let main_ordered = order::dag(&main_set, self.waits(), self.pulls_closure());
        let always_ordered = order::dag(&always_set, self.waits(), self.pulls_closure());
        let fail_cleanup_set: BTreeSet<&str> = always_set.union(&failure_set).copied().collect();
        let fail_cleanup_ordered =
            order::dag(&fail_cleanup_set, self.waits(), self.pulls_closure());

        // Compute which steps can emit `skipped` (directly via an active
        // unconditional guard or transitively through pulling `hard` edges)
        // and which intermediate pulling steps must emit `skipped` explicitly
        // via synchronous `match` because a downstream soft edge reads them.
        let mut is_skippable: BTreeSet<&str> = BTreeSet::new();
        let mut needs_explicit_skip: BTreeSet<&str> = BTreeSet::new();
        for ordered in [&main_ordered, &always_ordered, &fail_cleanup_ordered] {
            for item in ordered {
                let direct =
                    active_guards.contains(item.step) && self.all()[item.step].guard.is_some();
                if direct || item.hard.iter().any(|u| is_skippable.contains(u)) {
                    is_skippable.insert(item.step);
                }
            }
            for item in ordered.iter().rev() {
                for &u in &item.soft {
                    if is_skippable.contains(u) {
                        needs_explicit_skip.insert(u);
                    }
                }
                if needs_explicit_skip.contains(item.step) {
                    for &u in &item.hard {
                        if is_skippable.contains(u) {
                            needs_explicit_skip.insert(u);
                        }
                    }
                }
            }
        }

        // Build per-step value-passing gate parameter lists `(pred_name, PARAM)`
        // for any step in `needs_explicit_skip` that has skippable pulling preds.
        let mut gate_params: BTreeMap<&str, Vec<(&str, String)>> = BTreeMap::new();
        for item in main_ordered
            .iter()
            .chain(&always_ordered)
            .chain(&fail_cleanup_ordered)
        {
            if gate_params.contains_key(item.step) || !needs_explicit_skip.contains(item.step) {
                continue;
            }
            let skippable_hard: Vec<&str> = item
                .hard
                .iter()
                .copied()
                .filter(|u| is_skippable.contains(u))
                .collect();
            if !skippable_hard.is_empty() {
                let params = unique_gate_params(&self.all()[item.step].run, skippable_hard.len());
                gate_params.insert(item.step, skippable_hard.into_iter().zip(params).collect());
            }
        }

        // Collect metadata + template groups for active steps.
        let mut step_meta = BTreeMap::new();
        let mut by_template: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for &name in &needed {
            let step = &self.all()[name];
            let guard_active = active_guards.contains(name) && step.guard.is_some();
            let has_gates = gate_params.contains_key(name);
            step_meta.insert(
                name.to_owned(),
                StepMeta {
                    dir: step.dir.clone(),
                    env: step.env.clone(),
                    retries: step.retries.unwrap_or(0),
                    allow_failure: step.allows_failure(),
                    guard_skip: guard_active
                        .then(|| self.guard_skip(name).expect("validated").clone()),
                    guard_matched_files: Vec::new(),
                    foreach: step.foreach.clone(),
                },
            );
            if !guard_active
                && !has_gates
                && step.foreach.is_none()
                && let Some(binding) = self.binding(name)
            {
                by_template
                    .entry(binding.template.as_str())
                    .or_default()
                    .push(name);
            }
        }

        // Decide which matrix templates compile to one shared parameterized
        // machine definition (`template(PARAM, ...) = ...` or nominal record
        // `template(ROW: TemplateRow) = ...`) vs concrete per-instance
        // definitions (for guarded/gated/dynamic instances or multi-command `run` with quotes).
        let mut shared_templates: BTreeMap<&str, SharedTemplate> = BTreeMap::new();
        let mut used_types: BTreeSet<String> = BTreeSet::new();
        for (&tmpl_name, instances) in &by_template {
            let spec = self.template_spec(tmpl_name).expect("validated template");
            let used = used_command_params(spec);
            if can_parameterize(self, spec, instances, &used) {
                shared_templates.insert(
                    tmpl_name,
                    build_shared_template(tmpl_name, spec, &used, &mut used_types),
                );
            }
        }

        let mut reserved_names: BTreeSet<String> = needed.iter().map(|&k| k.to_owned()).collect();
        reserved_names.extend(shared_templates.keys().map(|&k| k.to_owned()));
        reserved_names.insert(WHOLE.to_owned());

        let mut need_all = false;
        let mut need_fail_fast = false;

        // Emit record type definitions first, then machine definitions in
        // sorted name order (templates and plain/concrete steps).
        let mut type_defs: Vec<Definition> = Vec::new();
        let mut def_map: BTreeMap<String, MachineDefinition> = BTreeMap::new();
        for (&tmpl_name, shared) in &shared_templates {
            let spec = self.template_spec(tmpl_name).expect("validated template");
            if let Some(record) = &shared.row_record {
                type_defs.push(Definition::Type(TypeDefinition {
                    name: record.type_name.clone(),
                    body: TypeBody::Record(
                        record
                            .fields
                            .iter()
                            .map(|(_, field)| Field {
                                name: field.clone(),
                                ty: TypeExpression::Text,
                            })
                            .collect(),
                    ),
                    place: Place::default(),
                }));
            }
            def_map.insert(
                tmpl_name.to_owned(),
                template_machine(tmpl_name, spec, shared),
            );
        }
        for &name in &needed {
            let step = &self.all()[name];
            let guard_active = active_guards.contains(name) && step.guard.is_some();
            let gates: Vec<String> = gate_params
                .get(name)
                .map(|list| list.iter().map(|(_, p)| p.clone()).collect())
                .unwrap_or_default();
            if !guard_active
                && gates.is_empty()
                && step.foreach.is_none()
                && let Some(binding) = self.binding(name)
                && shared_templates.contains_key(binding.template.as_str())
            {
                continue;
            }
            let timeout = self.timeout(name);
            let guard_spec = guard_active.then(|| GuardSpec {
                step: guard_work(step.guard.as_ref().expect("guard present")),
                timeout: self.guard_timeout(name),
                skip: self.guard_skip(name).expect("validated skip_on"),
            });
            if let Some(foreach) = &step.foreach {
                let use_ff = fail_fast && self.finally_on(name).is_none();
                if use_ff {
                    need_fail_fast = true;
                } else {
                    need_all = true;
                }
                let built = build_foreach_step_machine(
                    name,
                    step,
                    foreach,
                    timeout,
                    self.foreach_timeout(name),
                    guard_spec,
                    &gates,
                    use_ff,
                    &mut used_types,
                    &mut reserved_names,
                );
                if let Some(ty_def) = built.item_type {
                    type_defs.push(Definition::Type(ty_def));
                }
                def_map.insert(built.worker.name.clone(), built.worker);
                def_map.insert(name.to_owned(), built.outer);
            } else {
                def_map.insert(
                    name.to_owned(),
                    step_machine(name, step, timeout, guard_spec, &gates),
                );
            }
        }
        let mut definitions: Vec<Definition> = type_defs;
        definitions.extend(def_map.into_values().map(Definition::Machine));

        let step_call = |name: &str, labeled: bool| -> Term {
            let step = &self.all()[name];
            let guard_active = active_guards.contains(name) && step.guard.is_some();
            if let Some(gates) = gate_params.get(name) {
                let args = gates
                    .iter()
                    .map(|(_, param)| {
                        Argument::Given(Term::Value {
                            name: param.clone(),
                            field: None,
                            place: Place::default(),
                        })
                    })
                    .collect();
                return Term::Name {
                    module: None,
                    name: name.to_owned(),
                    arguments: Some(args),
                    place: Place::default(),
                };
            }
            if !guard_active
                && step.foreach.is_none()
                && let Some(binding) = self.binding(name)
                && let Some(shared) = shared_templates.get(binding.template.as_str())
            {
                let mut args_vec = Vec::with_capacity(
                    shared.axis_params.len() + usize::from(shared.row_record.is_some()),
                );
                for param in &shared.axis_params {
                    let val = binding.args[param].replace("{{", "{{{{");
                    args_vec.push(Argument::Given(Term::Text(val)));
                }
                if let Some(record) = &shared.row_record {
                    let fields = record
                        .fields
                        .iter()
                        .map(|(param, _)| {
                            let val = binding.args[param].replace("{{", "{{{{");
                            Argument::Given(Term::Text(val))
                        })
                        .collect();
                    args_vec.push(Argument::Given(Term::Record {
                        ty: record.type_name.clone(),
                        arguments: fields,
                        place: Place::default(),
                    }));
                }
                let arguments = (!args_vec.is_empty()).then_some(args_vec);
                let invoke = Term::Name {
                    module: None,
                    name: binding.template.clone(),
                    arguments,
                    place: Place::default(),
                };
                if labeled {
                    Term::Labeled {
                        label: name.to_owned(),
                        term: Box::new(invoke),
                        place: Place::default(),
                    }
                } else {
                    invoke
                }
            } else {
                call(name)
            }
        };

        let mut helper_defs: Vec<MachineDefinition> = Vec::new();
        let mut run_all_name: Option<String> = None;
        let mut run_ff_name: Option<String> = None;
        let mut run_ok_name: Option<String> = None;

        let mut phase_term =
            |ordered: &[Scheduled<'_>], use_fail_fast: bool, phase_can_fail: bool| -> Term {
                if ordered.len() == 1 {
                    return step_call(ordered[0].step, false);
                }
                let has_skippable = ordered.iter().any(|item| is_skippable.contains(item.step));
                let combinator = if has_skippable {
                    if !phase_can_fail {
                        run_ok_name
                            .get_or_insert_with(|| {
                                let name = unique_machine_name("run-all-ok", &mut reserved_names);
                                helper_defs.push(guarded_combinator(&name, false, false));
                                name
                            })
                            .clone()
                    } else if use_fail_fast {
                        run_ff_name
                            .get_or_insert_with(|| {
                                let name =
                                    unique_machine_name("run-fail-fast", &mut reserved_names);
                                helper_defs.push(guarded_combinator(&name, true, true));
                                name
                            })
                            .clone()
                    } else {
                        run_all_name
                            .get_or_insert_with(|| {
                                let name = unique_machine_name("run-all", &mut reserved_names);
                                helper_defs.push(guarded_combinator(&name, false, true));
                                name
                            })
                            .clone()
                    }
                } else if use_fail_fast {
                    need_fail_fast = true;
                    "fail-fast".to_owned()
                } else {
                    need_all = true;
                    "all".to_owned()
                };
                let branches: Vec<Term> = ordered
                    .iter()
                    .map(|item| {
                        let term = step_call(item.step, true);
                        let gates_for_step = gate_params.get(item.step);
                        let mut deps: Vec<Dep> = Vec::with_capacity(item.after.len());
                        for &dep in &item.after {
                            let is_hard = item.hard.contains(&dep);
                            let when = if is_hard {
                                if let Some((_, param)) = gates_for_step
                                    .and_then(|list| list.iter().find(|(p, _)| *p == dep))
                                {
                                    vec![
                                        Pattern::Outcome {
                                            head: Head::Ok,
                                            fields: None,
                                            bind: Some(param.clone()),
                                        },
                                        Pattern::Outcome {
                                            head: Head::Named("skipped".to_owned()),
                                            fields: None,
                                            bind: Some(param.clone()),
                                        },
                                    ]
                                } else {
                                    Vec::new()
                                }
                            } else if is_skippable.contains(dep) {
                                vec![
                                    Pattern::Outcome {
                                        head: Head::Ok,
                                        fields: None,
                                        bind: None,
                                    },
                                    Pattern::Outcome {
                                        head: Head::Named("skipped".to_owned()),
                                        fields: None,
                                        bind: None,
                                    },
                                ]
                            } else {
                                Vec::new()
                            };
                            deps.push(Dep::Branch {
                                name: dep.to_owned(),
                                when,
                                place: Place::default(),
                            });
                        }
                        match deps.len() {
                            0 => term,
                            1 => Term::After {
                                term: Box::new(term),
                                after: deps.pop().expect("len 1"),
                                place: Place::default(),
                            },
                            _ => Term::After {
                                term: Box::new(term),
                                after: Dep::All(deps),
                                place: Place::default(),
                            },
                        }
                    })
                    .collect();
                Term::Name {
                    module: None,
                    name: combinator,
                    arguments: Some(vec![Argument::Given(Term::Side(branches))]),
                    place: Place::default(),
                }
            };

        let always_can_fail = always_set
            .iter()
            .any(|name| !self.all()[*name].allows_failure());
        let fail_cleanup_can_fail = fail_cleanup_set
            .iter()
            .any(|name| !self.all()[*name].allows_failure());

        let phase_can_skip_directly = |ordered: &[Scheduled<'_>]| -> bool {
            ordered.len() == 1 && is_skippable.contains(ordered[0].step)
        };

        let two_phase = !main_ordered.is_empty() && !fail_cleanup_ordered.is_empty();
        let check_def = if !two_phase {
            let (ordered, use_ff, can_fail) = if !main_ordered.is_empty() {
                (&main_ordered, fail_fast, main_can_fail)
            } else if prior_main_failed && !fail_cleanup_ordered.is_empty() {
                (&fail_cleanup_ordered, false, fail_cleanup_can_fail)
            } else {
                (&always_ordered, false, always_can_fail)
            };
            let whole = phase_term(ordered, use_ff, can_fail);
            MachineDefinition {
                name: WHOLE.to_owned(),
                type_parameters: Vec::new(),
                parameters: Vec::new(),
                ends: None,
                body: Body::Step(MachineStep::Run(whole)),
                place: Place::default(),
            }
        } else {
            let main_term = phase_term(&main_ordered, fail_fast, main_can_fail);
            let ok_end = || Target::End {
                levels: 1,
                ending: Some(Ending::Outcome {
                    head: Head::Ok,
                    values: Vec::new(),
                }),
            };
            let fail_end = || Target::End {
                levels: 1,
                ending: Some(Ending::Outcome {
                    head: Head::Fail,
                    values: vec![call("failed")],
                }),
            };
            let outcome_arm = |head: Head, target: Target| Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head,
                    fields: None,
                    bind: None,
                }],
                target,
                place: Place::default(),
            };
            let ok_or_skipped_arm = |can_skip: bool, target: Target| {
                let mut patterns = vec![Pattern::Outcome {
                    head: Head::Ok,
                    fields: None,
                    bind: None,
                }];
                if can_skip {
                    patterns.push(Pattern::Outcome {
                        head: Head::Named("skipped".to_owned()),
                        fields: None,
                        bind: None,
                    });
                }
                Arm {
                    early: false,
                    patterns,
                    target,
                    place: Place::default(),
                }
            };

            // If a main step already failed during the guard phase, main's
            // `@ok` arm ALSO routes directly to `finally-fail` so `on = "failure"`
            // steps always run even if the remaining main steps pass!
            let mut states = Vec::new();
            let main_ok_target = if prior_main_failed {
                Target::State {
                    name: "finally-fail".to_owned(),
                    arguments: Vec::new(),
                }
            } else if always_ordered.is_empty() {
                ok_end()
            } else {
                Target::State {
                    name: "finally-pass".to_owned(),
                    arguments: Vec::new(),
                }
            };
            let main_can_fail_here = main_set
                .iter()
                .any(|name| !self.all()[*name].allows_failure());
            let mut main_arms = vec![ok_or_skipped_arm(
                phase_can_skip_directly(&main_ordered),
                main_ok_target,
            )];
            if main_can_fail_here {
                main_arms.push(outcome_arm(
                    Head::Fail,
                    Target::State {
                        name: "finally-fail".to_owned(),
                        arguments: Vec::new(),
                    },
                ));
            }
            states.push(StateDefinition {
                name: "main".to_owned(),
                parameters: Vec::new(),
                cap: None,
                limit: None,
                step: MachineStep::Run(main_term),
                arms: main_arms,
                place: Place::default(),
            });
            if !prior_main_failed && !always_ordered.is_empty() {
                let always_term = phase_term(&always_ordered, false, always_can_fail);
                let mut pass_arms = vec![ok_or_skipped_arm(
                    phase_can_skip_directly(&always_ordered),
                    ok_end(),
                )];
                if always_can_fail {
                    pass_arms.push(outcome_arm(Head::Fail, fail_end()));
                }
                states.push(StateDefinition {
                    name: "finally-pass".to_owned(),
                    parameters: Vec::new(),
                    cap: None,
                    limit: None,
                    step: MachineStep::Run(always_term),
                    arms: pass_arms,
                    place: Place::default(),
                });
            }
            if main_can_fail {
                let fail_cleanup_term =
                    phase_term(&fail_cleanup_ordered, false, fail_cleanup_can_fail);
                let mut fail_arms = vec![ok_or_skipped_arm(
                    phase_can_skip_directly(&fail_cleanup_ordered),
                    fail_end(),
                )];
                if fail_cleanup_can_fail {
                    fail_arms.push(outcome_arm(Head::Fail, fail_end()));
                }
                states.push(StateDefinition {
                    name: "finally-fail".to_owned(),
                    parameters: Vec::new(),
                    cap: None,
                    limit: None,
                    step: MachineStep::Run(fail_cleanup_term),
                    arms: fail_arms,
                    place: Place::default(),
                });
            }

            let can_end_ok = !prior_main_failed;
            let can_end_fail = main_can_fail || always_can_fail;
            let ok_out = TypeExpression::Outcome {
                head: Head::Ok,
                fields: None,
            };
            let fail_out = TypeExpression::Outcome {
                head: Head::Fail,
                fields: Some(vec![TypeField::Literal(Literal::Word("failed".to_owned()))]),
            };
            let ends = match (can_end_ok, can_end_fail) {
                (true, true) => TypeExpression::Union(vec![ok_out, fail_out]),
                (true, false) => ok_out,
                (false, _) => fail_out,
            };
            MachineDefinition {
                name: WHOLE.to_owned(),
                type_parameters: Vec::new(),
                parameters: Vec::new(),
                ends: Some(ends),
                body: Body::States(States {
                    shared: Vec::new(),
                    states,
                    inner: Vec::new(),
                }),
                place: Place::default(),
            }
        };

        let mut imported = Vec::new();
        if need_all {
            imported.push(Imported {
                name: "all".to_owned(),
                alias: None,
                place: Place::default(),
            });
        }
        if need_fail_fast {
            imported.push(Imported {
                name: "fail-fast".to_owned(),
                alias: None,
                place: Place::default(),
            });
        }
        let uses = if imported.is_empty() {
            Vec::new()
        } else {
            vec![Use {
                path: ModulePath {
                    dots: 0,
                    parts: vec!["std".to_owned()],
                },
                alias: None,
                names: imported,
                place: Place::default(),
            }]
        };
        definitions.extend(helper_defs.into_iter().map(Definition::Machine));
        definitions.push(Definition::Machine(check_def));

        let module = Module { uses, definitions };
        let text = machine::format_module(&module).map_err(|wrong| vec![wrong.to_string()])?;
        // What the machine language refuses in the machine, with its text.
        let refused = |mut wrong: Vec<String>| {
            wrong.push(format!("in the machine of the steps:\n{text}"));
            wrong
        };
        let program =
            Program::of(module, &BTreeMap::new()).map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let checked = diagnostics(program.check(Some(WHOLE), &BTreeMap::new()));
        if !checked.is_empty() {
            return Err(refused(checked));
        }
        let flat = program
            .flatten(Some(WHOLE), &BTreeMap::new())
            .map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let mut wrong = diagnostics(flat.check());
        wrong.extend(flat.shell_check());
        if !wrong.is_empty() {
            return Err(refused(wrong));
        }
        let guarded_set: BTreeSet<&str> = needed
            .iter()
            .copied()
            .filter(|name| active_guards.contains(name) && self.all()[*name].guard.is_some())
            .collect();
        let dynamic_set: BTreeSet<&str> = needed
            .iter()
            .copied()
            .filter(|name| self.all()[*name].foreach.is_some())
            .collect();
        let mut state_work = BTreeMap::new();
        let mut foreach_prefixes = Vec::new();
        if !two_phase {
            let ordered = if !main_ordered.is_empty() {
                &main_ordered
            } else if prior_main_failed && !fail_cleanup_ordered.is_empty() {
                &fail_cleanup_ordered
            } else {
                &always_ordered
            };
            index_work_states(
                &flat,
                ordered,
                &guarded_set,
                &dynamic_set,
                &mut state_work,
                &mut foreach_prefixes,
            );
        } else {
            index_phase_states(
                &flat,
                "main",
                &main_ordered,
                &guarded_set,
                &dynamic_set,
                &mut state_work,
                &mut foreach_prefixes,
            );
            if !prior_main_failed && !always_ordered.is_empty() {
                index_phase_states(
                    &flat,
                    "finally-pass",
                    &always_ordered,
                    &guarded_set,
                    &dynamic_set,
                    &mut state_work,
                    &mut foreach_prefixes,
                );
            }
            if main_can_fail {
                index_phase_states(
                    &flat,
                    "finally-fail",
                    &fail_cleanup_ordered,
                    &guarded_set,
                    &dynamic_set,
                    &mut state_work,
                    &mut foreach_prefixes,
                );
            }
        }

        let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut hard_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in main_ordered
            .iter()
            .chain(&always_ordered)
            .chain(&fail_cleanup_ordered)
        {
            deps.entry(item.step.to_owned())
                .or_default()
                .extend(item.after.iter().map(|&dep| dep.to_owned()));
            hard_deps
                .entry(item.step.to_owned())
                .or_default()
                .extend(item.hard.iter().map(|&dep| dep.to_owned()));
        }
        for list in deps.values_mut().chain(hard_deps.values_mut()) {
            list.sort();
            list.dedup();
        }
        let main_order = main_ordered
            .iter()
            .map(|item| item.step.to_owned())
            .collect();
        let finally_order = if !fail_cleanup_ordered.is_empty() {
            fail_cleanup_ordered
                .iter()
                .map(|item| item.step.to_owned())
                .collect()
        } else {
            always_ordered
                .iter()
                .map(|item| item.step.to_owned())
                .collect()
        };

        let steps = needed.iter().map(|&name| name.to_owned()).collect();
        let main_steps = main_set.into_iter().map(str::to_owned).collect();
        let failure_only = failure_set.into_iter().map(str::to_owned).collect();
        Ok(Some(Made {
            text,
            steps,
            flat,
            state_work,
            foreach_prefixes,
            step_meta,
            main_steps,
            failure_only,
            main_order,
            finally_order,
            deps,
            hard_deps,
            is_guard_phase: false,
        }))
    }
}

/// Active runtime guard specification passed to [`build_step_machine`].
struct GuardSpec<'a> {
    step: MachineStep,
    timeout: Option<Duration>,
    skip: &'a SkipOn,
}

/// Picks `count` uppercase parameter names for synchronous skip-gate
/// forwarding that avoid colliding with shell variables referenced in `run`.
fn unique_gate_params(run: &[String], count: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(count);
    let mut n = 0usize;
    while out.len() < count {
        let candidate = format!("GATE_{n}");
        n += 1;
        if !run.iter().any(|cmd| cmd.contains(&candidate)) {
            out.push(candidate);
        }
    }
    out
}

/// Outcome union type `@ok(...) | skipped` carried by skip-gate parameters.
fn gate_param_type() -> TypeExpression {
    TypeExpression::Union(vec![
        TypeExpression::Outcome {
            head: Head::Ok,
            fields: Some(vec![TypeField::Rest]),
        },
        TypeExpression::Outcome {
            head: Head::Named("skipped".to_owned()),
            fields: None,
        },
    ])
}

/// Builds synchronous `match GATE_i` states checking each pulling predecessor's
/// outcome in order (`skipped -> ^skipped`, `@ok -> next_state`), ending at
/// `after_gates`.
fn build_gate_match_states(gates: &[String], after_gates: &str) -> Vec<StateDefinition> {
    let mut states = Vec::with_capacity(gates.len());
    for (idx, param) in gates.iter().enumerate() {
        let next_state = if idx + 1 < gates.len() {
            format!("gate-{}", idx + 1)
        } else {
            after_gates.to_owned()
        };
        states.push(StateDefinition {
            name: format!("gate-{idx}"),
            parameters: Vec::new(),
            cap: None,
            limit: None,
            step: MachineStep::Match(Term::Value {
                name: param.clone(),
                field: None,
                place: Place::default(),
            }),
            arms: vec![
                Arm {
                    early: false,
                    patterns: vec![Pattern::Outcome {
                        head: Head::Named("skipped".to_owned()),
                        fields: None,
                        bind: None,
                    }],
                    target: Target::End {
                        levels: 1,
                        ending: Some(Ending::Outcome {
                            head: Head::Named("skipped".to_owned()),
                            values: Vec::new(),
                        }),
                    },
                    place: Place::default(),
                },
                Arm {
                    early: false,
                    patterns: vec![Pattern::Outcome {
                        head: Head::Ok,
                        fields: None,
                        bind: None,
                    }],
                    target: Target::State {
                        name: next_state,
                        arguments: Vec::new(),
                    },
                    place: Place::default(),
                },
            ],
            place: Place::default(),
        });
    }
    states
}

/// Builds a standalone Phase 0 guard-evaluation machine whose single `guard`
/// state ends with `@ok` (input changed), `skipped` (matched `skip_on`),
/// `@ok(allowed-failure)`, or `@fail(...)`.
///
/// Returns `(definition, can_fail)`.
fn build_guard_only_machine(
    name: &str,
    g: GuardSpec<'_>,
    allow_failure: bool,
) -> (MachineDefinition, bool) {
    let ok_type = TypeExpression::Outcome {
        head: Head::Ok,
        fields: None,
    };
    let skipped_type = TypeExpression::Outcome {
        head: Head::Named("skipped".to_owned()),
        fields: None,
    };
    let allowed_type = TypeExpression::Outcome {
        head: Head::Ok,
        fields: Some(vec![TypeField::Literal(Literal::Word(
            "allowed-failure".to_owned(),
        ))]),
    };
    let timed_out_type = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![TypeField::Literal(Literal::Word(
            "timed-out".to_owned(),
        ))]),
    };
    let fail_type = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![
            TypeField::Type(TypeExpression::Number),
            TypeField::Type(TypeExpression::Text),
            TypeField::Type(TypeExpression::Text),
        ]),
    };
    let allowed_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Ok,
            values: vec![call("allowed-failure")],
        }),
    };
    let timed_out_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Fail,
            values: vec![call("timed-out")],
        }),
    };
    let skipped_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Named("skipped".to_owned()),
            values: Vec::new(),
        }),
    };
    let ok_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Ok,
            values: Vec::new(),
        }),
    };

    let mut emits_allowed = false;
    let mut emits_timed_out = false;
    let mut emits_fail_triple = false;
    let mut guard_arms = Vec::new();
    if g.timeout.is_some() {
        let target = if allow_failure {
            emits_allowed = true;
            allowed_end()
        } else {
            emits_timed_out = true;
            timed_out_end()
        };
        guard_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Timeout,
                fields: None,
                bind: None,
            }],
            target,
            place: Place::default(),
        });
    }
    if !g.skip.outputs.is_empty() {
        let patterns = g
            .skip
            .outputs
            .iter()
            .map(|text| Pattern::Outcome {
                head: Head::Ok,
                fields: Some(vec![
                    PatternField::Literal(Literal::Text(text.clone())),
                    PatternField::Any,
                ]),
                bind: None,
            })
            .collect();
        guard_arms.push(Arm {
            early: false,
            patterns,
            target: skipped_end(),
            place: Place::default(),
        });
    }
    guard_arms.push(Arm {
        early: false,
        patterns: vec![Pattern::Outcome {
            head: Head::Ok,
            fields: None,
            bind: None,
        }],
        target: ok_end(),
        place: Place::default(),
    });
    if g.skip.exit_any_nonzero {
        guard_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: skipped_end(),
            place: Place::default(),
        });
    } else {
        if !g.skip.exit_codes.is_empty() {
            let patterns = g
                .skip
                .exit_codes
                .iter()
                .map(|&code| Pattern::Outcome {
                    head: Head::Fail,
                    fields: Some(vec![
                        PatternField::Literal(Literal::Number(code)),
                        PatternField::Any,
                        PatternField::Any,
                    ]),
                    bind: None,
                })
                .collect();
            guard_arms.push(Arm {
                early: false,
                patterns,
                target: skipped_end(),
                place: Place::default(),
            });
        }
        if allow_failure {
            emits_allowed = true;
            guard_arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Fail,
                    fields: None,
                    bind: None,
                }],
                target: allowed_end(),
                place: Place::default(),
            });
        } else {
            emits_fail_triple = true;
            guard_arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Fail,
                    fields: None,
                    bind: Some("F".to_owned()),
                }],
                target: Target::End {
                    levels: 1,
                    ending: Some(Ending::Value("F".to_owned())),
                },
                place: Place::default(),
            });
        }
    }

    let mut end_types = vec![ok_type, skipped_type];
    if emits_allowed {
        end_types.push(allowed_type);
    }
    if emits_timed_out {
        end_types.push(timed_out_type);
    }
    if emits_fail_triple {
        end_types.push(fail_type);
    }
    let can_fail = emits_timed_out || emits_fail_triple;
    (
        MachineDefinition {
            name: name.to_owned(),
            type_parameters: Vec::new(),
            parameters: Vec::new(),
            ends: Some(TypeExpression::Union(end_types)),
            body: Body::States(States {
                shared: Vec::new(),
                states: vec![StateDefinition {
                    name: "guard".to_owned(),
                    parameters: Vec::new(),
                    cap: None,
                    limit: g.timeout.map(Limit::Duration),
                    step: g.step,
                    arms: guard_arms,
                    place: Place::default(),
                }],
                inner: Vec::new(),
            }),
            place: Place::default(),
        },
        can_fail,
    )
}

/// Builds the machine definition for one concrete step.
fn step_machine(
    name: &str,
    step: &Step,
    timeout: Option<Duration>,
    guard: Option<GuardSpec<'_>>,
    gates: &[String],
) -> MachineDefinition {
    let mut parameters = Vec::with_capacity(gates.len());
    for param in gates {
        parameters.push(Parameter::Value {
            name: param.clone(),
            ty: Some(gate_param_type()),
            default: None,
            place: Place::default(),
        });
    }
    build_step_machine(
        name,
        parameters,
        work(step),
        timeout,
        step.retries.unwrap_or(0),
        step.allows_failure(),
        guard,
        gates,
    )
}

/// Builds a shared parameterized machine definition for a matrix template.
fn template_machine(name: &str, spec: &TemplateSpec, shared: &SharedTemplate) -> MachineDefinition {
    let mut parameters: Vec<Parameter> = shared
        .axis_params
        .iter()
        .map(|param| Parameter::Value {
            name: machine_param_name(param),
            ty: None,
            default: None,
            place: Place::default(),
        })
        .collect();
    if let Some(record) = &shared.row_record {
        parameters.push(Parameter::Value {
            name: record.param_name.clone(),
            ty: Some(TypeExpression::Named(record.type_name.clone())),
            default: None,
            place: Place::default(),
        });
    }
    build_step_machine(
        name,
        parameters,
        work_template(spec, &shared.targets),
        spec.timeout,
        spec.retries,
        spec.allow_failure,
        None,
        &[],
    )
}

/// Shared builder for a step machine: a one-step machine when it has no
/// timeout, retries, `allow_failure`, active `guard`, or skip `gates`;
/// otherwise a state machine carrying optional `gate-*` match states,
/// optional `guard` state, and `run`.
#[allow(clippy::too_many_arguments)]
fn build_step_machine(
    name: &str,
    parameters: Vec<Parameter>,
    work_step: MachineStep,
    timeout: Option<Duration>,
    retries: u32,
    allow_failure: bool,
    guard: Option<GuardSpec<'_>>,
    gates: &[String],
) -> MachineDefinition {
    if !allow_failure && timeout.is_none() && retries == 0 && guard.is_none() && gates.is_empty() {
        return MachineDefinition {
            name: name.to_owned(),
            type_parameters: Vec::new(),
            parameters,
            ends: None,
            body: Body::Step(work_step),
            place: Place::default(),
        };
    }

    let ok_type = TypeExpression::Outcome {
        head: Head::Ok,
        fields: Some(vec![
            TypeField::Type(TypeExpression::Text),
            TypeField::Type(TypeExpression::Text),
        ]),
    };
    let ok_arm = Arm {
        early: false,
        patterns: vec![Pattern::Outcome {
            head: Head::Ok,
            fields: None,
            bind: Some("O".to_owned()),
        }],
        target: Target::End {
            levels: 1,
            ending: Some(Ending::Value("O".to_owned())),
        },
        place: Place::default(),
    };
    let allowed_type = TypeExpression::Outcome {
        head: Head::Ok,
        fields: Some(vec![TypeField::Literal(Literal::Word(
            "allowed-failure".to_owned(),
        ))]),
    };
    let allowed_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Ok,
            values: vec![call("allowed-failure")],
        }),
    };
    let timed_out_type = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![TypeField::Literal(Literal::Word(
            "timed-out".to_owned(),
        ))]),
    };
    let timed_out_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Fail,
            values: vec![call("timed-out")],
        }),
    };
    let fail_type = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![
            TypeField::Type(TypeExpression::Number),
            TypeField::Type(TypeExpression::Text),
            TypeField::Type(TypeExpression::Text),
        ]),
    };
    let exhausted_type = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![TypeField::Literal(Literal::Word(
            "exhausted".to_owned(),
        ))]),
    };
    let skipped_type = TypeExpression::Outcome {
        head: Head::Named("skipped".to_owned()),
        fields: None,
    };
    let retry_target = || Target::State {
        name: "run".to_owned(),
        arguments: Vec::new(),
    };

    let mut run_emits_exhausted = false;
    let mut run_emits_timed_out = false;
    let mut run_emits_fail_triple = false;
    let (cap, run_arms) = if retries > 0 {
        let mut arms = vec![ok_arm];
        if allow_failure {
            arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Exhausted,
                    fields: None,
                    bind: None,
                }],
                target: allowed_end(),
                place: Place::default(),
            });
        } else {
            run_emits_exhausted = true;
            arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Exhausted,
                    fields: None,
                    bind: None,
                }],
                target: Target::End {
                    levels: 1,
                    ending: Some(Ending::Outcome {
                        head: Head::Fail,
                        values: vec![call("exhausted")],
                    }),
                },
                place: Place::default(),
            });
        }
        if timeout.is_some() {
            arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Timeout,
                    fields: None,
                    bind: None,
                }],
                target: retry_target(),
                place: Place::default(),
            });
        }
        arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: retry_target(),
            place: Place::default(),
        });
        (Some(Cap::Number(u64::from(retries) + 1)), arms)
    } else if allow_failure {
        let mut arms = vec![ok_arm];
        if timeout.is_some() {
            arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Timeout,
                    fields: None,
                    bind: None,
                }],
                target: allowed_end(),
                place: Place::default(),
            });
        }
        arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: allowed_end(),
            place: Place::default(),
        });
        (None, arms)
    } else {
        let mut arms = vec![ok_arm];
        if timeout.is_some() {
            run_emits_timed_out = true;
            arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Timeout,
                    fields: None,
                    bind: None,
                }],
                target: timed_out_end(),
                place: Place::default(),
            });
        }
        run_emits_fail_triple = true;
        arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: Some("F".to_owned()),
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Value("F".to_owned())),
            },
            place: Place::default(),
        });
        (None, arms)
    };

    let mut states = Vec::new();
    let mut guard_emits_timed_out = false;
    let mut guard_emits_fail_triple = false;
    let has_guard = guard.is_some();
    if !gates.is_empty() {
        let after_gates = if has_guard { "guard" } else { "run" };
        states.extend(build_gate_match_states(gates, after_gates));
    }
    if let Some(g) = guard {
        let (guard_state, timed_out_flag, fail_triple_flag) =
            build_guard_state(g, allow_failure, "run");
        guard_emits_timed_out = timed_out_flag;
        guard_emits_fail_triple = fail_triple_flag;
        states.push(guard_state);
    }

    states.push(StateDefinition {
        name: "run".to_owned(),
        parameters: Vec::new(),
        cap,
        limit: timeout.map(Limit::Duration),
        step: work_step,
        arms: run_arms,
        place: Place::default(),
    });

    let mut end_types = vec![ok_type];
    if has_guard || !gates.is_empty() {
        end_types.push(skipped_type);
    }
    if allow_failure {
        end_types.push(allowed_type);
    } else {
        if run_emits_exhausted {
            end_types.push(exhausted_type);
        }
        if run_emits_timed_out || guard_emits_timed_out {
            end_types.push(timed_out_type);
        }
        if run_emits_fail_triple || guard_emits_fail_triple {
            end_types.push(fail_type);
        }
    }
    let ends = TypeExpression::Union(end_types);

    MachineDefinition {
        name: name.to_owned(),
        type_parameters: Vec::new(),
        parameters,
        ends: Some(ends),
        body: Body::States(States {
            shared: Vec::new(),
            states,
            inner: Vec::new(),
        }),
        place: Place::default(),
    }
}

/// Builds the `guard` state shared by plain guarded steps (jumping to `"run"`)
/// and guarded dynamic `each` steps (jumping to `"discover"`).
///
/// Returns `(state, emits_timed_out, emits_fail_triple)`.
fn build_guard_state(
    g: GuardSpec<'_>,
    allow_failure: bool,
    on_ok_state: &str,
) -> (StateDefinition, bool, bool) {
    let allowed_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Ok,
            values: vec![call("allowed-failure")],
        }),
    };
    let timed_out_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Fail,
            values: vec![call("timed-out")],
        }),
    };
    let skipped_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Named("skipped".to_owned()),
            values: Vec::new(),
        }),
    };
    let mut emits_timed_out = false;
    let mut emits_fail_triple = false;
    let mut guard_arms = Vec::new();
    if g.timeout.is_some() {
        let target = if allow_failure {
            allowed_end()
        } else {
            emits_timed_out = true;
            timed_out_end()
        };
        guard_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Timeout,
                fields: None,
                bind: None,
            }],
            target,
            place: Place::default(),
        });
    }
    if !g.skip.outputs.is_empty() {
        let patterns = g
            .skip
            .outputs
            .iter()
            .map(|text| Pattern::Outcome {
                head: Head::Ok,
                fields: Some(vec![
                    PatternField::Literal(Literal::Text(text.clone())),
                    PatternField::Any,
                ]),
                bind: None,
            })
            .collect();
        guard_arms.push(Arm {
            early: false,
            patterns,
            target: skipped_end(),
            place: Place::default(),
        });
    }
    guard_arms.push(Arm {
        early: false,
        patterns: vec![Pattern::Outcome {
            head: Head::Ok,
            fields: None,
            bind: None,
        }],
        target: Target::State {
            name: on_ok_state.to_owned(),
            arguments: Vec::new(),
        },
        place: Place::default(),
    });
    if g.skip.exit_any_nonzero {
        guard_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: skipped_end(),
            place: Place::default(),
        });
    } else {
        if !g.skip.exit_codes.is_empty() {
            let patterns = g
                .skip
                .exit_codes
                .iter()
                .map(|&code| Pattern::Outcome {
                    head: Head::Fail,
                    fields: Some(vec![
                        PatternField::Literal(Literal::Number(code)),
                        PatternField::Any,
                        PatternField::Any,
                    ]),
                    bind: None,
                })
                .collect();
            guard_arms.push(Arm {
                early: false,
                patterns,
                target: skipped_end(),
                place: Place::default(),
            });
        }
        if allow_failure {
            guard_arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Fail,
                    fields: None,
                    bind: None,
                }],
                target: allowed_end(),
                place: Place::default(),
            });
        } else {
            emits_fail_triple = true;
            guard_arms.push(Arm {
                early: false,
                patterns: vec![Pattern::Outcome {
                    head: Head::Fail,
                    fields: None,
                    bind: Some("F".to_owned()),
                }],
                target: Target::End {
                    levels: 1,
                    ending: Some(Ending::Value("F".to_owned())),
                },
                place: Place::default(),
            });
        }
    }
    (
        StateDefinition {
            name: "guard".to_owned(),
            parameters: Vec::new(),
            cap: None,
            limit: g.timeout.map(Limit::Duration),
            step: g.step,
            arms: guard_arms,
            place: Place::default(),
        },
        emits_timed_out,
        emits_fail_triple,
    )
}

/// Generated `machine` definitions for one dynamic `foreach` step.
struct BuiltForeach {
    item_type: Option<TypeDefinition>,
    worker: MachineDefinition,
    outer: MachineDefinition,
}

/// Picks an uppercase parameter name for a dynamic `foreach` item that avoids
/// colliding with shell variables referenced in `run`.
fn unique_foreach_item_param(run: &[String]) -> String {
    let conflicts = |candidate: &str| run.iter().any(|cmd| cmd.contains(candidate));
    if !conflicts("ITEM") {
        return "ITEM".to_owned();
    }
    if !conflicts("FOREACH_ITEM") {
        return "FOREACH_ITEM".to_owned();
    }
    for n in 2usize.. {
        let candidate = format!("FOREACH_ITEM_{n}");
        if !conflicts(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Compiles a dynamic `foreach` step into an optional nominal record `type`, a
/// per-item worker machine carrying `timeout`/`retries`/`allow_failure`, and
/// an outer `[gate-* ->] [guard ->] discover -> fan(ITEMS)` machine using
/// `for E in ITEMS`.
#[allow(clippy::too_many_arguments)]
fn build_foreach_step_machine(
    name: &str,
    step: &Step,
    foreach: &Foreach,
    timeout: Option<Duration>,
    foreach_timeout: Option<Duration>,
    guard: Option<GuardSpec<'_>>,
    gates: &[String],
    fail_fast: bool,
    used_types: &mut BTreeSet<String>,
    reserved_names: &mut BTreeSet<String>,
) -> BuiltForeach {
    let worker_name = unique_machine_name(&format!("{name}-item"), reserved_names);
    let item_param = unique_foreach_item_param(&step.run);
    let mut targets = BTreeMap::new();
    let (item_type, elem_type, worker_param) = match foreach.format {
        ForeachFormat::JsonList => {
            targets.insert(foreach.item_name().to_owned(), item_param.clone());
            (
                None,
                TypeExpression::Text,
                Parameter::Value {
                    name: item_param,
                    ty: None,
                    default: None,
                    place: Place::default(),
                },
            )
        }
        ForeachFormat::JsonRecords => {
            let type_name = unique_pascal_type_name(name, "Item", used_types);
            let fields = foreach
                .fields
                .iter()
                .map(|(field, &ty)| {
                    targets.insert(field.clone(), format!("{item_param}.{field}"));
                    Field {
                        name: field.clone(),
                        ty: match ty {
                            FieldType::Text => TypeExpression::Text,
                            FieldType::Number => TypeExpression::Number,
                        },
                    }
                })
                .collect();
            let ty_def = TypeDefinition {
                name: type_name.clone(),
                body: TypeBody::Record(fields),
                place: Place::default(),
            };
            (
                Some(ty_def),
                TypeExpression::Named(type_name.clone()),
                Parameter::Value {
                    name: item_param,
                    ty: Some(TypeExpression::Named(type_name)),
                    default: None,
                    place: Place::default(),
                },
            )
        }
    };

    let worker_step = work_template_commands(&step.run, &step.exec, &targets);
    let worker = build_step_machine(
        &worker_name,
        vec![worker_param],
        worker_step,
        timeout,
        step.retries.unwrap_or(0),
        step.allows_failure(),
        None,
        &[],
    );

    let list_type = TypeExpression::List(vec![elem_type]);
    let allowed_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Ok,
            values: vec![call("allowed-failure")],
        }),
    };
    let timed_out_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Fail,
            values: vec![call("timed-out")],
        }),
    };

    let mut states = Vec::new();
    let has_guard = guard.is_some();
    if !gates.is_empty() {
        let after_gates = if has_guard { "guard" } else { "discover" };
        states.extend(build_gate_match_states(gates, after_gates));
    }
    if let Some(g) = guard {
        let (guard_state, _, _) = build_guard_state(g, step.allows_failure(), "discover");
        states.push(guard_state);
    }

    // `discover` state: runs discovery command, parses JSON into `[ElemType]`,
    // or ends cleanly with `bad-foreach-format` / failure.
    let mut discover_arms = Vec::new();
    if foreach_timeout.is_some() {
        discover_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Timeout,
                fields: None,
                bind: None,
            }],
            target: if step.allows_failure() {
                allowed_end()
            } else {
                timed_out_end()
            },
            place: Place::default(),
        });
    }
    discover_arms.push(Arm {
        early: false,
        patterns: vec![Pattern::Outcome {
            head: Head::Ok,
            fields: Some(vec![
                PatternField::Bind {
                    name: "ITEMS".to_owned(),
                    ty: Some(list_type.clone()),
                },
                PatternField::Any,
            ]),
            bind: None,
        }],
        target: Target::State {
            name: "fan".to_owned(),
            arguments: vec![Argument::Given(Term::Value {
                name: "ITEMS".to_owned(),
                field: None,
                place: Place::default(),
            })],
        },
        place: Place::default(),
    });
    if step.allows_failure() {
        discover_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Ok,
                fields: None,
                bind: None,
            }],
            target: allowed_end(),
            place: Place::default(),
        });
        discover_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: allowed_end(),
            place: Place::default(),
        });
    } else {
        discover_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Ok,
                fields: Some(vec![
                    PatternField::Bind {
                        name: "OUT".to_owned(),
                        ty: None,
                    },
                    PatternField::Any,
                ]),
                bind: None,
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Outcome {
                    head: Head::Fail,
                    values: vec![
                        call("bad-foreach-format"),
                        Term::Value {
                            name: "OUT".to_owned(),
                            field: None,
                            place: Place::default(),
                        },
                    ],
                }),
            },
            place: Place::default(),
        });
        discover_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: Some("F".to_owned()),
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Value("F".to_owned())),
            },
            place: Place::default(),
        });
    }
    states.push(StateDefinition {
        name: "discover".to_owned(),
        parameters: Vec::new(),
        cap: None,
        limit: foreach_timeout.map(Limit::Duration),
        step: work_commands(&foreach.run, &foreach.exec),
        arms: discover_arms,
        place: Place::default(),
    });

    // `fan(ITEMS: [ElemType])` state: dynamic parallel fan-out via `for E in ITEMS`.
    let combinator = if fail_fast { "fail-fast" } else { "all" };
    let fan_term = Term::Name {
        module: None,
        name: combinator.to_owned(),
        arguments: Some(vec![Argument::Given(Term::ForEach {
            body: Box::new(Term::Name {
                module: None,
                name: worker_name,
                arguments: Some(vec![Argument::Given(Term::Value {
                    name: "E".to_owned(),
                    field: None,
                    place: Place::default(),
                })]),
                place: Place::default(),
            }),
            item: "E".to_owned(),
            list: Box::new(Term::Value {
                name: "ITEMS".to_owned(),
                field: None,
                place: Place::default(),
            }),
            place: Place::default(),
        })]),
        place: Place::default(),
    };
    let mut fan_arms = vec![Arm {
        early: false,
        patterns: vec![Pattern::Outcome {
            head: Head::Ok,
            fields: None,
            bind: None,
        }],
        target: Target::End {
            levels: 1,
            ending: Some(Ending::Outcome {
                head: Head::Ok,
                values: Vec::new(),
            }),
        },
        place: Place::default(),
    }];
    if !step.allows_failure() {
        fan_arms.push(Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: Some("F".to_owned()),
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Value("F".to_owned())),
            },
            place: Place::default(),
        });
    }
    states.push(StateDefinition {
        name: "fan".to_owned(),
        parameters: vec![Parameter::Value {
            name: "ITEMS".to_owned(),
            ty: Some(list_type),
            default: None,
            place: Place::default(),
        }],
        cap: None,
        limit: None,
        step: MachineStep::Run(fan_term),
        arms: fan_arms,
        place: Place::default(),
    });

    let mut end_types = vec![TypeExpression::Outcome {
        head: Head::Ok,
        fields: None,
    }];
    if has_guard || !gates.is_empty() {
        end_types.push(TypeExpression::Outcome {
            head: Head::Named("skipped".to_owned()),
            fields: None,
        });
    }
    if step.allows_failure() {
        end_types.push(TypeExpression::Outcome {
            head: Head::Ok,
            fields: Some(vec![TypeField::Literal(Literal::Word(
                "allowed-failure".to_owned(),
            ))]),
        });
    } else {
        end_types.push(TypeExpression::Outcome {
            head: Head::Fail,
            fields: Some(vec![TypeField::Rest]),
        });
    }
    let outer_params = gates
        .iter()
        .map(|param| Parameter::Value {
            name: param.clone(),
            ty: Some(gate_param_type()),
            default: None,
            place: Place::default(),
        })
        .collect();
    let outer = MachineDefinition {
        name: name.to_owned(),
        type_parameters: Vec::new(),
        parameters: outer_params,
        ends: Some(TypeExpression::Union(end_types)),
        body: Body::States(States {
            shared: Vec::new(),
            states,
            inner: Vec::new(),
        }),
        place: Place::default(),
    };

    BuiltForeach {
        item_type,
        worker,
        outer,
    }
}

/// Picks a unique helper machine name that does not collide with any step or
/// template definition in the generated module.
fn unique_machine_name(base: &str, reserved: &mut BTreeSet<String>) -> String {
    if reserved.insert(base.to_owned()) {
        return base.to_owned();
    }
    for n in 2usize.. {
        let candidate = format!("{base}-{n}");
        if reserved.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

/// Builds a local parallel-phase combinator supporting `skipped` branches (and
/// downstream `@blocked` branches caused solely by `skipped`), distinguishing
/// real failures (`@fail(*, ...)`, which always carry at least one value) from
/// `@blocked` (which carries none).
fn guarded_combinator(name: &str, fail_fast: bool, can_fail: bool) -> MachineDefinition {
    let ok_out = TypeExpression::Outcome {
        head: Head::Ok,
        fields: None,
    };
    let fail_out = TypeExpression::Outcome {
        head: Head::Fail,
        fields: Some(vec![TypeField::Literal(Literal::Word("failed".to_owned()))]),
    };
    let mut arms = Vec::new();
    if can_fail {
        arms.push(Arm {
            early: fail_fast,
            patterns: vec![Pattern::List {
                fields: vec![
                    PatternField::Rest,
                    PatternField::Pattern(Pattern::Outcome {
                        head: Head::Fail,
                        fields: Some(vec![PatternField::Any, PatternField::Rest]),
                        bind: None,
                    }),
                    PatternField::Rest,
                ],
                bind: None,
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Outcome {
                    head: Head::Fail,
                    values: vec![call("failed")],
                }),
            },
            place: Place::default(),
        });
    }
    arms.push(Arm {
        early: false,
        patterns: vec![Pattern::List {
            fields: vec![PatternField::Rest],
            bind: None,
        }],
        target: Target::End {
            levels: 1,
            ending: Some(Ending::Outcome {
                head: Head::Ok,
                values: Vec::new(),
            }),
        },
        place: Place::default(),
    });
    let ends = if can_fail {
        TypeExpression::Union(vec![ok_out, fail_out])
    } else {
        ok_out
    };
    MachineDefinition {
        name: name.to_owned(),
        type_parameters: vec![TypeParameter {
            name: "Out".to_owned(),
            bound: None,
            place: Place::default(),
        }],
        parameters: vec![Parameter::Machine {
            name: "jobs".to_owned(),
            takes: Vec::new(),
            ends: TypeExpression::List(vec![TypeExpression::Named("Out".to_owned())]),
            default: None,
            place: Place::default(),
        }],
        ends: Some(ends),
        body: Body::States(States {
            shared: Vec::new(),
            states: vec![StateDefinition {
                name: "run".to_owned(),
                parameters: Vec::new(),
                cap: None,
                limit: None,
                step: MachineStep::Run(call("jobs")),
                arms,
                place: Place::default(),
            }],
            inner: Vec::new(),
        }),
        place: Place::default(),
    }
}

/// Maps every `Does::Work` state path and `Does::ForEach` prefix in `flat` to
/// its owning step name and role, matching branches in `Does::Parallel`
/// positionally against `ordered`.
fn index_work_states(
    flat: &Flat,
    ordered: &[Scheduled<'_>],
    guarded: &BTreeSet<&str>,
    dynamic: &BTreeSet<&str>,
    out: &mut BTreeMap<String, StateWork>,
    foreach: &mut Vec<(String, String)>,
) {
    if ordered.len() == 1 {
        let step = ordered[0].step;
        mark_work_states(
            flat,
            step,
            guarded.contains(step),
            dynamic.contains(step),
            out,
            foreach,
        );
        return;
    }
    for step in flat.states().values() {
        if let Does::Parallel(branches) = &step.does {
            for (branch, item) in branches.iter().zip(ordered) {
                mark_work_states(
                    &branch.flat,
                    item.step,
                    guarded.contains(item.step),
                    dynamic.contains(item.step),
                    out,
                    foreach,
                );
            }
        }
    }
}

/// Maps work states and `Does::ForEach` prefixes belonging to one phase state
/// (`prefix` or `prefix/...`) in a two-phase `check` machine against `ordered`.
fn index_phase_states(
    flat: &Flat,
    prefix: &str,
    ordered: &[Scheduled<'_>],
    guarded: &BTreeSet<&str>,
    dynamic: &BTreeSet<&str>,
    out: &mut BTreeMap<String, StateWork>,
    foreach: &mut Vec<(String, String)>,
) {
    let slash_prefix = format!("{prefix}/");
    for (state, step) in flat.states() {
        if state != prefix && !state.starts_with(&slash_prefix) {
            continue;
        }
        match &step.does {
            Does::Work(_) if ordered.len() == 1 => {
                let owner = ordered[0].step;
                let role = work_role(state, guarded.contains(owner), dynamic.contains(owner));
                out.insert(
                    state.clone(),
                    StateWork {
                        step: owner.to_owned(),
                        role,
                    },
                );
            }
            Does::ForEach(_) if ordered.len() == 1 => {
                foreach.push((format!("{state}/"), ordered[0].step.to_owned()));
            }
            Does::Parallel(branches) => {
                for (branch, item) in branches.iter().zip(ordered) {
                    mark_work_states(
                        &branch.flat,
                        item.step,
                        guarded.contains(item.step),
                        dynamic.contains(item.step),
                        out,
                        foreach,
                    );
                }
            }
            _ => {}
        }
    }
}

/// Assigns every `Does::Work` state and `Does::ForEach` prefix in `flat`
/// (recursively) to `owner`.
fn mark_work_states(
    flat: &Flat,
    owner: &str,
    is_guarded: bool,
    is_dynamic: bool,
    out: &mut BTreeMap<String, StateWork>,
    foreach: &mut Vec<(String, String)>,
) {
    for (state, step) in flat.states() {
        match &step.does {
            Does::Work(_) => {
                out.insert(
                    state.clone(),
                    StateWork {
                        step: owner.to_owned(),
                        role: work_role(state, is_guarded, is_dynamic),
                    },
                );
            }
            Does::ForEach(_) => {
                foreach.push((format!("{state}/"), owner.to_owned()));
            }
            Does::Parallel(branches) => {
                for branch in branches {
                    mark_work_states(&branch.flat, owner, is_guarded, is_dynamic, out, foreach);
                }
            }
            _ => {}
        }
    }
}

/// Classifies a flattened `Does::Work` state as `Guard`, `Discover`, or `Step`.
fn work_role(state: &str, is_guarded: bool, is_dynamic: bool) -> WorkRole {
    if is_guarded && (state == "guard" || state.ends_with("/guard")) {
        WorkRole::Guard
    } else if is_dynamic && (state == "discover" || state.ends_with("/discover")) {
        WorkRole::Discover
    } else {
        WorkRole::Step
    }
}

/// Converts a `cimple` lowercase matrix parameter name (`build-type`) into
/// `machine`'s uppercase value parameter identifier (`BUILD_TYPE`).
fn machine_param_name(param: &str) -> String {
    param
        .chars()
        .map(|c| {
            if c == '-' {
                '_'
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect()
}

/// Collects the sorted matrix parameter names referenced by `spec.run` or `spec.exec`.
fn used_command_params(spec: &TemplateSpec) -> Vec<String> {
    let mut used = BTreeSet::new();
    for text in spec.run.iter().chain(&spec.exec) {
        for seg in parse_template(text) {
            if let Segment::Param(name) = seg {
                used.insert(name.to_owned());
            }
        }
    }
    used.into_iter().collect()
}

/// Whether all needed instances of a matrix template can share one
/// parameterized `machine` definition without breaking `eval '...'` quoting.
fn can_parameterize(
    steps: &Steps,
    spec: &TemplateSpec,
    instances: &[&str],
    used_params: &[String],
) -> bool {
    if !spec.exec.is_empty() || spec.run.len() <= 1 {
        return true;
    }
    // Multi-command `run` wraps each command in `eval '...'`: reject sharing
    // only if any substituted value contains `'` or starts a command with `-`.
    for &instance in instances {
        let args = &steps.binding(instance).expect("matrix instance").args;
        for param in used_params {
            if args[param].contains('\'') {
                return false;
            }
        }
        for cmd in &spec.run {
            let parsed = parse_template(cmd);
            if let Some(Segment::Param(first)) = parsed.first()
                && args[*first].starts_with('-')
            {
                return false;
            }
        }
    }
    true
}

/// Parameterization plan for a shared matrix template machine.
struct SharedTemplate {
    axis_params: Vec<String>,
    row_record: Option<RowRecord>,
    targets: BTreeMap<String, String>,
}

/// Nominal `machine` record definition synthesized for coupled `matrix.rows`
/// parameters used in a template's command.
struct RowRecord {
    type_name: String,
    param_name: String,
    fields: Vec<(String, String)>,
}

/// Builds a unique PascalCase `machine` record type name (`<Name><Suffix>`).
fn unique_pascal_type_name(name: &str, suffix: &str, used: &mut BTreeSet<String>) -> String {
    let mut base = String::new();
    for part in name.split('-') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            base.push(first.to_ascii_uppercase());
            base.extend(chars);
        }
    }
    base.push_str(suffix);
    if used.insert(base.clone()) {
        return base;
    }
    for n in 2usize.. {
        let candidate = format!("{base}{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

/// Builds a unique PascalCase `machine` record type name (`<Template>Row`).
fn unique_record_type_name(template: &str, used: &mut BTreeSet<String>) -> String {
    unique_pascal_type_name(template, "Row", used)
}

/// Builds a valid, unique `machine` record field name (lowercase alphanumeric,
/// avoiding machine keywords `use`, `as`, `type` and sibling collisions).
fn unique_record_field(param: &str, used: &mut BTreeSet<String>) -> String {
    let stripped: String = param.chars().filter(|&c| c != '-').collect();
    let needs_suffix = matches!(stripped.as_str(), "use" | "as" | "type");
    if !needs_suffix && used.insert(stripped.clone()) {
        return stripped;
    }
    let start = if needs_suffix { 1usize } else { 2usize };
    for n in start.. {
        let candidate = format!("{stripped}{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

/// Picks an uppercase parameter name for the coupled row record that avoids
/// colliding with any axis parameter or shell variable read in `spec.run`.
fn unique_row_param_name(axis_params: &[String], spec: &TemplateSpec) -> String {
    let taken: BTreeSet<String> = axis_params.iter().map(|p| machine_param_name(p)).collect();
    let conflicts = |candidate: &str| {
        taken.contains(candidate) || spec.run.iter().any(|cmd| cmd.contains(candidate))
    };
    if !conflicts("ROW") {
        return "ROW".to_owned();
    }
    if !conflicts("MATRIX_ROW") {
        return "MATRIX_ROW".to_owned();
    }
    for n in 2usize.. {
        let candidate = format!("MATRIX_ROW_{n}");
        if !conflicts(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Computes the `machine` parameter layout (individual axis parameters and
/// optional coupled row record) for one shared matrix template.
fn build_shared_template(
    template: &str,
    spec: &TemplateSpec,
    used_params: &[String],
    used_types: &mut BTreeSet<String>,
) -> SharedTemplate {
    let row_set: BTreeSet<&str> = spec.row_params.iter().map(String::as_str).collect();
    let mut axis_params = Vec::new();
    let mut used_row_params = Vec::new();
    for param in used_params {
        if row_set.contains(param.as_str()) {
            used_row_params.push(param.clone());
        } else {
            axis_params.push(param.clone());
        }
    }
    let mut targets = BTreeMap::new();
    for param in &axis_params {
        targets.insert(param.clone(), machine_param_name(param));
    }
    let row_record = (!used_row_params.is_empty()).then(|| {
        let type_name = unique_record_type_name(template, used_types);
        let param_name = unique_row_param_name(&axis_params, spec);
        let mut used_fields = BTreeSet::new();
        let mut fields = Vec::with_capacity(used_row_params.len());
        for param in used_row_params {
            let field = unique_record_field(&param, &mut used_fields);
            targets.insert(param.clone(), format!("{param_name}.{field}"));
            fields.push((param, field));
        }
        RowRecord {
            type_name,
            param_name,
            fields,
        }
    });
    SharedTemplate {
        axis_params,
        row_record,
        targets,
    }
}

/// Renders a template string for `machine`, escaping literal `{{` while
/// translating `cimple`'s `{{param}}` into `{{!TARGET}}` (for `$` commands)
/// or `{{TARGET}}` (for `[...]` argument lists).
fn render_for_machine(text: &str, targets: &BTreeMap<String, String>, is_command: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for seg in parse_template(text) {
        match seg {
            Segment::Literal(lit) => out.push_str(&lit.replace("{{", "{{{{")),
            Segment::Escaped => out.push_str("{{{{"),
            Segment::Param(name) => {
                let target = &targets[name];
                if is_command {
                    out.push_str(&format!("{{{{!{target}}}}}"));
                } else {
                    out.push_str(&format!("{{{{{target}}}}}"));
                }
            }
        }
    }
    out
}

/// Compiles a matrix template's `run` or `exec` into a parameterized
/// `machine` step.
fn work_template(spec: &TemplateSpec, targets: &BTreeMap<String, String>) -> MachineStep {
    work_template_commands(&spec.run, &spec.exec, targets)
}

/// Compiles parameterized `run` or `exec` commands into a `machine` step using
/// `targets` (`cimple` placeholder -> `machine` parameter/field expression).
fn work_template_commands(
    run: &[String],
    exec: &[String],
    targets: &BTreeMap<String, String>,
) -> MachineStep {
    if !exec.is_empty() {
        return MachineStep::Arguments(
            exec.iter()
                .map(|arg| render_for_machine(arg, targets, false))
                .collect(),
        );
    }
    let needs_args = match run {
        [one] => one.contains('\n') || one.trim() != one || one.ends_with('\\'),
        several => several
            .iter()
            .any(|cmd| cmd.contains('\n') || cmd.ends_with('\\')),
    };
    let is_command = !needs_args;
    let line = match run {
        [one] => render_for_machine(one, targets, is_command),
        several => {
            let whole = |command: &String| {
                let prefix = if command.starts_with('-') { " " } else { "" };
                let mut rendered = String::new();
                for seg in parse_template(command) {
                    match seg {
                        Segment::Literal(lit) => {
                            let quoted = lit.replace('\'', "'\\''");
                            rendered.push_str(&quoted.replace("{{", "{{{{"));
                        }
                        Segment::Escaped => rendered.push_str("{{{{"),
                        Segment::Param(name) => {
                            let target = &targets[name];
                            if is_command {
                                rendered.push_str(&format!("{{{{!{target}}}}}"));
                            } else {
                                rendered.push_str(&format!("{{{{{target}}}}}"));
                            }
                        }
                    }
                }
                format!("eval '{prefix}{rendered}'")
            };
            several.iter().map(whole).collect::<Vec<_>>().join(" && ")
        }
    };
    if is_command {
        MachineStep::Command(line)
    } else {
        MachineStep::Arguments(vec!["/bin/sh".to_owned(), "-c".to_owned(), line])
    }
}

/// Calls a step or writes a bare word.
fn call(name: &str) -> Term {
    Term::Name {
        module: None,
        name: name.to_owned(),
        arguments: None,
        place: Place::default(),
    }
}

/// Turns machine diagnostics into plain error sentences.
fn diagnostics(list: Vec<Diagnostic>) -> Vec<String> {
    list.into_iter().map(|one| one.to_string()).collect()
}

/// The work of a step, as a syntax-tree step.
fn work(step: &Step) -> MachineStep {
    work_commands(&step.run, &step.exec)
}

/// The work of a runtime guard, as a syntax-tree step.
fn guard_work(guard: &Guard) -> MachineStep {
    work_commands(&guard.run, &guard.exec)
}

/// Compiles `run` or `exec` commands into a `machine` step: `exec` compiles
/// directly to an argument list with no shell; `run` compiles to `$` when
/// preserved verbatim or `["/bin/sh", "-c", ...]` whenever it holds a line
/// break, leading or trailing whitespace, or ends with `\`. Several shell
/// commands join via `eval '...' && eval '...'` so each runs whole in one shell
/// until one fails.
fn work_commands(run: &[String], exec: &[String]) -> MachineStep {
    if !exec.is_empty() {
        return MachineStep::Arguments(exec.iter().map(|arg| arg.replace("{{", "{{{{")).collect());
    }
    let line = match run {
        [one] => one.clone(),
        several => {
            let whole = |command: &String| {
                // Leading space keeps shells like bash from parsing a leading
                // `-` as an option to `eval`, while remaining portable on dash.
                let prefix = if command.starts_with('-') { " " } else { "" };
                format!("eval '{prefix}{}'", command.replace('\'', "'\\''"))
            };
            several.iter().map(whole).collect::<Vec<_>>().join(" && ")
        }
    };
    let escaped = line.replace("{{", "{{{{");
    if line.contains('\n') || line.trim() != line || line.ends_with('\\') {
        MachineStep::Arguments(vec!["/bin/sh".to_owned(), "-c".to_owned(), escaped])
    } else {
        MachineStep::Command(escaped)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    use machine::Val;
    use machine::syntax::Head;

    use crate::steps::{Matrix, MatrixAxis, Step, Steps};

    const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];

    /// Every way that `count` steps can need each other with no loop: each
    /// may need any of the steps before it. Gives the steps, and whether
    /// each waits for each other, found here on its own.
    fn every(count: usize) -> impl Iterator<Item = (BTreeMap<String, Step>, Vec<Vec<bool>>)> {
        let pairs: Vec<(usize, usize)> = (0..count)
            .flat_map(|later| (0..later).map(move |earlier| (later, earlier)))
            .collect();
        (0..1u32 << pairs.len()).map(move |chosen| {
            let mut waits = vec![vec![false; count]; count];
            for (bit, &(later, earlier)) in pairs.iter().enumerate() {
                waits[later][earlier] = chosen >> bit & 1 == 1;
            }
            let steps = (0..count).map(|step| {
                let needs = (0..count).filter(|&other| waits[step][other]);
                let step_of = Step {
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    needs: needs.map(|other| NAMES[other].to_owned()).collect(),
                    ..Step::default()
                };
                (NAMES[step].to_owned(), step_of)
            });
            let steps = steps.collect();
            for through in 0..count {
                for step in 0..count {
                    for other in 0..count {
                        waits[step][other] |= waits[step][through] && waits[through][other];
                    }
                }
            }
            (steps, waits)
        })
    }

    /// The steps that the bits of `chosen` name, among the first `count`.
    fn named(chosen: u32, count: usize) -> BTreeSet<&'static str> {
        let all = (0..count).filter(|step| chosen >> step & 1 == 1);
        all.map(|step| NAMES[step]).collect()
    }

    /// With four steps, for every way they can need each other (including
    /// non-series-parallel DAGs): every acyclic graph is accepted, and
    /// whichever steps a change needs and whichever of those fail, the
    /// steps that start are exactly those that wait for no failing step,
    /// and the machine succeeds when none that started failed.
    #[test]
    fn a_machine_blocks_exactly_the_steps_that_wait_for_a_failure() {
        let count = 4;
        for (steps, waits) in every(count) {
            let steps = Steps::new(steps).expect("every acyclic graph is sound");
            for needed in 1..1u32 << count {
                let made = steps.machine(named(needed, count));
                let made = made.expect("is written").expect("holds a step");
                // Each set of failing steps, among those that are needed.
                for failing in (0..=needed).filter(|failing| failing & needed == *failing) {
                    let failing = named(failing, count);
                    let started = Mutex::new(BTreeSet::new());
                    let start = made.flat.start().expect("starts");
                    let ran = made.flat.run(
                        start,
                        |task| {
                            let step = made
                                .state_work
                                .get(&task.state)
                                .expect("state mapped")
                                .step
                                .as_str();
                            let step = NAMES.iter().find(|name| **name == step).expect("is a step");
                            started.lock().expect("is whole").insert(*step);
                            let nothing = || Val::Text(String::new());
                            if failing.contains(step) {
                                Val::outcome(Head::Fail, vec![Val::Number(1), nothing(), nothing()])
                            } else {
                                Val::outcome(Head::Ok, vec![nothing(), nothing()])
                            }
                        },
                        |_| None,
                    );
                    let free = |step: &&str| {
                        let at = NAMES
                            .iter()
                            .position(|name| name == step)
                            .expect("is a step");
                        let mut others = failing.iter();
                        !others.any(|other| {
                            let other = NAMES.iter().position(|name| name == other);
                            waits[at][other.expect("is a step")]
                        })
                    };
                    let expected: BTreeSet<&str> =
                        named(needed, count).into_iter().filter(free).collect();
                    let started = started.into_inner().expect("is whole");
                    assert_eq!(started, expected, "{}failing: {failing:?}", made.text);
                    let succeeded = matches!(
                        ran.expect("runs"),
                        machine::Ran::Ended(_, Val::Outcome { head: Head::Ok, .. })
                    );
                    let failed = failing.iter().any(|step| started.contains(step));
                    assert_eq!(succeeded, !failed, "{}failing: {failing:?}", made.text);
                }
            }
        }
    }

    /// Steps can have the names that the machine file uses for its own
    /// things: the states and the parameter of `all`, the module it comes
    /// from, and words like `part-1` and `end`, even with timeouts or retries.
    #[test]
    fn a_step_can_have_a_name_that_the_machine_file_uses() {
        let needs = [
            ("run", vec![], Some("5s"), 0),
            ("jobs", vec!["run"], None, 1),
            ("std", vec![], None, 0),
            ("part-1", vec!["std"], None, 0),
            ("end", vec!["jobs", "part-1"], Some("5s"), 1),
        ];
        let steps = needs.into_iter().map(|(name, needs, timeout, retries)| {
            let step = Step {
                run: vec!["true".to_owned()],
                files: Some(vec!["**".to_owned()]),
                needs: needs.into_iter().map(str::to_owned).collect(),
                timeout: timeout.map(str::to_owned),
                retries: Some(retries),
                ..Step::default()
            };
            (name.to_owned(), step)
        });
        let steps = Steps::new(steps.collect()).expect("is sound");
        let made = steps.machine(steps.all().keys().map(String::as_str));
        let made = made.expect("is written").expect("holds a step");
        assert!(
            made.text.contains(
                "check = all(run & std & jobs < run & part-1 < std & end < (jobs, part-1))"
            ),
            "{}",
            made.text
        );
        let ends = made.run(|_| ()).expect("runs");
        assert!(
            ends.values().all(|end| *end == crate::End::Passed),
            "{ends:?}"
        );
    }

    /// With five steps, every acyclic dependency graph is accepted and
    /// produces a valid flat machine.
    #[test]
    fn every_five_step_dag_makes_a_machine() {
        for (steps, _) in every(5) {
            let steps = Steps::new(steps).expect("every acyclic graph is sound");
            let made = steps.machine(NAMES);
            assert!(matches!(made, Ok(Some(_))), "is not written: {made:?}");
        }
    }

    /// Matrix steps compile to a single parameterized machine definition called
    /// via labeled branches, preserve literal `{{...}}`, work with `exec`,
    /// `timeout`, `retries`, single-instance selection, zero-command-param
    /// templates, and multi-command `run` containing single quotes.
    #[test]
    fn matrix_steps_compile_to_parameterized_machines_and_run() {
        let run_mat = Step {
            run: vec!["printf '%s|%s|%s' {{mode}} '{{{{mode}}' '{{.Go}}'".to_owned()],
            files: Some(vec!["**".to_owned()]),
            timeout: Some("5s".to_owned()),
            retries: Some(1),
            matrix: Matrix {
                axes: BTreeMap::from([(
                    "mode".to_owned(),
                    MatrixAxis::Values(vec!["fast".to_owned(), "full".to_owned()]),
                )]),
                ..Matrix::default()
            },
            ..Step::default()
        };

        let exec_mat = Step {
            exec: vec!["printf".to_owned(), "%s".to_owned(), "{{msg}}".to_owned()],
            files: Some(vec!["**".to_owned()]),
            matrix: Matrix {
                axes: BTreeMap::from([(
                    "msg".to_owned(),
                    MatrixAxis::Labeled(BTreeMap::from([
                        ("a".to_owned(), "hello world".to_owned()),
                        ("b".to_owned(), "{{raw}}".to_owned()),
                    ])),
                )]),
                ..Matrix::default()
            },
            ..Step::default()
        };

        let env_only = Step {
            run: vec!["printf '%s' \"$VAL\"".to_owned()],
            files: Some(vec!["**".to_owned()]),
            env: BTreeMap::from([("VAL".to_owned(), "{{item}}".to_owned())]),
            matrix: Matrix {
                axes: BTreeMap::from([(
                    "item".to_owned(),
                    MatrixAxis::Values(vec!["x".to_owned(), "y".to_owned()]),
                )]),
                ..Matrix::default()
            },
            ..Step::default()
        };

        let quoted_multi = Step {
            run: vec![
                "printf '%s' \"{{text}}\"".to_owned(),
                "printf '!'".to_owned(),
            ],
            files: Some(vec!["**".to_owned()]),
            matrix: Matrix {
                axes: BTreeMap::from([(
                    "text".to_owned(),
                    MatrixAxis::Labeled(BTreeMap::from([
                        ("apostrophe".to_owned(), "it's".to_owned()),
                        ("plain".to_owned(), "ok".to_owned()),
                    ])),
                )]),
                ..Matrix::default()
            },
            ..Step::default()
        };

        let steps = Steps::new(BTreeMap::from([
            ("run-m".to_owned(), run_mat),
            ("exec-m".to_owned(), exec_mat),
            ("env-m".to_owned(), env_only),
            ("multi-m".to_owned(), quoted_multi),
        ]))
        .expect("sound");

        // All instances together: shared parameterized definitions emitted once per template.
        let all_names: Vec<&str> = steps.all().keys().map(String::as_str).collect();
        let made = steps
            .machine(all_names)
            .expect("written")
            .expect("non-empty");
        assert!(made.text.contains("run-m(MODE)"), "{}", made.text);
        assert!(made.text.contains("exec-m(MSG)"), "{}", made.text);
        assert!(made.text.contains("env-m = $ printf"), "{}", made.text);
        assert!(
            made.text.contains("run-m-fast: run-m(\"fast\")"),
            "{}",
            made.text
        );
        assert!(made.text.contains("env-m-x: env-m"), "{}", made.text);

        let mut outputs = BTreeMap::new();
        let ends = made
            .run(|told| {
                if let crate::Told::Ended { step, output, .. } = told {
                    outputs.insert(step.to_owned(), output.to_owned());
                }
            })
            .expect("runs");
        assert!(ends.values().all(|e| *e == crate::End::Passed), "{ends:?}");
        assert_eq!(outputs["run-m-fast"], "fast|{{mode}}|{{.Go}}");
        assert_eq!(outputs["run-m-full"], "full|{{mode}}|{{.Go}}");
        assert_eq!(outputs["exec-m-a"], "hello world");
        assert_eq!(outputs["exec-m-b"], "{{raw}}");
        assert_eq!(outputs["env-m-x"], "x");
        assert_eq!(outputs["env-m-y"], "y");
        assert_eq!(outputs["multi-m-apostrophe"], "it's!");
        assert_eq!(outputs["multi-m-plain"], "ok!");

        // Single matrix instance selected alone (`check = exec-m("hello world")`, no `all`).
        let lone = steps
            .machine(["exec-m-a"])
            .expect("written")
            .expect("non-empty");
        assert!(!lone.text.contains("use std: all"), "{}", lone.text);
        let mut lone_out = String::new();
        let ends = lone
            .run(|told| {
                if let crate::Told::Ended { output, .. } = told {
                    lone_out = output.to_owned();
                }
            })
            .expect("runs");
        assert_eq!(ends["exec-m-a"], crate::End::Passed);
        assert_eq!(lone_out, "hello world");
    }

    #[test]
    fn coupled_matrix_rows_compile_to_nominal_records_and_run() {
        // Coupled rows covering:
        // - shell command with hyphenated and keyword (`type`) parameter names
        // - `$ROW` literal shell variable in the command (verifies ROW collision avoidance)
        // - combined Cartesian axis + coupled rows
        // - `exec` (no-shell) using record field interpolation
        let shell_rows = Step {
            run: vec![
                "ROW=keep; printf '%s|%s|%s' \"$ROW\" '{{build-type}}' '{{type}}'".to_owned(),
            ],
            files: Some(vec!["**".to_owned()]),
            matrix: Matrix {
                rows: BTreeMap::from([
                    (
                        "debug".to_owned(),
                        BTreeMap::from([
                            ("build-type".to_owned(), "dbg".to_owned()),
                            ("type".to_owned(), "fast".to_owned()),
                        ]),
                    ),
                    (
                        "release".to_owned(),
                        BTreeMap::from([
                            ("build-type".to_owned(), "rel".to_owned()),
                            ("type".to_owned(), "opt".to_owned()),
                        ]),
                    ),
                ]),
                ..Matrix::default()
            },
            ..Step::default()
        };

        let combo_exec = Step {
            exec: vec![
                "printf".to_owned(),
                "%s:%s:%s".to_owned(),
                "{{os}}".to_owned(),
                "{{markers}}".to_owned(),
                "{{workers}}".to_owned(),
            ],
            files: Some(vec!["**".to_owned()]),
            matrix: Matrix {
                axes: BTreeMap::from([(
                    "os".to_owned(),
                    MatrixAxis::Values(vec!["linux".to_owned(), "mac".to_owned()]),
                )]),
                rows: BTreeMap::from([
                    (
                        "unit".to_owned(),
                        BTreeMap::from([
                            ("markers".to_owned(), "not slow".to_owned()),
                            ("workers".to_owned(), "4".to_owned()),
                        ]),
                    ),
                    (
                        "gpu".to_owned(),
                        BTreeMap::from([
                            ("markers".to_owned(), "gpu".to_owned()),
                            ("workers".to_owned(), "1".to_owned()),
                        ]),
                    ),
                ]),
                exclude: BTreeMap::from([(
                    "no-mac-gpu".to_owned(),
                    BTreeMap::from([
                        ("os".to_owned(), "mac".to_owned()),
                        ("rows".to_owned(), "gpu".to_owned()),
                    ]),
                )]),
            },
            ..Step::default()
        };

        let steps = Steps::new(BTreeMap::from([
            ("build".to_owned(), shell_rows),
            ("suite".to_owned(), combo_exec),
        ]))
        .expect("sound");
        let all_names: Vec<&str> = steps.all().keys().map(String::as_str).collect();
        let made = steps
            .machine(all_names)
            .expect("written")
            .expect("non-empty");

        // Nominal record types are emitted and passed to shared template machines.
        assert!(made.text.contains("type BuildRow ="), "{}", made.text);
        assert!(made.text.contains("type SuiteRow ="), "{}", made.text);
        assert!(made.text.contains("MATRIX_ROW: BuildRow"), "{}", made.text);
        assert!(
            made.text.contains("suite(OS, ROW: SuiteRow)"),
            "{}",
            made.text
        );

        let mut outputs = BTreeMap::new();
        let ends = made
            .run(|told| {
                if let crate::Told::Ended { step, output, .. } = told {
                    outputs.insert(step.to_owned(), output.to_owned());
                }
            })
            .expect("runs");
        assert!(ends.values().all(|e| *e == crate::End::Passed), "{ends:?}");
        assert_eq!(outputs["build-debug"], "keep|dbg|fast");
        assert_eq!(outputs["build-release"], "keep|rel|opt");
        assert_eq!(outputs["suite-linux-unit"], "linux:not slow:4");
        assert_eq!(outputs["suite-linux-gpu"], "linux:gpu:1");
        assert_eq!(outputs["suite-mac-unit"], "mac:not slow:4");
    }

    #[test]
    fn runtime_guards_skip_cascade_fail_timeout_and_interact_with_controls() {
        use crate::steps::{Description, FinallyOn, FinallyStep, Guard};
        use crate::{End, RunOptions, StepStatus};

        // 1. Default `exit:1` skips and cascades through `needs` (`a -> b -> c`),
        //    while independent sibling `sib` passes and overall run passes;
        //    also verify a step literally named `guard` works cleanly.
        let mut a = Step {
            run: vec!["echo should-not-run".to_owned()],
            files: Some(vec!["**".to_owned()]),
            guard: Some(Guard {
                run: vec!["exit 1".to_owned()],
                ..Guard::default()
            }),
            ..Step::default()
        };
        let b = Step {
            run: vec!["echo b-should-not-run".to_owned()],
            files: Some(vec!["**".to_owned()]),
            needs: vec!["a".to_owned()],
            ..Step::default()
        };
        let c = Step {
            run: vec!["echo c-should-not-run".to_owned()],
            files: Some(vec!["**".to_owned()]),
            needs: vec!["b".to_owned()],
            ..Step::default()
        };
        let sib = Step {
            run: vec!["echo sib-ok".to_owned()],
            files: Some(vec!["**".to_owned()]),
            ..Step::default()
        };
        let named_guard = Step {
            run: vec!["echo ran-guard-step".to_owned()],
            files: Some(vec!["**".to_owned()]),
            guard: Some(Guard {
                run: vec!["exit 0".to_owned()],
                ..Guard::default()
            }),
            ..Step::default()
        };
        let steps = Steps::from_description(Description {
            steps: BTreeMap::from([
                ("a".to_owned(), a.clone()),
                ("b".to_owned(), b.clone()),
                ("c".to_owned(), c.clone()),
                ("sib".to_owned(), sib.clone()),
                ("guard".to_owned(), named_guard),
            ]),
            finally: BTreeMap::from([
                (
                    "always-clean".to_owned(),
                    FinallyStep {
                        on: FinallyOn::Always,
                        run: vec!["echo cleaned".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        ..FinallyStep::default()
                    },
                ),
                (
                    "on-fail".to_owned(),
                    FinallyStep {
                        on: FinallyOn::Failure,
                        run: vec!["echo failed-only".to_owned()],
                        files: Some(vec!["**".to_owned()]),
                        ..FinallyStep::default()
                    },
                ),
            ]),
            ..Description::default()
        })
        .expect("sound");
        let all: Vec<&str> = steps.all().keys().map(String::as_str).collect();
        let made = steps.machine(all).expect("written").expect("non-empty");
        let report = made
            .run_report(&steps, &RunOptions::default(), |_| ())
            .expect("runs");
        assert!(report.passed);
        assert_eq!(report.steps["a"].status, StepStatus::Skipped);
        assert_eq!(report.steps["a"].attempts, 0);
        assert_eq!(report.steps["b"].status, StepStatus::Skipped);
        assert_eq!(report.steps["c"].status, StepStatus::Skipped);
        assert_eq!(report.steps["sib"].status, StepStatus::Passed);
        assert_eq!(report.steps["guard"].status, StepStatus::Passed);
        assert_eq!(report.steps["always-clean"].status, StepStatus::Passed);
        assert_eq!(report.steps["on-fail"].status, StepStatus::NotNeeded);

        // 2. Non-matching exit code (`exit 2` with default `exit:1`) fails `a`
        //    and marks `b`/`c` as `Blocked` (not `Skipped`), firing `on-fail`.
        a.guard = Some(Guard {
            run: vec!["exit 2".to_owned()],
            ..Guard::default()
        });
        let steps_fail = Steps::new(BTreeMap::from([
            ("a".to_owned(), a),
            ("b".to_owned(), b),
            ("c".to_owned(), c),
        ]))
        .expect("sound");
        let made_fail = steps_fail
            .machine(["a", "b", "c"])
            .expect("written")
            .expect("non-empty");
        let ends = made_fail.run(|_| ()).expect("runs");
        assert_eq!(ends["a"], End::Failed);
        assert_eq!(ends["b"], End::Blocked);
        assert_eq!(ends["c"], End::Blocked);

        // 3. `skip_on` rules: `output:false` skips on stdout "false", runs on
        //    "true", and FAILS on exit 1; `exit:1+` skips on exit 42 while
        //    guard timeout still FAILS; `allow_failure` converts guard failure.
        let steps_modes = Steps::new(BTreeMap::from([
            (
                "out-skip".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["echo false".to_owned()],
                        skip_on: vec!["output:false".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "out-run".to_owned(),
                Step {
                    run: vec!["echo ran".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["echo true".to_owned()],
                        skip_on: vec!["output:false".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "out-crash".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["exit 1".to_owned()],
                        skip_on: vec!["output:false".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "any-skip".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["exit 42".to_owned()],
                        skip_on: vec!["exit:1+".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "any-timeout".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["sleep 5".to_owned()],
                        timeout: Some("80ms".to_owned()),
                        skip_on: vec!["exit:1+".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "allowed-guard".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    allow_failure: Some(true),
                    guard: Some(Guard {
                        run: vec!["exit 7".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "retried-guarded".to_owned(),
                Step {
                    run: vec!["exit 1".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    retries: Some(1),
                    guard: Some(Guard {
                        run: vec!["exit 0".to_owned()],
                        skip_on: vec!["exit:1+".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let names: Vec<&str> = steps_modes.all().keys().map(String::as_str).collect();
        let made_modes = steps_modes
            .machine(names)
            .expect("written")
            .expect("non-empty");
        let report_modes = made_modes
            .run_report(&steps_modes, &RunOptions::default(), |_| ())
            .expect("runs");
        assert!(!report_modes.passed);
        assert_eq!(report_modes.steps["out-skip"].status, StepStatus::Skipped);
        assert_eq!(report_modes.steps["out-run"].status, StepStatus::Passed);
        assert_eq!(report_modes.steps["out-crash"].status, StepStatus::Failed);
        assert_eq!(report_modes.steps["out-crash"].exit_status, Some(1));
        assert_eq!(report_modes.steps["any-skip"].status, StepStatus::Skipped);
        assert_eq!(report_modes.steps["any-timeout"].status, StepStatus::Failed);
        assert!(report_modes.steps["any-timeout"].timed_out);
        assert_eq!(
            report_modes.steps["allowed-guard"].status,
            StepStatus::AllowedFailure
        );
        assert_eq!(
            report_modes.steps["retried-guarded"].status,
            StepStatus::Failed
        );
        assert_eq!(report_modes.steps["retried-guarded"].attempts, 2);

        // 4. `--fail-fast` cancels a slow sibling on a real failure while
        //    leaving a skipped step untouched (does NOT trigger fail-fast).
        let ff_steps = Steps::new(BTreeMap::from([
            (
                "skip-fast".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    guard: Some(Guard {
                        run: vec!["exit 1".to_owned()],
                        ..Guard::default()
                    }),
                    ..Step::default()
                },
            ),
            (
                "slow-ok".to_owned(),
                Step {
                    run: vec!["sleep 0.05; echo ok".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let ff_made = ff_steps
            .machine_with(["skip-fast", "slow-ok"], true)
            .expect("written")
            .expect("non-empty");
        let ff_ends = ff_made.run(|_| ()).expect("runs");
        assert_eq!(ff_ends["skip-fast"], End::Skipped);
        assert_eq!(ff_ends["slow-ok"], End::Passed);
    }

    #[test]
    fn dynamic_each_fans_out_validates_format_retries_cancels_and_guards() {
        use std::fs;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};

        use crate::steps::{
            Description, FieldType, FinallyOn, FinallyStep, Foreach, ForeachFormat, Guard,
        };
        use crate::{End, RunOptions, StepStatus, Told};

        static SEQ: AtomicU64 = AtomicU64::new(0);
        let temp = std::env::temp_dir().join(format!(
            "cimple-each-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&temp).expect("temp dir");

        // 1. `json-list` + `json-records` (with `Number` field and `$ITEM` collision
        //    avoidance) + empty list `[]` + combined `guard` + `each` skip +
        //    per-item retries + `finally` phase.
        let retry_flag = temp.join("retry-once.flag");
        let list_step = Step {
            run: vec!["printf 'pkg:%s' '{{pkg}}'".to_owned()],
            files: Some(vec!["**".to_owned()]),
            foreach: Some(Foreach {
                run: vec!["printf '[\"alpha\",\"beta\",\"gamma\"]'".to_owned()],
                exec: Vec::new(),
                format: ForeachFormat::JsonList,
                item: Some("pkg".to_owned()),
                fields: BTreeMap::new(),
                timeout: None,
            }),
            ..Step::default()
        };
        let records_step = Step {
            run: vec!["ITEM=keep; printf '%s|%s|%s' \"$ITEM\" '{{path}}' '{{workers}}'".to_owned()],
            files: Some(vec!["**".to_owned()]),
            foreach: Some(Foreach {
                run: vec![
                    "printf '[{\"path\":\"a\",\"workers\":4},{\"path\":\"b\",\"workers\":2}]'"
                        .to_owned(),
                ],
                exec: Vec::new(),
                format: ForeachFormat::JsonRecords,
                item: None,
                fields: BTreeMap::from([
                    ("path".to_owned(), FieldType::Text),
                    ("workers".to_owned(), FieldType::Number),
                ]),
                timeout: None,
            }),
            ..Step::default()
        };
        let empty_step = Step {
            exec: vec!["printf".to_owned(), "%s".to_owned(), "{{item}}".to_owned()],
            files: Some(vec!["**".to_owned()]),
            foreach: Some(Foreach {
                run: vec!["printf '[]'".to_owned()],
                exec: Vec::new(),
                format: ForeachFormat::JsonList,
                item: None,
                fields: BTreeMap::new(),
                timeout: None,
            }),
            ..Step::default()
        };
        let guarded_each = Step {
            run: vec!["echo '{{item}}'".to_owned()],
            files: Some(vec!["**".to_owned()]),
            guard: Some(Guard {
                run: vec!["exit 1".to_owned()],
                ..Guard::default()
            }),
            foreach: Some(Foreach {
                run: vec!["echo 'should-not-discover'; exit 9".to_owned()],
                exec: Vec::new(),
                format: ForeachFormat::JsonList,
                item: None,
                fields: BTreeMap::new(),
                timeout: None,
            }),
            ..Step::default()
        };
        let retried_each = Step {
            run: vec![format!(
                "if [ '{{{{item}}}}' = 'flaky' ] && [ ! -f '{}' ]; then touch '{}'; exit 1; fi; echo 'ok:{{{{item}}}}'",
                retry_flag.display(),
                retry_flag.display(),
            )],
            files: Some(vec!["**".to_owned()]),
            retries: Some(1),
            foreach: Some(Foreach {
                run: vec!["printf '[\"solid\",\"flaky\"]'".to_owned()],
                exec: Vec::new(),
                format: ForeachFormat::JsonList,
                item: None,
                fields: BTreeMap::new(),
                timeout: None,
            }),
            ..Step::default()
        };

        let steps = Steps::from_description(Description {
            steps: BTreeMap::from([
                ("list".to_owned(), list_step),
                ("records".to_owned(), records_step),
                ("empty".to_owned(), empty_step),
                ("guarded".to_owned(), guarded_each),
                ("retried".to_owned(), retried_each),
            ]),
            finally: BTreeMap::from([(
                "clean".to_owned(),
                FinallyStep {
                    on: FinallyOn::Always,
                    run: vec!["echo clean:{{item}}".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    foreach: Some(Foreach {
                        run: vec!["printf '[\"one\"]'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonList,
                        item: None,
                        fields: BTreeMap::new(),
                        timeout: None,
                    }),
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("sound");

        let all_names: Vec<&str> = steps.all().keys().map(String::as_str).collect();
        let made = steps
            .machine(all_names)
            .expect("written")
            .expect("non-empty");
        assert!(
            made.text
                .contains("type RecordsItem = (path: Text, workers: Number)"),
            "{}",
            made.text
        );
        assert!(made.text.contains("for E in ITEMS"), "{}", made.text);
        assert!(
            made.text.contains("EACH_ITEM: RecordsItem"),
            "{}",
            made.text
        );

        let mut outputs: BTreeMap<String, String> = BTreeMap::new();
        let report = made
            .run_report(&steps, &RunOptions::default(), |told| {
                if let Told::Ended { step, output, .. } = told {
                    outputs.insert(step.to_owned(), output.to_owned());
                }
            })
            .expect("runs");
        assert!(report.passed, "{report:?}");
        assert_eq!(report.steps["list"].status, StepStatus::Passed);
        for pkg in ["pkg:alpha", "pkg:beta", "pkg:gamma"] {
            assert!(outputs["list"].contains(pkg), "{}", outputs["list"]);
        }
        assert_eq!(report.steps["records"].status, StepStatus::Passed);
        assert!(
            outputs["records"].contains("keep|a|4"),
            "{}",
            outputs["records"]
        );
        assert!(
            outputs["records"].contains("keep|b|2"),
            "{}",
            outputs["records"]
        );
        assert_eq!(report.steps["empty"].status, StepStatus::Passed);
        assert_eq!(report.steps["guarded"].status, StepStatus::Skipped);
        assert_eq!(report.steps["retried"].status, StepStatus::Passed);
        assert_eq!(report.steps["retried"].attempts, 2);
        assert_eq!(report.steps["clean"].status, StepStatus::Passed);
        assert_eq!(outputs["clean"], "clean:one");

        // 2. Format mismatch diagnostics: bad JSON, wrong type, missing field,
        //    wrong field type, plus `allow_failure` on bad format and downstream blocking.
        let bad_cases = Steps::new(BTreeMap::from([
            (
                "bad-json".to_owned(),
                Step {
                    run: vec!["echo '{{item}}'".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    foreach: Some(Foreach {
                        run: vec!["printf 'not json'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonList,
                        item: None,
                        fields: BTreeMap::new(),
                        timeout: None,
                    }),
                    ..Step::default()
                },
            ),
            (
                "after-bad".to_owned(),
                Step {
                    run: vec!["echo nope".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    needs: vec!["bad-json".to_owned()],
                    ..Step::default()
                },
            ),
            (
                "bad-field".to_owned(),
                Step {
                    run: vec!["echo '{{path}}:{{workers}}'".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    foreach: Some(Foreach {
                        run: vec!["printf '[{\"path\":\"a\",\"workers\":\"four\"}]'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonRecords,
                        item: None,
                        fields: BTreeMap::from([
                            ("path".to_owned(), FieldType::Text),
                            ("workers".to_owned(), FieldType::Number),
                        ]),
                        timeout: None,
                    }),
                    ..Step::default()
                },
            ),
            (
                "missing-field".to_owned(),
                Step {
                    run: vec!["echo '{{path}}'".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    foreach: Some(Foreach {
                        run: vec!["printf '[{\"path\":\"a\"}]'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonRecords,
                        item: None,
                        fields: BTreeMap::from([
                            ("path".to_owned(), FieldType::Text),
                            ("workers".to_owned(), FieldType::Number),
                        ]),
                        timeout: None,
                    }),
                    ..Step::default()
                },
            ),
            (
                "allowed-bad".to_owned(),
                Step {
                    run: vec!["echo '{{item}}'".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    allow_failure: Some(true),
                    foreach: Some(Foreach {
                        run: vec!["printf '[1, 2]'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonList,
                        item: None,
                        fields: BTreeMap::new(),
                        timeout: None,
                    }),
                    ..Step::default()
                },
            ),
        ]))
        .expect("sound");
        let bad_names: Vec<&str> = bad_cases.all().keys().map(String::as_str).collect();
        let bad_made = bad_cases
            .machine(bad_names)
            .expect("written")
            .expect("non-empty");
        let mut errs: BTreeMap<String, String> = BTreeMap::new();
        let bad_ends = bad_made
            .run(|told| {
                if let Told::Ended { step, errors, .. } = told {
                    errs.insert(step.to_owned(), errors.to_owned());
                }
            })
            .expect("runs");
        assert_eq!(bad_ends["bad-json"], End::Failed);
        assert!(
            errs["bad-json"].contains("invalid JSON"),
            "{}",
            errs["bad-json"]
        );
        assert_eq!(bad_ends["after-bad"], End::Blocked);
        assert_eq!(bad_ends["bad-field"], End::Failed);
        assert!(
            errs["bad-field"].contains("field `workers` expected integer, got string"),
            "{}",
            errs["bad-field"]
        );
        assert_eq!(bad_ends["missing-field"], End::Failed);
        assert!(
            errs["missing-field"].contains("missing required field `workers`"),
            "{}",
            errs["missing-field"]
        );
        assert_eq!(bad_ends["allowed-bad"], End::AllowedFailure);
        assert!(
            errs["allowed-bad"].contains("expected a JSON array of strings"),
            "{}",
            errs["allowed-bad"]
        );

        // 3. `--fail-fast` cancels slow sibling items inside a single `each` step.
        let ff_each = Steps::new(BTreeMap::from([(
            "shards".to_owned(),
            Step {
                run: vec!["if [ '{{item}}' = 'fail' ]; then exit 3; else sleep 5; fi".to_owned()],
                files: Some(vec!["**".to_owned()]),
                foreach: Some(Foreach {
                    run: vec!["printf '[\"fail\",\"slow\"]'".to_owned()],
                    exec: Vec::new(),
                    format: ForeachFormat::JsonList,
                    item: None,
                    fields: BTreeMap::new(),
                    timeout: None,
                }),
                ..Step::default()
            },
        )]))
        .expect("sound");
        let ff_made = ff_each
            .machine_with(["shards"], true)
            .expect("written")
            .expect("non-empty");
        let started = Instant::now();
        let ff_ends = ff_made.run(|_| ()).expect("runs");
        assert_eq!(ff_ends["shards"], End::Failed);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "fail-fast should cancel slow sibling item promptly"
        );

        let _ = fs::remove_dir_all(&temp);
    }
}
