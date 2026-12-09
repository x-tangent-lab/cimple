//! Execution planning for a change: why steps are selected, step subsetting
//! (`only`), minimal DAG edges, and topological waves, serializable as JSON.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::order;
use crate::steps::{FinallyOn, Need, Steps};

/// How the candidate set of needed steps was selected for a [`Plan`].
///
/// Serializes as an internally tagged JSON object (`"kind": "everything"` or
/// `"kind": "changed"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Selection {
    /// Every step in the description was selected as a candidate.
    Everything {
        /// Human-readable reason why every step was selected (for example,
        /// ``"`everything` is set"`` or a changed configuration file).
        reason: String,
    },
    /// Candidate steps were selected by matching changed files against step
    /// `files` rules and pulling in transitive `needs`.
    Changed {
        /// Git commit or ref the repository was compared against.
        base: String,
        /// Changed file paths relative to the repository root (`/`-separated).
        files: Vec<String>,
    },
}

/// Planned status, selection reasons, and minimal wait edges for one step in a [`Plan`].
///
/// Empty lists (`files`, `guard_files`, `pulled_by`, `waits_for`), empty `meta`,
/// `guarded: false`, `dynamic: false`, and `wave: None` are omitted when
/// serialized to JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepPlan {
    /// Whether this step is scheduled to run.
    pub needed: bool,
    /// Changed files that directly matched this step's `files` rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Changed files that directly matched this step's `guard.files` rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guard_files: Vec<String>,
    /// Whether this step's runtime `guard` will execute before its command.
    #[serde(default, skip_serializing_if = "is_false")]
    pub guarded: bool,
    /// Whether this step fans out dynamically at runtime via `each`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dynamic: bool,
    /// Needed steps that directly pulled this step in via hard `needs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulled_by: Vec<String>,
    /// Minimal direct predecessors (transitive reduction of `needs` + `after`)
    /// among the scheduled steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waits_for: Vec<String>,
    /// 0-based execution wave among scheduled steps (`None` if not needed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<usize>,
    /// End-of-run trigger when this step is declared under `[finally.<name>]`
    /// (`None` for normal `[step.<name>]` steps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finally_on: Option<FinallyOn>,
    /// Opaque user-defined metadata attached to this step (resolved from
    /// `[defaults.meta]` and `[step.<name>.meta]`, with matrix parameters substituted).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Complete execution plan for a description and change, serializable as JSON.
///
/// Built by [`Steps::plan`] and printed by `cimple plan`.
///
/// # JSON format
///
/// ```json
/// {
///   "selection": {
///     "kind": "changed",
///     "base": "main",
///     "files": ["e2e/flow.txt"]
///   },
///   "order": ["api-build", "web-build", "end-to-end"],
///   "waves": [["api-build", "web-build"], ["end-to-end"]],
///   "steps": {
///     "api-build": { "needed": true, "pulled_by": ["end-to-end"], "wave": 0 },
///     "api-tests": { "needed": false },
///     "end-to-end": {
///       "needed": true,
///       "files": ["e2e/flow.txt"],
///       "waits_for": ["api-build", "web-build"],
///       "wave": 1
///     },
///     "web-build": { "needed": true, "pulled_by": ["end-to-end"], "wave": 0 }
///   }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// How the change was determined (`everything` or `changed`).
    pub selection: Selection,
    /// Sorted, deduplicated `only` step filter when one was applied (omitted
    /// from JSON when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    /// Topological execution order of scheduled steps (ordered by wave, then name).
    pub order: Vec<String>,
    /// Scheduled steps grouped into parallel execution waves (wave 0 runs first).
    pub waves: Vec<Vec<String>>,
    /// Planned details for every step in the description, keyed by name.
    pub steps: BTreeMap<String, StepPlan>,
}

impl Plan {
    /// Formats the plan as pretty-printed JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }
}

impl Steps {
    /// Plans which steps a change needs, optionally restricting execution to
    /// `only`.
    ///
    /// When `only` is non-empty, the scheduled set is the intersection of the
    /// change-selected steps and `only`. Excluded `needs` prerequisites are
    /// **not** re-pulled (allowing separate runners to execute one slice after
    /// upstream builds already ran), while minimal DAG ordering is preserved
    /// among the remaining steps.
    ///
    /// Pass `plan.order.iter().map(String::as_str)` to [`Steps::machine`] or
    /// [`Steps::machine_with`] to compile the scheduled steps.
    ///
    /// # Errors
    ///
    /// Returns an error listing every name in `only` that does not exist in
    /// `self`.
    pub fn plan<'a>(
        &self,
        selection: Selection,
        only: impl IntoIterator<Item = &'a str>,
    ) -> Result<Plan, Vec<String>> {
        let mut wrong = Vec::new();
        let mut has_only = false;
        let mut filter: BTreeSet<&str> = BTreeSet::new();
        for name in only {
            has_only = true;
            if let Some(group) = name.strip_prefix('@') {
                if let Some(members) = self.groups().get(group) {
                    for member in members {
                        filter.insert(member.as_str());
                    }
                } else {
                    wrong.push(format!(
                        "`only` names `@{group}`, and no step group has that name"
                    ));
                }
            } else if let Some((known, _)) = self.all().get_key_value(name) {
                filter.insert(known.as_str());
            } else if let Some(instances) = self.templates().get(name) {
                for instance in instances {
                    filter.insert(instance.as_str());
                }
            } else {
                wrong.push(format!("`only` names `{name}`, and no step has that name"));
            }
        }
        if !wrong.is_empty() {
            return Err(wrong);
        }

        let matched: BTreeMap<&str, Need<'_>> = match &selection {
            Selection::Everything { .. } => BTreeMap::new(),
            Selection::Changed { files, .. } => self.needed(files),
        };
        let selected: BTreeSet<&str> = match &selection {
            Selection::Everything { .. } => self
                .all()
                .keys()
                .map(String::as_str)
                .filter(|name| !has_only || filter.contains(name))
                .collect(),
            Selection::Changed { .. } => matched
                .keys()
                .copied()
                .filter(|name| !has_only || filter.contains(name))
                .collect(),
        };

        let selected_main: BTreeSet<&str> = selected
            .iter()
            .copied()
            .filter(|name| self.finally_on(name).is_none())
            .collect();
        let main_can_fail = selected_main
            .iter()
            .any(|name| !self.all()[*name].allows_failure());
        let selected_finally: BTreeSet<&str> = selected
            .iter()
            .copied()
            .filter(|name| match self.finally_on(name) {
                Some(FinallyOn::Always) => true,
                // `on = "failure"` steps only trigger if the main phase can fail.
                Some(FinallyOn::Failure) => main_can_fail,
                None => false,
            })
            .collect();

        let main_sched = order::dag(&selected_main, self.waits());
        let finally_sched = order::dag(&selected_finally, self.waits());
        let mut order = Vec::with_capacity(main_sched.len() + finally_sched.len());
        let mut waves: Vec<Vec<String>> = Vec::new();
        let mut by_step: BTreeMap<&str, (usize, Vec<String>)> = BTreeMap::new();
        for item in main_sched {
            order.push(item.step.to_owned());
            if waves.len() <= item.wave {
                waves.resize_with(item.wave + 1, Vec::new);
            }
            waves[item.wave].push(item.step.to_owned());
            by_step.insert(
                item.step,
                (
                    item.wave,
                    item.after.into_iter().map(str::to_owned).collect(),
                ),
            );
        }
        let finally_offset = waves.len();
        for item in finally_sched {
            let wave = finally_offset + item.wave;
            order.push(item.step.to_owned());
            if waves.len() <= wave {
                waves.resize_with(wave + 1, Vec::new);
            }
            waves[wave].push(item.step.to_owned());
            by_step.insert(
                item.step,
                (wave, item.after.into_iter().map(str::to_owned).collect()),
            );
        }

        let steps = self
            .all()
            .keys()
            .map(|name| {
                let key = name.as_str();
                let finally_on = self.finally_on(key);
                let step = &self.all()[key];
                let meta = step.meta.clone();
                let dynamic = step.each.is_some();
                let plan = if let Some((wave, waits_for)) = by_step.remove(key) {
                    let (files, guard_files, pulled_by, guarded) = match matched.get(key) {
                        Some(need) => (
                            need.files.iter().map(|&f| f.to_owned()).collect(),
                            need.guard_files.iter().map(|&f| f.to_owned()).collect(),
                            need.steps.iter().map(|&s| s.to_owned()).collect(),
                            need.guarded,
                        ),
                        None => (
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            self.has_unconditional_guard(key),
                        ),
                    };
                    StepPlan {
                        needed: true,
                        files,
                        guard_files,
                        guarded,
                        dynamic,
                        pulled_by,
                        waits_for,
                        wave: Some(wave),
                        finally_on,
                        meta,
                    }
                } else {
                    StepPlan {
                        needed: false,
                        files: Vec::new(),
                        guard_files: Vec::new(),
                        guarded: false,
                        dynamic,
                        pulled_by: Vec::new(),
                        waits_for: Vec::new(),
                        wave: None,
                        finally_on,
                        meta,
                    }
                };
                (name.clone(), plan)
            })
            .collect();

        let only = filter.into_iter().map(str::to_owned).collect();
        Ok(Plan {
            selection,
            only,
            order,
            waves,
            steps,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Plan, Selection};
    use crate::steps::{Step, Steps};

    fn step(files: &[&str], needs: &[&str], after: &[&str]) -> Step {
        let own = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
        Step {
            run: vec!["true".to_owned()],
            files: Some(own(files)),
            needs: own(needs),
            after: own(after),
            ..Step::default()
        }
    }

    #[test]
    fn plan_builds_waves_reasons_only_filter_and_round_trips_json() {
        let steps = Steps::new(BTreeMap::from([
            ("api-build".to_owned(), step(&["api/**"], &[], &[])),
            ("web-build".to_owned(), step(&["web/**"], &[], &[])),
            (
                "api-tests".to_owned(),
                step(&["api/**"], &["api-build"], &[]),
            ),
            (
                "end-to-end".to_owned(),
                step(
                    &["api/**", "web/**", "e2e/**"],
                    &["api-build", "web-build"],
                    &["api-tests"],
                ),
            ),
        ]))
        .expect("sound");

        // Changing `e2e/flow.txt` pulls in both builds in wave 0 and runs `end-to-end` in wave 1.
        let plan = steps
            .plan(
                Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["e2e/flow.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(plan.order, ["api-build", "web-build", "end-to-end"]);
        assert_eq!(
            plan.waves,
            vec![
                vec!["api-build".to_owned(), "web-build".to_owned()],
                vec!["end-to-end".to_owned()],
            ]
        );
        assert_eq!(plan.steps["api-build"].pulled_by, ["end-to-end"]);
        assert_eq!(plan.steps["end-to-end"].files, ["e2e/flow.txt"]);
        assert_eq!(
            plan.steps["end-to-end"].waits_for,
            ["api-build", "web-build"]
        );
        assert!(!plan.steps["api-tests"].needed);

        // JSON round-trip preserves exact plan.
        let json = serde_json::to_string(&plan).expect("serializes");
        let back: Plan = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, plan);

        // `only` restricts scheduled steps without re-pulling excluded prerequisites.
        let sliced = steps
            .plan(
                Selection::Everything {
                    reason: "`everything` is set".to_owned(),
                },
                ["api-build", "end-to-end"],
            )
            .expect("sliced");
        assert_eq!(sliced.only, ["api-build", "end-to-end"]);
        assert_eq!(sliced.order, ["api-build", "end-to-end"]);
        assert_eq!(sliced.steps["end-to-end"].waits_for, ["api-build"]);
        assert!(!sliced.steps["web-build"].needed);

        // Unknown names in `only` are collected and refused.
        let err = steps
            .plan(
                Selection::Everything {
                    reason: "`everything` is set".to_owned(),
                },
                ["nope", "also-missing"],
            )
            .unwrap_err();
        assert_eq!(err.len(), 2);
        assert!(err[0].contains("`only` names `nope`"));
        assert!(err[1].contains("`only` names `also-missing`"));

        // Steps without metadata omit `meta` in JSON; steps with metadata include it.
        assert!(!json.contains("\"meta\""));
        let mut tagged = Step {
            run: vec!["true".to_owned()],
            files: Some(vec!["a/**".to_owned()]),
            meta: BTreeMap::from([("pool".to_owned(), "gpu".to_owned())]),
            ..Step::default()
        };
        let untagged = Step {
            run: vec!["true".to_owned()],
            files: Some(vec!["b/**".to_owned()]),
            ..Step::default()
        };
        tagged.meta.insert("tier".to_owned(), "nightly".to_owned());
        let with_meta = Steps::new(BTreeMap::from([
            ("tagged".to_owned(), tagged),
            ("untagged".to_owned(), untagged),
        ]))
        .expect("sound");
        let meta_plan = with_meta
            .plan(
                Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["a/x.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(
            meta_plan.steps["tagged"].meta,
            BTreeMap::from([
                ("pool".to_owned(), "gpu".to_owned()),
                ("tier".to_owned(), "nightly".to_owned()),
            ])
        );
        assert!(meta_plan.steps["untagged"].meta.is_empty());
        let meta_json = meta_plan.to_json().expect("serializes");
        let meta_back: Plan = serde_json::from_str(&meta_json).expect("deserializes");
        assert_eq!(meta_back, meta_plan);
    }
}
