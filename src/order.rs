//! The order between steps: which ones each step waits for, and a
//! topological order with minimal direct dependencies for any subset of
//! steps.

use std::collections::{BTreeMap, BTreeSet};

/// For each step, every step that it waits for: those it needs, and those
/// they wait for.
pub(crate) type Waits = BTreeMap<String, BTreeSet<String>>;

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

/// Orders `steps` by wave (longest dependency chain from a root, then name)
/// so every predecessor appears earlier, paired with its minimal direct
/// predecessors among `steps` (the transitive reduction of `waits`
/// restricted to `steps`).
pub(crate) fn dag<'a>(steps: &BTreeSet<&'a str>, waits: &Waits) -> Vec<(&'a str, Vec<&'a str>)> {
    let ancestors: BTreeMap<&str, BTreeSet<&str>> = steps
        .iter()
        .map(|&step| {
            let kept = waits
                .get(step)
                .into_iter()
                .flatten()
                .filter_map(|other| steps.get(other.as_str()).copied())
                .collect();
            (step, kept)
        })
        .collect();

    let mut direct: BTreeMap<&str, Vec<&str>> = ancestors
        .iter()
        .map(|(&step, ancs)| {
            let reduced = ancs
                .iter()
                .copied()
                .filter(|&cand| !ancs.iter().any(|&mid| ancestors[mid].contains(cand)))
                .collect();
            (step, reduced)
        })
        .collect();

    // Increasing ancestor count is already a topological order of a DAG, so
    // each predecessor's wave depth is known before its dependents.
    let mut by_ancestors: Vec<&str> = steps.iter().copied().collect();
    by_ancestors.sort_by_key(|step| ancestors[step].len());

    let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
    for step in by_ancestors {
        let wave = direct[step]
            .iter()
            .map(|pred| depth[pred] + 1)
            .max()
            .unwrap_or(0);
        depth.insert(step, wave);
    }

    let mut ordered: Vec<&str> = steps.iter().copied().collect();
    ordered.sort_by_key(|&step| (depth[step], step));
    ordered
        .into_iter()
        .map(|step| (step, direct.remove(step).unwrap_or_default()))
        .collect()
}
