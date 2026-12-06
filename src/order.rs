//! The order between steps: which ones each step waits for, and how a set
//! of steps is written with steps one after the other and side by side.

use std::collections::{BTreeMap, BTreeSet};

/// For each step, every step that it waits for: those it needs, and those
/// they wait for.
pub(crate) type Waits = BTreeMap<String, BTreeSet<String>>;

/// How steps are written, so that each waits for exactly the steps before
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Written {
    Step(String),
    /// Side by side: none waits for another.
    Side(Vec<Written>),
    /// One after the other: each waits for every step of those before it.
    Sequence(Vec<Written>),
}

/// What each step waits for, from what each one needs. A step that needs
/// itself, directly or through others, is an error that names the loop.
pub(crate) fn waits(needs: &BTreeMap<String, Vec<String>>) -> Result<Waits, String> {
    let mut waits = Waits::new();
    for step in needs.keys() {
        let mut path = Vec::new();
        visit(step, needs, &mut waits, &mut path)?;
    }
    Ok(waits)
}

/// Finds what a step waits for, once what each step it needs waits for is
/// found. `path` holds the steps that led to this one.
fn visit<'a>(
    step: &'a String,
    needs: &'a BTreeMap<String, Vec<String>>,
    waits: &mut Waits,
    path: &mut Vec<&'a String>,
) -> Result<(), String> {
    if waits.contains_key(step) {
        return Ok(());
    }
    if let Some(start) = path.iter().position(|&one| one == step) {
        let mut names: Vec<&str> = path[start..].iter().map(|one| one.as_str()).collect();
        names.push(step);
        return Err(format!(
            "`{}`: a step needs itself",
            names.join("` needs `")
        ));
    }
    path.push(step);
    let mut all = BTreeSet::new();
    for needed in needs.get(step).into_iter().flatten() {
        visit(needed, needs, waits, path)?;
        all.insert(needed.clone());
        all.extend(waits.get(needed).into_iter().flatten().cloned());
    }
    path.pop();
    waits.insert(step.clone(), all);
    Ok(())
}

/// Writes steps, at least one, so that each waits for exactly the steps
/// among them that `waits` gives it. One shape cannot be written, and is an
/// error that names four steps which have it.
pub(crate) fn written(steps: &BTreeSet<&str>, waits: &Waits) -> Result<Written, String> {
    if let (1, Some(step)) = (steps.len(), steps.first()) {
        return Ok(Written::Step((*step).to_owned()));
    }
    let ordered = |one: &str, other: &str| before(one, other, waits) || before(other, one, waits);
    // Groups with no order between them stand side by side.
    let sides = groups(steps, ordered);
    if sides.len() > 1 {
        let sides = sides.iter().map(|side| written(side, waits));
        return Ok(Written::Side(sides.collect::<Result<_, _>>()?));
    }
    // Groups with an order between any two of their steps come one after the
    // other: every step of a group then waits for every step of another, or
    // the reverse.
    let mut parts = groups(steps, |one, other| !ordered(one, other));
    if parts.len() == 1 {
        return Err(crossed(steps, waits));
    }
    parts.sort_by_key(|part| {
        let first = part.first().copied().unwrap_or_default();
        waits.get(first).map_or(0, |all| {
            all.iter()
                .filter(|one| steps.contains(one.as_str()))
                .count()
        })
    });
    let parts = parts.iter().map(|part| written(part, waits));
    Ok(Written::Sequence(parts.collect::<Result<_, _>>()?))
}

/// Whether `other` waits for `one`.
fn before(one: &str, other: &str, waits: &Waits) -> bool {
    waits.get(other).is_some_and(|all| all.contains(one))
}

/// Splits steps into groups, where two steps are in one group when a chain
/// of `linked` steps leads from one to the other. The groups, and the steps
/// of each, are in the order of their names.
fn groups<'a>(
    steps: &BTreeSet<&'a str>,
    linked: impl Fn(&str, &str) -> bool,
) -> Vec<BTreeSet<&'a str>> {
    let mut left = steps.clone();
    let mut groups = Vec::new();
    while let Some(first) = left.pop_first() {
        let mut group = BTreeSet::from([first]);
        let mut found = vec![first];
        while let Some(one) = found.pop() {
            let near: Vec<&str> = left
                .iter()
                .copied()
                .filter(|other| linked(one, other))
                .collect();
            for other in near {
                left.remove(other);
                group.insert(other);
                found.push(other);
            }
        }
        groups.push(group);
    }
    groups
}

/// Says why steps cannot be written, with four of them that show it: two
/// steps with no order between them, a step that both wait for, and a step
/// that only one of them waits for, with no order between it and the others.
fn crossed(steps: &BTreeSet<&str>, waits: &Waits) -> String {
    let apart = |one: &str, other: &str| !before(one, other, waits) && !before(other, one, waits);
    for &both in steps {
        for &only in steps {
            for &first in steps {
                for &second in steps {
                    let shape = before(both, first, waits)
                        && before(both, second, waits)
                        && before(only, first, waits)
                        && apart(first, second)
                        && apart(only, second)
                        && apart(only, both);
                    if shape {
                        return format!(
                            "`{first}` waits for `{only}` and `{both}`, and `{second}` waits for \
                             `{both}` and not for `{only}`: steps one after the other and side by \
                             side cannot say this"
                        );
                    }
                }
            }
        }
    }
    let names: Vec<&str> = steps.iter().copied().collect();
    format!(
        "`{}` cannot be written one after the other and side by side",
        names.join("`, `")
    )
}
