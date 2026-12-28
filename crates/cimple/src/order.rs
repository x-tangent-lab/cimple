//! The order between steps: cycle detection, transitive closure, and a
//! topological order with minimal direct dependencies (preserving both full
//! wait order and hard pulling reachability) for any subset of steps.

use std::collections::{BTreeMap, BTreeSet};

/// For each node, every node that it transitively reaches.
pub(crate) type Waits = BTreeMap<String, BTreeSet<String>>;

/// What each step waits for, from all dependency edges (`needs`, `follows`,
/// `pulls`, `after`). A step that waits for itself, directly or through
/// others, is an error that names the loop.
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
/// its minimal direct predecessors among the scheduled steps (split into
/// pulling `hard` edges and non-pulling `soft` edges, plus their sorted union
/// `after`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scheduled<'a> {
    pub(crate) step: &'a str,
    pub(crate) wave: usize,
    pub(crate) hard: Vec<&'a str>,
    pub(crate) soft: Vec<&'a str>,
    pub(crate) after: Vec<&'a str>,
}

/// Orders `steps` by wave (longest wait chain from a root, then name) so every
/// predecessor appears earlier, paired with its wave index and minimal direct
/// predecessors among `steps`:
/// - `hard` is the transitive reduction of `pulls` restricted to `steps` (so a
///   pulling edge is never dropped through a soft-only path),
/// - `soft` holds the remaining wait-reduced predecessors not already in
///   `pulls` restricted to `steps`,
/// - `after` is the sorted union of `hard` and `soft`.
pub(crate) fn dag<'a>(
    steps: &BTreeSet<&'a str>,
    waits: &Waits,
    pulls: &Waits,
) -> Vec<Scheduled<'a>> {
    let wait_anc: BTreeMap<&str, BTreeSet<&str>> = steps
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
    let pull_anc: BTreeMap<&str, BTreeSet<&str>> = steps
        .iter()
        .map(|&step| {
            let kept = pulls
                .get(step)
                .into_iter()
                .flatten()
                .filter_map(|other| steps.get(other.as_str()).copied())
                .collect();
            (step, kept)
        })
        .collect();

    let wait_direct: BTreeMap<&str, Vec<&str>> = wait_anc
        .iter()
        .map(|(&step, ancs)| {
            let reduced = ancs
                .iter()
                .copied()
                .filter(|&cand| !ancs.iter().any(|&mid| wait_anc[mid].contains(cand)))
                .collect();
            (step, reduced)
        })
        .collect();
    let mut hard_direct: BTreeMap<&str, Vec<&str>> = pull_anc
        .iter()
        .map(|(&step, ancs)| {
            let reduced = ancs
                .iter()
                .copied()
                .filter(|&cand| !ancs.iter().any(|&mid| pull_anc[mid].contains(cand)))
                .collect();
            (step, reduced)
        })
        .collect();
    let mut soft_direct: BTreeMap<&str, Vec<&str>> = wait_direct
        .iter()
        .map(|(&step, direct)| {
            let pulls_of_step = &pull_anc[step];
            let soft = direct
                .iter()
                .copied()
                .filter(|&cand| !pulls_of_step.contains(cand))
                .collect();
            (step, soft)
        })
        .collect();

    // Increasing wait-ancestor count is already a topological order of a DAG,
    // so each predecessor's wave depth is known before its dependents.
    let mut by_ancestors: Vec<&str> = steps.iter().copied().collect();
    by_ancestors.sort_by_key(|step| wait_anc[step].len());

    let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
    for step in by_ancestors {
        let wave = wait_direct[step]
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
        .map(|step| {
            let hard = hard_direct.remove(step).unwrap_or_default();
            let soft = soft_direct.remove(step).unwrap_or_default();
            let mut after = Vec::with_capacity(hard.len() + soft.len());
            after.extend(hard.iter().copied());
            after.extend(soft.iter().copied());
            after.sort_unstable();
            Scheduled {
                step,
                wave: depth[step],
                hard,
                soft,
                after,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::{closure, dag, waits};

    fn graph(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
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
        let self_loop = waits(&graph(&[("a", &["a"])])).unwrap_err();
        assert_eq!(self_loop, "`a` waits for `a`: a step waits for itself");

        let two = waits(&graph(&[("a", &["b"]), ("b", &["a"])])).unwrap_err();
        assert_eq!(
            two,
            "`a` waits for `b` waits for `a`: a step waits for itself"
        );

        // `a` leads into the cycle `b -> c -> d -> b` and must not appear in the message.
        let prefixed = waits(&graph(&[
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

    /// For every 4-step acyclic graph with mixed `{none, soft, hard}` edges
    /// (3^6 = 729 graphs) and every non-empty subset (15 subsets), `dag` is in
    /// strict topological order, preserves BOTH wait reachability and hard-pull
    /// reachability exactly, keeps `hard` and `soft` disjoint, and emits no
    /// redundant hard or soft edges.
    #[test]
    fn dag_preserves_mixed_hard_and_soft_reachability_without_redundancy() {
        let names = ["a", "b", "c", "d"];
        let pairs: Vec<(usize, usize)> = (0..4)
            .flat_map(|later| (0..later).map(move |earlier| (later, earlier)))
            .collect();
        let total = 3usize.pow(pairs.len() as u32);
        for mut code in 0..total {
            let mut wait_map: BTreeMap<String, Vec<String>> =
                names.iter().map(|&n| (n.to_owned(), Vec::new())).collect();
            let mut pull_map: BTreeMap<String, Vec<String>> =
                names.iter().map(|&n| (n.to_owned(), Vec::new())).collect();
            for &(later, earlier) in &pairs {
                let kind = code % 3;
                code /= 3;
                if kind >= 1 {
                    wait_map
                        .get_mut(names[later])
                        .unwrap()
                        .push(names[earlier].to_owned());
                }
                if kind == 2 {
                    pull_map
                        .get_mut(names[later])
                        .unwrap()
                        .push(names[earlier].to_owned());
                }
            }
            let wait_closure = waits(&wait_map).expect("acyclic");
            let pull_closure = closure(&pull_map, "pulls", "a step pulls itself").expect("acyclic");
            for sub in 1..1u32 << 4 {
                let subset: BTreeSet<&str> = (0..4)
                    .filter(|i| sub >> i & 1 == 1)
                    .map(|i| names[i])
                    .collect();
                let ordered = dag(&subset, &wait_closure, &pull_closure);
                assert_eq!(ordered.len(), subset.len());

                let pos: BTreeMap<&str, usize> = ordered
                    .iter()
                    .enumerate()
                    .map(|(idx, item)| (item.step, idx))
                    .collect();

                let mut wait_reach: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                let mut pull_reach: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
                for item in &ordered {
                    for dep in &item.after {
                        assert!(pos[dep] < pos[item.step]);
                    }
                    // `hard` and `soft` are disjoint and partition `after`.
                    for dep in &item.hard {
                        assert!(!item.soft.contains(dep));
                    }
                    assert_eq!(item.hard.len() + item.soft.len(), item.after.len());

                    // Exact wait reachability.
                    let mut all_w = BTreeSet::new();
                    for dep in &item.after {
                        all_w.insert(*dep);
                        all_w.extend(wait_reach[dep].iter().copied());
                    }
                    let exp_w: BTreeSet<&str> = wait_closure[item.step]
                        .iter()
                        .filter_map(|other| subset.get(other.as_str()).copied())
                        .collect();
                    assert_eq!(all_w, exp_w);

                    // Exact pull reachability via `hard` edges alone.
                    let mut all_p = BTreeSet::new();
                    for dep in &item.hard {
                        all_p.insert(*dep);
                        all_p.extend(pull_reach[dep].iter().copied());
                    }
                    let exp_p: BTreeSet<&str> = pull_closure[item.step]
                        .iter()
                        .filter_map(|other| subset.get(other.as_str()).copied())
                        .collect();
                    assert_eq!(all_p, exp_p);

                    // No redundant hard edge via another hard edge.
                    for dep in &item.hard {
                        assert!(
                            !item
                                .hard
                                .iter()
                                .any(|other| other != dep && pull_reach[other].contains(dep)),
                            "redundant hard edge {} -> {dep}",
                            item.step
                        );
                    }
                    // No redundant soft edge via any wait edge.
                    for dep in &item.soft {
                        assert!(
                            !item
                                .after
                                .iter()
                                .any(|other| other != dep && wait_reach[other].contains(dep)),
                            "redundant soft edge {} -> {dep}",
                            item.step
                        );
                    }

                    wait_reach.insert(item.step, all_w);
                    pull_reach.insert(item.step, all_p);
                }
            }
        }
    }
}
