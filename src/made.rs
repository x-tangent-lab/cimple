//! The machine that the steps of a change make: its text, as a machine
//! file, and the flat machine that runs.

use std::collections::{BTreeMap, BTreeSet};

use machine::{Flat, Program};

use crate::order::{self, Written};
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
    /// names no step. A step and the steps that wait for it are written one
    /// after the other, and steps with no order between them side by side
    /// under `all`. A step that is left out is passed over: the steps that
    /// wait for it wait, in its place, for the steps that it waits for.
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
        let mut lines = String::new();
        for name in &needed {
            let step = self.all().get(*name);
            let step = step.ok_or_else(|| vec![format!("`{name}` is not a step")])?;
            lines += &format!("{name} = {}\n", work(&step.run));
        }
        let written = order::written(&needed, self.waits()).map_err(|crossed| vec![crossed])?;
        let import = if side_by_side(&written) {
            "use std: all\n\n"
        } else {
            ""
        };
        let mut parts = Parts {
            steps: self,
            lines: String::new(),
            count: 0,
        };
        let whole = parts.said(&written);
        let parts = parts.lines;
        let text = format!("{import}{lines}\n{parts}{WHOLE} = {whole}\n");
        // What the machine language refuses in the machine, with its text.
        let refused = |mut wrong: Vec<String>| {
            wrong.push(format!("in the machine of the steps:\n{text}"));
            wrong
        };
        let laid = machine::format(&text).map_err(|wrong| refused(vec![wrong.to_string()]))?;
        let module = machine::parse(&laid).map_err(|wrong| refused(vec![wrong.to_string()]))?;
        let program = Program::of(module, &BTreeMap::new()).map_err(|wrong| refused(wrong.0))?;
        let flat = program.flatten(Some(WHOLE), &BTreeMap::new());
        let flat = flat.map_err(|wrong| refused(wrong.0))?;
        let mut wrong = flat.check();
        wrong.extend(flat.shell_check());
        if !wrong.is_empty() {
            return Err(refused(wrong));
        }
        let text = laid;
        let steps = needed.iter().map(|&name| name.to_owned()).collect();
        Ok(Some(Made { text, steps, flat }))
    }
}

/// Whether any steps stand side by side, which `all` then runs.
fn side_by_side(written: &Written) -> bool {
    match written {
        Written::Step(_) => false,
        Written::Side(_) => true,
        Written::Sequence(parts) => parts.iter().any(side_by_side),
    }
}

/// The parts of a machine that are written under a name of their own, where
/// the machine language cannot hold them in place. It names a state after
/// what the state calls, and the end of a sequence after nothing: so one
/// sequence holds one `all` in place, and one `all` holds one sequence in
/// place.
struct Parts<'a> {
    /// The steps of the description, whose names no part takes.
    steps: &'a Steps,
    /// The definitions of the parts, each before the part that names it.
    lines: String,
    /// How many names were tried.
    count: usize,
}

impl Parts<'_> {
    /// How steps are said in a machine file.
    fn said(&mut self, written: &Written) -> String {
        let (inside, sides) = match written {
            Written::Step(name) => return name.clone(),
            Written::Sequence(inside) => (inside, false),
            Written::Side(inside) => (inside, true),
        };
        // The parts that cannot all stand in place: the `all` of a sequence,
        // and the sequences of an `all`.
        let apart = |one: &&Written| !matches!(one, Written::Step(_));
        let several = inside.iter().filter(apart).count() > 1;
        let mut said = Vec::new();
        for one in inside {
            let text = self.said(one);
            said.push(match one {
                Written::Step(_) => text,
                // A machine of one step, which has its name in its states.
                Written::Side(_) if several => self.named(&format!(" = {text}\n")),
                Written::Side(_) => text,
                // A machine with one state, which ends as its sequence does:
                // its end then has its name too.
                Written::Sequence(_) if several => self.named(&format!(
                    " -> @ok(...) | @fail(...)\n  run: {text}\n    @ as END -> ^END\n\n"
                )),
                Written::Sequence(_) => format!("({text})"),
            });
        }
        if sides {
            format!("all({})", said.join(" & "))
        } else {
            said.join(", ")
        }
    }

    /// Writes a part, from what follows its name, under the next name that
    /// no step has, and gives the name.
    fn named(&mut self, part: &str) -> String {
        loop {
            self.count += 1;
            let name = format!("part-{}", self.count);
            if !self.steps.all().contains_key(&name) {
                self.lines += &format!("{name}{part}");
                return name;
            }
        }
    }
}

/// The work of a step, in a machine file: its command line as it is, when
/// one line can hold it, and an argument list for the shell otherwise.
/// Several commands are one command line, where the shell reads each one
/// whole, in turn, until one fails.
fn work(run: &[String]) -> String {
    let line = match run {
        [one] => one.clone(),
        several => {
            let whole = |command: &String| format!("eval '{}'", command.replace('\'', "'\\''"));
            several.iter().map(whole).collect::<Vec<_>>().join(" && ")
        }
    };
    if line.contains('\n') || line.ends_with('\\') {
        arguments(&["/bin/sh", "-c", &line])
    } else {
        format!("$ {}", line.replace("{{", "{{{{"))
    }
}

/// An argument list, in a machine file.
fn arguments(list: &[impl AsRef<str>]) -> String {
    let quoted = list.iter().map(|text| {
        let text = text.as_ref().replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{}\"", text.replace('\n', "\\n").replace("{{", "{{{{"))
    });
    format!("[{}]", quoted.collect::<Vec<_>>().join(", "))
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

    /// Whether four steps have the shape that cannot be written: two steps
    /// with no order between them, a step that both wait for, and a step
    /// that one of them alone waits for, with no order to the two others.
    fn crossed(waits: &[Vec<bool>]) -> bool {
        let count = waits.len();
        let apart = |one: usize, other: usize| !waits[one][other] && !waits[other][one];
        let all = move || 0..count;
        all().any(|first| {
            all().any(|second| {
                all().any(|both| {
                    all().any(|only| {
                        waits[first][both]
                            && waits[second][both]
                            && waits[first][only]
                            && apart(first, second)
                            && apart(only, second)
                            && apart(only, both)
                    })
                })
            })
        })
    }

    /// The steps that the bits of `chosen` name, among the first `count`.
    fn named(chosen: u32, count: usize) -> BTreeSet<&'static str> {
        let all = (0..count).filter(|step| chosen >> step & 1 == 1);
        all.map(|step| NAMES[step]).collect()
    }

    /// With four steps, for every way they can need each other: they are
    /// refused when they have the shape that cannot be written, and only
    /// then. Otherwise, whichever of them a change needs and whichever of
    /// those fail, the steps that start are exactly those that wait for no
    /// failing step, and the machine succeeds when none that started failed.
    #[test]
    fn a_machine_blocks_exactly_the_steps_that_wait_for_a_failure() {
        let count = 4;
        for (steps, waits) in every(count) {
            let Ok(steps) = Steps::new(steps.clone()) else {
                assert!(crossed(&waits), "refused with no reason: {steps:?}");
                continue;
            };
            assert!(!crossed(&waits), "taken, and cannot be written: {steps:?}");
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
    /// from, and the name that a part would take. Two chains side by side,
    /// then a step after both, are written with parts under other names.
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
            };
            (name.to_owned(), step)
        });
        let steps = Steps::new(steps.collect()).expect("is sound");
        let made = steps.machine(steps.all().keys().map(String::as_str));
        let made = made.expect("is written").expect("holds a step");
        assert!(
            made.text.contains("check = all(part-2 & part-3), end"),
            "{}",
            made.text
        );
        let ends = made.run(|_| ()).expect("runs");
        assert!(
            ends.values().all(|end| *end == crate::End::Passed),
            "{ends:?}"
        );
    }

    /// With five steps, for every way they can need each other: they are
    /// refused when they have the shape that cannot be written, and only
    /// then, and the machine of all five is written otherwise.
    #[test]
    fn only_one_shape_of_needs_is_refused() {
        for (steps, waits) in every(5) {
            match Steps::new(steps.clone()) {
                Err(_) => assert!(crossed(&waits), "refused with no reason: {steps:?}"),
                Ok(steps) => {
                    assert!(!crossed(&waits), "taken, and cannot be written: {steps:?}");
                    let made = steps.machine(NAMES);
                    assert!(matches!(made, Ok(Some(_))), "is not written: {made:?}");
                }
            }
        }
    }
}
