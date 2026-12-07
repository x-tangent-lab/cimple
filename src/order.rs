//! The order between steps: cycle detection, transitive closure, and a
//! topological order with minimal direct dependencies for any subset of
//! steps.

use std::collections::{BTreeMap, BTreeSet};

/// For each node, every node that it transitively reaches.
pub(crate) type Waits = BTreeMap<String, BTreeSet<String>>;

/// What each step waits for, from what each one needs or comes after. A step
/// that waits for itself, directly or through others, is an error that names
/// the loop.
pub(crate) fn waits(edges: &BTreeMap<String, Vec<String>>) -> Result<Waits, String> {
    closure(edges, "waits for", "a step waits for itself")
}

/// Computes the transitive closure of a directed graph, refusing any cycle
/// with a message naming only the nodes in the loop.
pub(crate) fn closure(
    edges: &BTreeMap<String, Vec<String>>,
    verb: &str,
    reason: &str,
) -> Result<Waits, String> {
    let mut reached = Waits::new();
    for node in edges.keys() {
        let mut path = Vec::new();
        visit(node, edges, verb, reason, &mut reached, &mut path)?;
    }
    Ok(reached)
}

/// Finds what a node reaches, once what each neighbor reaches is found.
/// `path` holds the nodes that led to this one.
fn visit<'a>(
    node: &'a String,
    edges: &'a BTreeMap<String, Vec<String>>,
    verb: &str,
    reason: &str,
    reached: &mut Waits,
    path: &mut Vec<&'a String>,
) -> Result<(), String> {
    if reached.contains_key(node) {
        return Ok(());
    }
    if let Some(start) = path.iter().position(|&one| one == node) {
        let mut names: Vec<&str> = path[start..].iter().map(|one| one.as_str()).collect();
        names.push(node);
        return Err(format!(
            "`{}`: {reason}",
            names.join(&format!("` {verb} `"))
        ));
    }
    path.push(node);
    let mut all = BTreeSet::new();
    for next in edges.get(node).into_iter().flatten() {
        visit(next, edges, verb, reason, reached, path)?;
        all.insert(next.clone());
        all.extend(reached.get(next).into_iter().flatten().cloned());
    }
    path.pop();
    reached.insert(node.clone(), all);
    Ok(())
}

/// One scheduled step in a DAG: its name, its 0-based execution wave, and
/// its minimal direct predecessors among the scheduled steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scheduled<'a> {
    pub(crate) step: &'a str,
    pub(crate) wave: usize,
    pub(crate) after: Vec<&'a str>,
}

/// Orders `steps` by wave (longest dependency chain from a root, then name)
/// so every predecessor appears earlier, paired with its wave index and its
/// minimal direct predecessors among `steps` (the transitive reduction of
/// `waits` restricted to `steps`).
pub(crate) fn dag<'a>(steps: &BTreeSet<&'a str>, waits: &Waits) -> Vec<Scheduled<'a>> {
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
        .map(|step| Scheduled {
            step,
            wave: depth[step],
            after: direct.remove(step).unwrap_or_default(),
        })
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
        assert_eq!(self_loop, "`a` waits for `a`: a step waits for itself");

        let two = waits(&needs(&[("a", &["b"]), ("b", &["a"])])).unwrap_err();
        assert_eq!(
            two,
            "`a` waits for `b` waits for `a`: a step waits for itself"
        );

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
            "`b` waits for `c` waits for `d` waits for `b`: a step waits for itself"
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
                    .map(|(idx, item)| (item.step, idx))
                    .collect();
                let edges: BTreeMap<&str, BTreeSet<&str>> = ordered
                    .iter()
                    .map(|item| (item.step, item.after.iter().copied().collect()))
                    .collect();

                // Topological order: every direct predecessor appears strictly earlier.
                for item in &ordered {
                    for dep in &item.after {
                        assert!(
                            pos[dep] < pos[item.step],
                            "{dep} must precede {}",
                            item.step
                        );
                    }
                }

                // Compute reachability of `dag` and verify exact equality with restricted `waits`.
                let mut reach: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                for item in &ordered {
                    let mut all = BTreeSet::new();
                    for dep in &item.after {
                        all.insert(*dep);
                        all.extend(reach[dep].iter().copied());
                    }
                    let expected: BTreeSet<&str> = closure[item.step]
                        .iter()
                        .filter_map(|other| subset.get(other.as_str()).copied())
                        .collect();
                    assert_eq!(all, expected);
                    // Minimal (transitively reduced): no direct edge is reachable via another edge.
                    for dep in &item.after {
                        assert!(
                            !item
                                .after
                                .iter()
                                .any(|other| other != dep && reach[other].contains(dep)),
                            "redundant edge {} < {dep} in {ordered:?}",
                            item.step
                        );
                    }
                    reach.insert(item.step, all);
                }
                assert_eq!(edges.len(), subset.len());
            }
        }
    }
}
