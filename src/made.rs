//! The machine that the steps of a change make: its text, as a machine
//! file, and the flat machine that runs.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use machine::syntax::{
    Argument, Arm, Body, Cap, Definition, Ending, Field, Head, Imported, Limit, Literal,
    MachineDefinition, Module, ModulePath, Parameter, Pattern, PatternField, Place,
    StateDefinition, States, Step as MachineStep, Target, Term, TypeBody, TypeDefinition,
    TypeExpression, TypeField, TypeParameter, Use,
};
use machine::{Diagnostic, Does, Flat, Program};

use crate::order::{self, Scheduled};
use crate::plan::Plan;
use crate::steps::{
    FinallyOn, Guard, Segment, SkipOn, Step, Steps, TemplateSpec, WHOLE, parse_template,
};

/// Role of a `Does::Work` state inside a compiled [`Made`] flat machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkRole {
    /// The step's main command (`run` or `exec`).
    Step,
    /// The step's runtime guard (`guard.run` or `guard.exec`).
    Guard,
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
}

/// A compiled `machine` representing the needed steps and their DAG order.
///
/// Built by [`Steps::machine`], [`Steps::machine_with`], or
/// [`Steps::machine_for_plan`], and executed via [`Made::run`],
/// [`Made::run_with`], or [`Made::run_report`].
#[derive(Debug, Clone)]
pub struct Made {
    /// Canonical `.machine` source text formatted by `machine::format_module`.
    pub text: String,
    /// Names of the steps included in this machine, sorted alphabetically.
    pub steps: Vec<String>,
    pub(crate) flat: Flat,
    pub(crate) state_work: BTreeMap<String, StateWork>,
    pub(crate) step_meta: BTreeMap<String, StepMeta>,
    pub(crate) main_steps: BTreeSet<String>,
    pub(crate) failure_only: BTreeSet<String>,
    pub(crate) main_order: Vec<String>,
    pub(crate) finally_order: Vec<String>,
    pub(crate) deps: BTreeMap<String, Vec<String>>,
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
            .filter(|name| {
                self.all()
                    .get(*name)
                    .is_some_and(|step| step.guard.is_some())
            })
            .collect();
        self.compile_machine(needed_raw, &active_guards, fail_fast)
    }

    /// Compiles the scheduled steps from a [`Plan`] into a [`Made`] machine,
    /// activating runtime `guard` states only for steps where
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
        let needed_raw: BTreeSet<&str> = plan.order.iter().map(String::as_str).collect();
        let active_guards: BTreeSet<&str> = needed_raw
            .iter()
            .copied()
            .filter(|name| plan.steps.get(*name).is_some_and(|step| step.guarded))
            .collect();
        self.compile_machine(needed_raw, &active_guards, fail_fast)
    }

    fn compile_machine(
        &self,
        needed_raw: BTreeSet<&str>,
        active_guards: &BTreeSet<&str>,
        fail_fast: bool,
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
        let main_can_fail = main_set.iter().any(|name| !self.all()[*name].allow_failure);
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

        // Collect metadata + template groups for active steps.
        let mut step_meta = BTreeMap::new();
        let mut by_template: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for &name in &needed {
            let step = &self.all()[name];
            let guard_active = active_guards.contains(name) && step.guard.is_some();
            step_meta.insert(
                name.to_owned(),
                StepMeta {
                    dir: step.dir.clone(),
                    env: step.env.clone(),
                    retries: step.retries.unwrap_or(0),
                    allow_failure: step.allow_failure,
                    guard_skip: guard_active
                        .then(|| self.guard_skip(name).expect("validated").clone()),
                },
            );
            if !guard_active && let Some(binding) = self.binding(name) {
                by_template
                    .entry(binding.template.as_str())
                    .or_default()
                    .push(name);
            }
        }

        // Decide which matrix templates compile to one shared parameterized
        // machine definition (`template(PARAM, ...) = ...` or nominal record
        // `template(ROW: TemplateRow) = ...`) vs concrete per-instance
        // definitions (for guarded instances or multi-command `run` with quotes).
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

        // Emit record type definitions first, then machine definitions in
        // sorted name order (templates and plain/concrete steps).
        let mut type_defs: Vec<Definition> = Vec::new();
        let mut def_map: BTreeMap<&str, MachineDefinition> = BTreeMap::new();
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
            def_map.insert(tmpl_name, template_machine(tmpl_name, spec, shared));
        }
        for &name in &needed {
            let guard_active = active_guards.contains(name) && self.all()[name].guard.is_some();
            if !guard_active
                && let Some(binding) = self.binding(name)
                && shared_templates.contains_key(binding.template.as_str())
            {
                continue;
            }
            let step = &self.all()[name];
            let timeout = self.timeout(name);
            let guard_spec = guard_active.then(|| GuardSpec {
                step: guard_work(step.guard.as_ref().expect("guard present")),
                timeout: self.guard_timeout(name),
                skip: self.guard_skip(name).expect("validated skip_on"),
            });
            def_map.insert(name, step_machine(name, step, timeout, guard_spec));
        }
        let mut reserved_names: BTreeSet<String> = def_map.keys().map(|&k| k.to_owned()).collect();
        reserved_names.insert(WHOLE.to_owned());
        let mut definitions: Vec<Definition> = type_defs;
        definitions.extend(def_map.into_values().map(Definition::Machine));

        let step_call = |name: &str, labeled: bool| -> Term {
            let guard_active = active_guards.contains(name) && self.all()[name].guard.is_some();
            if !guard_active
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

        let mut need_all = false;
        let mut need_fail_fast = false;
        let mut helper_defs: Vec<MachineDefinition> = Vec::new();
        let mut run_all_name: Option<String> = None;
        let mut run_ff_name: Option<String> = None;
        let mut run_ok_name: Option<String> = None;

        let mut phase_term =
            |ordered: &[Scheduled<'_>], use_fail_fast: bool, phase_can_fail: bool| -> Term {
                if ordered.len() == 1 {
                    return step_call(ordered[0].step, false);
                }
                let has_guard = ordered.iter().any(|item| {
                    active_guards.contains(item.step) && self.all()[item.step].guard.is_some()
                });
                let combinator = if has_guard {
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
                        if item.after.is_empty() {
                            term
                        } else {
                            Term::After {
                                term: Box::new(term),
                                after: item.after.iter().map(|&dep| dep.to_owned()).collect(),
                                place: Place::default(),
                            }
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

        let main_ordered = order::dag(&main_set, self.waits());
        let always_ordered = order::dag(&always_set, self.waits());
        let fail_cleanup_set: BTreeSet<&str> = always_set.union(&failure_set).copied().collect();
        let fail_cleanup_ordered = order::dag(&fail_cleanup_set, self.waits());
        let always_can_fail = always_set
            .iter()
            .any(|name| !self.all()[*name].allow_failure);
        let fail_cleanup_can_fail = fail_cleanup_set
            .iter()
            .any(|name| !self.all()[*name].allow_failure);

        let phase_can_skip_directly = |ordered: &[Scheduled<'_>]| -> bool {
            ordered.len() == 1
                && active_guards.contains(ordered[0].step)
                && self.all()[ordered[0].step].guard.is_some()
        };

        let two_phase = !main_ordered.is_empty() && !fail_cleanup_ordered.is_empty();
        let check_def = if !two_phase {
            let (ordered, use_ff, can_fail) = if !main_ordered.is_empty() {
                (&main_ordered, fail_fast, main_can_fail)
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

            let mut states = Vec::new();
            let main_ok_target = if always_ordered.is_empty() {
                ok_end()
            } else {
                Target::State {
                    name: "finally-pass".to_owned(),
                    arguments: Vec::new(),
                }
            };
            let mut main_arms = vec![ok_or_skipped_arm(
                phase_can_skip_directly(&main_ordered),
                main_ok_target,
            )];
            if main_can_fail {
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
            if !always_ordered.is_empty() {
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

            let can_end_fail = main_can_fail || always_can_fail;
            let ok_out = TypeExpression::Outcome {
                head: Head::Ok,
                fields: None,
            };
            let ends = if can_end_fail {
                TypeExpression::Union(vec![
                    ok_out,
                    TypeExpression::Outcome {
                        head: Head::Fail,
                        fields: Some(vec![TypeField::Literal(Literal::Word("failed".to_owned()))]),
                    },
                ])
            } else {
                ok_out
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
        let mut state_work = BTreeMap::new();
        if !two_phase {
            let ordered = if !main_ordered.is_empty() {
                &main_ordered
            } else {
                &always_ordered
            };
            index_work_states(&flat, ordered, &guarded_set, &mut state_work);
        } else {
            index_phase_states(&flat, "main", &main_ordered, &guarded_set, &mut state_work);
            if !always_ordered.is_empty() {
                index_phase_states(
                    &flat,
                    "finally-pass",
                    &always_ordered,
                    &guarded_set,
                    &mut state_work,
                );
            }
            if main_can_fail {
                index_phase_states(
                    &flat,
                    "finally-fail",
                    &fail_cleanup_ordered,
                    &guarded_set,
                    &mut state_work,
                );
            }
        }

        let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in main_ordered
            .iter()
            .chain(&always_ordered)
            .chain(&fail_cleanup_ordered)
        {
            deps.entry(item.step.to_owned())
                .or_default()
                .extend(item.after.iter().map(|&dep| dep.to_owned()));
        }
        for list in deps.values_mut() {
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
            step_meta,
            main_steps,
            failure_only,
            main_order,
            finally_order,
            deps,
        }))
    }
}

/// Active runtime guard specification passed to [`build_step_machine`].
struct GuardSpec<'a> {
    step: MachineStep,
    timeout: Option<Duration>,
    skip: &'a SkipOn,
}

/// Builds the machine definition for one concrete step.
fn step_machine(
    name: &str,
    step: &Step,
    timeout: Option<Duration>,
    guard: Option<GuardSpec<'_>>,
) -> MachineDefinition {
    build_step_machine(
        name,
        Vec::new(),
        work(step),
        timeout,
        step.retries.unwrap_or(0),
        step.allow_failure,
        guard,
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
    )
}

/// Shared builder for a step machine: a one-step machine when it has no
/// timeout, retries, `allow_failure`, or active `guard`; otherwise a state
/// machine carrying the optional `guard` state followed by `run`.
fn build_step_machine(
    name: &str,
    parameters: Vec<Parameter>,
    work_step: MachineStep,
    timeout: Option<Duration>,
    retries: u32,
    allow_failure: bool,
    guard: Option<GuardSpec<'_>>,
) -> MachineDefinition {
    if !allow_failure && timeout.is_none() && retries == 0 && guard.is_none() {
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
    let skipped_end = || Target::End {
        levels: 1,
        ending: Some(Ending::Outcome {
            head: Head::Named("skipped".to_owned()),
            values: Vec::new(),
        }),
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
    if let Some(g) = guard {
        let mut guard_arms = Vec::new();
        if g.timeout.is_some() {
            let target = if allow_failure {
                allowed_end()
            } else {
                guard_emits_timed_out = true;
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
                name: "run".to_owned(),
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
                guard_emits_fail_triple = true;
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
        states.push(StateDefinition {
            name: "guard".to_owned(),
            parameters: Vec::new(),
            cap: None,
            limit: g.timeout.map(Limit::Duration),
            step: g.step,
            arms: guard_arms,
            place: Place::default(),
        });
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
    if has_guard {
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

/// Maps every `Does::Work` state path in `flat` to its owning step name and
/// role (`Step` or `Guard`), matching branches in `Does::Parallel` positionally
/// against `ordered`.
fn index_work_states(
    flat: &Flat,
    ordered: &[Scheduled<'_>],
    guarded: &BTreeSet<&str>,
    out: &mut BTreeMap<String, StateWork>,
) {
    if ordered.len() == 1 {
        mark_work_states(
            flat,
            ordered[0].step,
            guarded.contains(ordered[0].step),
            out,
        );
        return;
    }
    for step in flat.states().values() {
        if let Does::Parallel(branches) = &step.does {
            for (branch, item) in branches.iter().zip(ordered) {
                mark_work_states(&branch.flat, item.step, guarded.contains(item.step), out);
            }
        }
    }
}

/// Maps work states belonging to one phase state (`prefix` or `prefix/...`)
/// in a two-phase `check` machine against `ordered`.
fn index_phase_states(
    flat: &Flat,
    prefix: &str,
    ordered: &[Scheduled<'_>],
    guarded: &BTreeSet<&str>,
    out: &mut BTreeMap<String, StateWork>,
) {
    let slash_prefix = format!("{prefix}/");
    for (state, step) in flat.states() {
        if state != prefix && !state.starts_with(&slash_prefix) {
            continue;
        }
        match &step.does {
            Does::Work(_) if ordered.len() == 1 => {
                let owner = ordered[0].step;
                let role = work_role(state, guarded.contains(owner));
                out.insert(
                    state.clone(),
                    StateWork {
                        step: owner.to_owned(),
                        role,
                    },
                );
            }
            Does::Parallel(branches) => {
                for (branch, item) in branches.iter().zip(ordered) {
                    mark_work_states(&branch.flat, item.step, guarded.contains(item.step), out);
                }
            }
            _ => {}
        }
    }
}

/// Assigns every `Does::Work` state in `flat` (recursively) to `owner`.
fn mark_work_states(
    flat: &Flat,
    owner: &str,
    is_guarded: bool,
    out: &mut BTreeMap<String, StateWork>,
) {
    for (state, step) in flat.states() {
        match &step.does {
            Does::Work(_) => {
                out.insert(
                    state.clone(),
                    StateWork {
                        step: owner.to_owned(),
                        role: work_role(state, is_guarded),
                    },
                );
            }
            Does::Parallel(branches) => {
                for branch in branches {
                    mark_work_states(&branch.flat, owner, is_guarded, out);
                }
            }
            _ => {}
        }
    }
}

/// Classifies a flattened `Does::Work` state as [`WorkRole::Guard`] when its
/// owning step has an active guard and the state path ends in `guard`.
fn work_role(state: &str, is_guarded: bool) -> WorkRole {
    if is_guarded && (state == "guard" || state.ends_with("/guard")) {
        WorkRole::Guard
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

/// Builds a unique PascalCase `machine` record type name (`<Template>Row`).
fn unique_record_type_name(template: &str, used: &mut BTreeSet<String>) -> String {
    let mut base = String::new();
    for part in template.split('-') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            base.push(first.to_ascii_uppercase());
            base.extend(chars);
        }
    }
    base.push_str("Row");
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
    if !spec.exec.is_empty() {
        return MachineStep::Arguments(
            spec.exec
                .iter()
                .map(|arg| render_for_machine(arg, targets, false))
                .collect(),
        );
    }
    let needs_args = match spec.run.as_slice() {
        [one] => one.contains('\n') || one.trim() != one || one.ends_with('\\'),
        several => several
            .iter()
            .any(|cmd| cmd.contains('\n') || cmd.ends_with('\\')),
    };
    let is_command = !needs_args;
    let line = match spec.run.as_slice() {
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
            files: vec!["**".to_owned()],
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
            files: vec!["**".to_owned()],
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
            files: vec!["**".to_owned()],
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
            files: vec!["**".to_owned()],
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
            files: vec!["**".to_owned()],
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
            files: vec!["**".to_owned()],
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
                exclude: vec![BTreeMap::from([
                    ("os".to_owned(), "mac".to_owned()),
                    ("rows".to_owned(), "gpu".to_owned()),
                ])],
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
            files: vec!["**".to_owned()],
            guard: Some(Guard {
                run: vec!["exit 1".to_owned()],
                ..Guard::default()
            }),
            ..Step::default()
        };
        let b = Step {
            run: vec!["echo b-should-not-run".to_owned()],
            files: vec!["**".to_owned()],
            needs: vec!["a".to_owned()],
            ..Step::default()
        };
        let c = Step {
            run: vec!["echo c-should-not-run".to_owned()],
            files: vec!["**".to_owned()],
            needs: vec!["b".to_owned()],
            ..Step::default()
        };
        let sib = Step {
            run: vec!["echo sib-ok".to_owned()],
            files: vec!["**".to_owned()],
            ..Step::default()
        };
        let named_guard = Step {
            run: vec!["echo ran-guard-step".to_owned()],
            files: vec!["**".to_owned()],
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
                        files: vec!["**".to_owned()],
                        ..FinallyStep::default()
                    },
                ),
                (
                    "on-fail".to_owned(),
                    FinallyStep {
                        on: FinallyOn::Failure,
                        run: vec!["echo failed-only".to_owned()],
                        files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
                    allow_failure: true,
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
                    files: vec!["**".to_owned()],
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
}
