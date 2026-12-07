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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{dag, waits};

    fn needs(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, deps)| {
                (
                    (*name).to_owned(),
                    deps.iter().map(|&d| d.to_owned()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn detects_direct_and_indirect_cycles_without_prefix_noise() {
        let self_loop = waits(&needs(&[("a", &["a"])])).unwrap_err();
        assert_eq!(self_loop, "`a` needs `a`: a step needs itself");

        let two = waits(&needs(&[("a", &["b"]), ("b", &["a"])])).unwrap_err();
        assert_eq!(two, "`a` needs `b` needs `a`: a step needs itself");

        // `a` leads into the cycle `b -> c -> d -> b` and must not appear in the message.
        let prefixed = waits(&needs(&[
            ("a", &["b"]),
            ("b", &["c"]),
            ("c", &["d"]),
            ("d", &["b"]),
        ]))
        .unwrap_err();
        assert_eq!(
            prefixed,
            "`b` needs `c` needs `d` needs `b`: a step needs itself"
        );
    }

    /// For every 4-step acyclic graph and non-empty subset, `dag` is in strict
    /// topological order, is transitively reduced (no redundant edges), and
    /// has the exact same reachability as `waits` restricted to the subset.
    #[test]
    fn dag_is_topological_and_transitively_reduced_for_all_four_step_graphs() {
        let names = ["a", "b", "c", "d"];
        let pairs: Vec<(usize, usize)> = (0..4)
            .flat_map(|later| (0..later).map(move |earlier| (later, earlier)))
            .collect();
        for mask in 0..1u32 << pairs.len() {
            let mut map: BTreeMap<String, Vec<String>> =
                names.iter().map(|&n| (n.to_owned(), Vec::new())).collect();
            for (bit, &(later, earlier)) in pairs.iter().enumerate() {
                if mask >> bit & 1 == 1 {
                    map.get_mut(names[later])
                        .unwrap()
                        .push(names[earlier].to_owned());
                }
            }
            let closure = waits(&map).expect("acyclic");
            for sub in 1..1u32 << 4 {
                let subset: BTreeSet<&str> = (0..4)
                    .filter(|i| sub >> i & 1 == 1)
                    .map(|i| names[i])
                    .collect();
                let ordered = dag(&subset, &closure);
                assert_eq!(ordered.len(), subset.len());

                let pos: BTreeMap<&str, usize> = ordered
                    .iter()
                    .enumerate()
                    .map(|(idx, (step, _))| (*step, idx))
                    .collect();
                let edges: BTreeMap<&str, BTreeSet<&str>> = ordered
                    .iter()
                    .map(|(step, deps)| (*step, deps.iter().copied().collect()))
                    .collect();

                // Topological order: every direct predecessor appears strictly earlier.
                for (step, deps) in &ordered {
                    for dep in deps {
                        assert!(pos[dep] < pos[step], "{dep} must precede {step}");
                    }
                }

                // Compute reachability of `dag` and verify exact equality with restricted `waits`.
                let mut reach: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                for (step, deps) in &ordered {
                    let mut all = BTreeSet::new();
                    for dep in deps {
                        all.insert(*dep);
                        all.extend(reach[dep].iter().copied());
                    }
                    let expected: BTreeSet<&str> = closure[*step]
                        .iter()
                        .filter_map(|other| subset.get(other.as_str()).copied())
                        .collect();
                    assert_eq!(all, expected);
                    // Minimal (transitively reduced): no direct edge is reachable via another edge.
                    for dep in deps {
                        assert!(
                            !deps
                                .iter()
                                .any(|other| other != dep && reach[other].contains(dep)),
                            "redundant edge {step} < {dep} in {ordered:?}"
                        );
                    }
                    reach.insert(*step, all);
                }
                assert_eq!(edges.len(), subset.len());
            }
        }
    }
}
