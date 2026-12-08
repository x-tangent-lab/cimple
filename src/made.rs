//! The machine that the steps of a change make: its text, as a machine
//! file, and the flat machine that runs.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use machine::syntax::{
    Argument, Arm, Body, Cap, Definition, Ending, Head, Imported, Limit, Literal,
    MachineDefinition, Module, ModulePath, Pattern, Place, StateDefinition, States,
    Step as MachineStep, Target, Term, TypeExpression, TypeField, Use,
};
use machine::{Diagnostic, Does, Flat, Program};

use crate::order;
use crate::steps::{Step, Steps, WHOLE};

/// Per-step execution metadata carried alongside the compiled flat machine.
#[derive(Debug, Clone)]
pub(crate) struct StepMeta {
    pub(crate) dir: Option<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) retries: u32,
}

/// A compiled `machine` representing the needed steps and their DAG order.
///
/// Built by [`Steps::machine`] or [`Steps::machine_with`], and executed via
/// [`Made::run`], [`Made::run_with`], or [`Made::run_report`].
#[derive(Debug, Clone)]
pub struct Made {
    /// Canonical `.machine` source text formatted by `machine::format_module`.
    pub text: String,
    /// Names of the steps included in this machine, sorted alphabetically.
    pub steps: Vec<String>,
    pub(crate) flat: Flat,
    pub(crate) state_steps: BTreeMap<String, String>,
    pub(crate) step_meta: BTreeMap<String, StepMeta>,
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
        let needed: BTreeSet<&str> = needed.into_iter().collect();
        if needed.is_empty() {
            return Ok(None);
        }
        let mut definitions = Vec::with_capacity(needed.len() + 1);
        let mut step_meta = BTreeMap::new();
        for &name in &needed {
            let step = self.all().get(name);
            let step = step.ok_or_else(|| vec![format!("`{name}` is not a step")])?;
            let timeout = self.timeout(name);
            definitions.push(Definition::Machine(step_machine(name, step, timeout)));
            step_meta.insert(
                name.to_owned(),
                StepMeta {
                    dir: step.dir.clone(),
                    env: step.env.clone(),
                    retries: step.retries.unwrap_or(0),
                },
            );
        }

        let ordered = order::dag(&needed, self.waits());
        let (uses, whole) = if ordered.len() == 1 {
            (Vec::new(), call(ordered[0].step))
        } else {
            let combinator = if fail_fast { "fail-fast" } else { "all" };
            let uses = vec![Use {
                path: ModulePath {
                    dots: 0,
                    parts: vec!["std".to_owned()],
                },
                alias: None,
                names: vec![Imported {
                    name: combinator.to_owned(),
                    alias: None,
                    place: Place::default(),
                }],
                place: Place::default(),
            }];
            let branches: Vec<Term> = ordered
                .into_iter()
                .map(|item| {
                    if item.after.is_empty() {
                        call(item.step)
                    } else {
                        Term::After {
                            term: Box::new(call(item.step)),
                            after: item.after.into_iter().map(str::to_owned).collect(),
                            place: Place::default(),
                        }
                    }
                })
                .collect();
            let combined = Term::Name {
                module: None,
                name: combinator.to_owned(),
                arguments: Some(vec![Argument::Given(Term::Side(branches))]),
                place: Place::default(),
            };
            (uses, combined)
        };
        definitions.push(Definition::Machine(MachineDefinition {
            name: WHOLE.to_owned(),
            parameters: Vec::new(),
            ends: None,
            body: Body::Step(MachineStep::Run(whole)),
            place: Place::default(),
        }));

        let module = Module { uses, definitions };
        let text = machine::format_module(&module).map_err(|wrong| vec![wrong.to_string()])?;
        // What the machine language refuses in the machine, with its text.
        let refused = |mut wrong: Vec<String>| {
            wrong.push(format!("in the machine of the steps:\n{text}"));
            wrong
        };
        let program =
            Program::of(module, &BTreeMap::new()).map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let flat = program
            .flatten(Some(WHOLE), &BTreeMap::new())
            .map_err(|wrong| refused(diagnostics(wrong.0)))?;
        let mut wrong = diagnostics(flat.check());
        wrong.extend(flat.shell_check());
        if !wrong.is_empty() {
            return Err(refused(wrong));
        }
        let mut state_steps = BTreeMap::new();
        index_work_states(&flat, &needed, &mut state_steps);
        let steps = needed.iter().map(|&name| name.to_owned()).collect();
        Ok(Some(Made {
            text,
            steps,
            flat,
            state_steps,
            step_meta,
        }))
    }
}

/// Builds the machine definition for one step: a one-step machine when it has
/// neither a timeout nor retries, or a single-state machine carrying its time
/// limit and/or retry cap otherwise.
fn step_machine(name: &str, step: &Step, timeout: Option<Duration>) -> MachineDefinition {
    let work_step = work(step);
    let retries = step.retries.unwrap_or(0);
    if timeout.is_none() && retries == 0 {
        return MachineDefinition {
            name: name.to_owned(),
            parameters: Vec::new(),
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

    let (ends, cap, arms) = if retries > 0 {
        let exhausted_type = TypeExpression::Outcome {
            head: Head::Fail,
            fields: Some(vec![TypeField::Literal(Literal::Word(
                "exhausted".to_owned(),
            ))]),
        };
        let exhausted_arm = Arm {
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
        };
        let retry_arm = Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Fail,
                fields: None,
                bind: None,
            }],
            target: Target::State {
                name: "run".to_owned(),
                arguments: Vec::new(),
            },
            place: Place::default(),
        };
        (
            TypeExpression::Union(vec![ok_type, exhausted_type]),
            Some(Cap::Number(u64::from(retries) + 1)),
            vec![ok_arm, exhausted_arm, retry_arm],
        )
    } else {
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
        let timeout_arm = Arm {
            early: false,
            patterns: vec![Pattern::Outcome {
                head: Head::Timeout,
                fields: None,
                bind: None,
            }],
            target: Target::End {
                levels: 1,
                ending: Some(Ending::Outcome {
                    head: Head::Fail,
                    values: vec![call("timed-out")],
                }),
            },
            place: Place::default(),
        };
        let fail_arm = Arm {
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
        };
        (
            TypeExpression::Union(vec![ok_type, timed_out_type, fail_type]),
            None,
            vec![ok_arm, timeout_arm, fail_arm],
        )
    };

    MachineDefinition {
        name: name.to_owned(),
        parameters: Vec::new(),
        ends: Some(ends),
        body: Body::States(States {
            shared: Vec::new(),
            states: vec![StateDefinition {
                name: "run".to_owned(),
                parameters: Vec::new(),
                cap,
                limit: timeout.map(Limit::Duration),
                step: work_step,
                arms,
                place: Place::default(),
            }],
            inner: Vec::new(),
        }),
        place: Place::default(),
    }
}

/// Maps every `Does::Work` state path in `flat` to the step name that owns it.
fn index_work_states(flat: &Flat, steps: &BTreeSet<&str>, out: &mut BTreeMap<String, String>) {
    let single = (steps.len() == 1).then(|| *steps.first().expect("one step"));
    for (state, step) in flat.states() {
        match &step.does {
            Does::Work(_) => {
                // Multi-state step machines (timeout/retries) record the step
                // name in `within`; one-step machines use the step name as
                // their final state segment; a single step aliased by
                // `check = <step>` flattens its states directly at the root.
                let owner = single
                    .or_else(|| {
                        step.within
                            .iter()
                            .rev()
                            .find_map(|call| steps.get(call.machine.as_str()).copied())
                    })
                    .or_else(|| state.rsplit('/').next().and_then(|s| steps.get(s).copied()));
                if let Some(name) = owner {
                    out.insert(state.clone(), name.to_owned());
                }
            }
            Does::Parallel(branches) => {
                for branch in branches {
                    index_work_states(&branch.flat, steps, out);
                }
            }
            _ => {}
        }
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

/// The work of a step, as a syntax-tree step: `exec` compiles directly to an
/// argument list with no shell; `run` compiles to `$` when preserved verbatim
/// or `["/bin/sh", "-c", ...]` whenever it holds a line break, leading or
/// trailing whitespace, or ends with `\`. Several shell commands join via
/// `eval '...' && eval '...'` so each runs whole in one shell until one fails.
fn work(step: &Step) -> MachineStep {
    if !step.exec.is_empty() {
        return MachineStep::Arguments(
            step.exec
                .iter()
                .map(|arg| arg.replace("{{", "{{{{"))
                .collect(),
        );
    }
    let line = match step.run.as_slice() {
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

    use crate::steps::{Step, Steps};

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
                                .state_steps
                                .get(&task.state)
                                .expect("state mapped")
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
}
