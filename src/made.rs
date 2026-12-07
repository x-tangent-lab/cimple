//! The machine that the steps of a change make: its text, as a machine
//! file, and the flat machine that runs.

use std::collections::{BTreeMap, BTreeSet};

use machine::syntax::{
    Argument, Body, Definition, Imported, MachineDefinition, Module, ModulePath, Place,
    Step as MachineStep, Term, Use,
};
use machine::{Diagnostic, Flat, Program};

use crate::order;
use crate::steps::{Steps, WHOLE};

/// The machine of the steps that a change needs.
#[derive(Debug, Clone)]
pub struct Made {
    /// Its machine file, in the layout of the language.
    pub text: String,
    /// The steps that it holds, in the order of their names.
    pub steps: Vec<String>,
    pub(crate) flat: Flat,
}

impl Steps {
    /// Makes the machine of the steps that `needed` names, or none when it
    /// names no step. When two or more steps are needed, they form one
    /// static dependency graph under `all` in topological order, with
    /// minimal `<` edges between steps. A step that is left out is passed
    /// over: the steps that wait for it wait, in its place, for the steps
    /// that it waits for.
    ///
    /// A name that is no step is an error, and so is anything that the
    /// machine language refuses in the machine.
    pub fn machine<'a>(
        &self,
        needed: impl IntoIterator<Item = &'a str>,
    ) -> Result<Option<Made>, Vec<String>> {
        let needed: BTreeSet<&str> = needed.into_iter().collect();
        if needed.is_empty() {
            return Ok(None);
        }
        let mut definitions = Vec::with_capacity(needed.len() + 1);
        for &name in &needed {
            let step = self.all().get(name);
            let step = step.ok_or_else(|| vec![format!("`{name}` is not a step")])?;
            definitions.push(Definition::Machine(MachineDefinition {
                name: name.to_owned(),
                parameters: Vec::new(),
                ends: None,
                body: Body::Step(work(&step.run)),
                place: Place::default(),
            }));
        }

        let ordered = order::dag(&needed, self.waits());
        let (uses, whole) = if ordered.len() == 1 {
            (Vec::new(), call(ordered[0].0))
        } else {
            let uses = vec![Use {
                path: ModulePath {
                    dots: 0,
                    parts: vec!["std".to_owned()],
                },
                alias: None,
                names: vec![Imported {
                    name: "all".to_owned(),
                    alias: None,
                    place: Place::default(),
                }],
                place: Place::default(),
            }];
            let branches: Vec<Term> = ordered
                .into_iter()
                .map(|(name, after)| {
                    if after.is_empty() {
                        call(name)
                    } else {
                        Term::After {
                            term: Box::new(call(name)),
                            after: after.into_iter().map(str::to_owned).collect(),
                            place: Place::default(),
                        }
                    }
                })
                .collect();
            let all = Term::Name {
                module: None,
                name: "all".to_owned(),
                arguments: Some(vec![Argument::Given(Term::Side(branches))]),
                place: Place::default(),
            };
            (uses, all)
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
        let steps = needed.iter().map(|&name| name.to_owned()).collect();
        Ok(Some(Made { text, steps, flat }))
    }
}

/// Calls a step by its name, with no argument.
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

/// The work of a step, as a syntax-tree step: its command line as it is
/// when `$` preserves it verbatim, and an argument list for `/bin/sh -c`
/// whenever it holds a line break, leading or trailing whitespace, or ends
/// with `\`. Several commands are one command line, where the shell reads
/// each one whole, in turn, until one fails.
fn work(run: &[String]) -> MachineStep {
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
                    files: Vec::new(),
                    needs: needs.map(|other| NAMES[other].to_owned()).collect(),
                    after: Vec::new(),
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
                            let step = task.state.rsplit('/').next().expect("has a name");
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
    /// from, and words like `part-1`, `blocked`, and `end`.
    #[test]
    fn a_step_can_have_a_name_that_the_machine_file_uses() {
        let needs = [
            ("run", vec![]),
            ("jobs", vec!["run"]),
            ("std", vec![]),
            ("part-1", vec!["std"]),
            ("end", vec!["jobs", "part-1"]),
        ];
        let steps = needs.into_iter().map(|(name, needs)| {
            let step = Step {
                run: vec!["true".to_owned()],
                files: Vec::new(),
                needs: needs.into_iter().map(str::to_owned).collect(),
                after: Vec::new(),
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
