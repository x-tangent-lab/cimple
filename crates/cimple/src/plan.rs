//! Execution planning for a change: why steps are selected, undecided
//! conditional guards, step subsetting (`only`), minimal DAG edges, and
//! topological waves, serializable as JSON.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::order;
use crate::schema::{SCHEMA_VERSION, default_schema_version};
use crate::steps::{FinallyOn, Need, Steps};

/// How the candidate set of needed steps was selected for a [`Plan`].
///
/// Serializes as an internally tagged JSON object (`"kind": "everything"` or
/// `"kind": "changed"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Selection {
    /// Every step in the description was selected as a candidate.
    Everything {
        /// Human-readable reason why every step was selected (for example,
        /// ``"`everything` is set"`` or a changed configuration file).
        reason: String,
    },
    /// Candidate steps were selected from changed files via the two-pass
    /// boolean equations (`files`, conditional `guard.files`, `needs`,
    /// `follows`, and `pulls`).
    Changed {
        /// Git commit or ref the repository was compared against.
        base: String,
        /// Changed file paths relative to the repository root (`/`-separated).
        files: Vec<String>,
    },
}

/// Planned status, selection reasons, and minimal wait edges for one step in a [`Plan`].
///
/// Empty lists (`files`, `guard_files`, `invalidated_by`, `pulled_by`,
/// `waits_for`), empty `meta`, `guarded: false`, `guard_pending: false`,
/// `conditional: false`, `dynamic: false`, and `wave: None` are omitted when
/// serialized to JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct StepPlan {
    /// Whether this step is scheduled to run (assuming any pending conditional
    /// guards return `run` when planned offline).
    pub needed: bool,
    /// Changed files that directly matched this step's `files` rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Changed files that directly matched this step's `guard.files` rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guard_files: Vec<String>,
    /// Whether this step's unconditional runtime `guard` (no `guard.files`)
    /// will execute inline before its command.
    #[serde(default, skip_serializing_if = "is_false")]
    pub guarded: bool,
    /// Whether this step's conditional `guard` (`guard.files`) is undecided
    /// and will run in the guard phase before main steps.
    #[serde(default, skip_serializing_if = "is_false")]
    pub guard_pending: bool,
    /// Whether this step is required only if pending conditional guard(s)
    /// return `run` (not yet statically required under `R_0`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub conditional: bool,
    /// Whether this step fans out dynamically at runtime via `foreach`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dynamic: bool,
    /// Affected upstream steps that directly invalidated this step through
    /// `needs` or `follows`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invalidated_by: Vec<String>,
    /// Required downstream steps that directly pulled this step in through
    /// `needs` or `pulls`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulled_by: Vec<String>,
    /// Minimal direct predecessors (preserving both wait order and pull
    /// reachability) among the scheduled steps.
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Plan {
    /// Wire-format schema version ([`SCHEMA_VERSION`]).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// How the change was determined (`everything` or `changed`).
    pub selection: Selection,
    /// Sorted, deduplicated `only` step filter when one was applied (omitted
    /// from JSON when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
    /// Sorted names of steps whose conditional `guard.files` matched and
    /// cannot be bypassed statically (omitted from JSON when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_guards: Vec<String>,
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
    /// change-selected steps and `only`. Excluded prerequisites are **not**
    /// re-pulled (allowing separate runners to execute one slice after
    /// upstream builds already ran), while minimal DAG ordering is preserved
    /// among the remaining steps.
    ///
    /// Pass the resulting [`Plan`] to [`Steps::run_plan`] to execute both any
    /// undecided conditional guards and the resolved main/`finally` DAG, or to
    /// [`Steps::machine_for_plan`] / [`Steps::machine_for_phase`] to inspect
    /// the compiled `machine` text.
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
        let filter = self.resolve_only(only)?;
        Ok(self.plan_with_guards(selection, filter.as_ref(), None, &BTreeSet::new(), false))
    }

    /// Builds a [`Plan`] either offline (`guard_results = None`, reporting
    /// undecided conditional guards in `pending_guards`) or post-guard
    /// (`guard_results = Some(resolved)`, excluding any steps that already
    /// failed or were blocked during the guard phase).
    pub(crate) fn plan_with_guards(
        &self,
        selection: Selection,
        filter: Option<&BTreeSet<&str>>,
        guard_results: Option<&BTreeMap<String, bool>>,
        exclude: &BTreeSet<String>,
        prior_main_failed: bool,
    ) -> Plan {
        let (matched, pending_guards): (BTreeMap<String, NeedOwned>, Vec<String>) = match &selection
        {
            Selection::Everything { .. } => (BTreeMap::new(), Vec::new()),
            Selection::Changed { files, .. } => {
                let eval = self.evaluate_selection(files, filter, guard_results, prior_main_failed);
                let owned = eval
                    .needed
                    .into_iter()
                    .map(|(k, need)| (k.to_owned(), NeedOwned::from_need(need)))
                    .collect();
                let pending = eval.pending_guards.into_iter().map(str::to_owned).collect();
                (owned, pending)
            }
        };

        let selected: BTreeSet<&str> = match &selection {
            Selection::Everything { .. } => self
                .all()
                .keys()
                .map(String::as_str)
                .filter(|name| !exclude.contains(*name) && filter.is_none_or(|f| f.contains(name)))
                .collect(),
            Selection::Changed { .. } => matched
                .keys()
                .map(String::as_str)
                .filter(|name| !exclude.contains(*name) && filter.is_none_or(|f| f.contains(name)))
                .collect(),
        };

        let selected_main: BTreeSet<&str> = selected
            .iter()
            .copied()
            .filter(|name| self.finally_on(name).is_none())
            .collect();
        let main_can_fail = prior_main_failed
            || selected_main
                .iter()
                .any(|name| !self.all()[*name].allows_failure());
        let selected_finally: BTreeSet<&str> = selected
            .iter()
            .copied()
            .filter(|name| match self.finally_on(name) {
                Some(FinallyOn::Always) => true,
                // `on = "failure"` steps only trigger if the main phase can fail (or already failed).
                Some(FinallyOn::Failure) => main_can_fail,
                None => false,
            })
            .collect();

        let main_sched = order::dag(&selected_main, self.waits(), self.pulls_closure());
        let finally_sched = order::dag(&selected_finally, self.waits(), self.pulls_closure());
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
                let dynamic = step.foreach.is_some();
                let plan = if let Some((wave, waits_for)) = by_step.remove(key) {
                    let info = matched.get(key);
                    let (
                        files,
                        guard_files,
                        invalidated_by,
                        pulled_by,
                        guarded,
                        guard_pending,
                        conditional,
                    ) = match info {
                        Some(need) => (
                            need.files.clone(),
                            need.guard_files.clone(),
                            need.invalidated_by.clone(),
                            need.steps.clone(),
                            need.guarded,
                            need.guard_pending,
                            need.conditional,
                        ),
                        None => (
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            self.has_unconditional_guard(key),
                            false,
                            false,
                        ),
                    };
                    StepPlan {
                        needed: true,
                        files,
                        guard_files,
                        guarded,
                        guard_pending,
                        conditional,
                        dynamic,
                        invalidated_by,
                        pulled_by,
                        waits_for,
                        wave: Some(wave),
                        finally_on,
                        meta,
                    }
                } else {
                    let guard_pending = pending_guards.iter().any(|g| g == key);
                    let guard_files = matched
                        .get(key)
                        .map(|n| n.guard_files.clone())
                        .unwrap_or_default();
                    StepPlan {
                        needed: false,
                        files: Vec::new(),
                        guard_files,
                        guarded: false,
                        guard_pending,
                        conditional: false,
                        dynamic,
                        invalidated_by: Vec::new(),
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

        let only = filter
            .map(|f| f.iter().map(|&s| s.to_owned()).collect())
            .unwrap_or_default();
        Plan {
            schema_version: SCHEMA_VERSION,
            selection,
            only,
            pending_guards,
            order,
            waves,
            steps,
        }
    }
}

struct NeedOwned {
    files: Vec<String>,
    guard_files: Vec<String>,
    invalidated_by: Vec<String>,
    steps: Vec<String>,
    guarded: bool,
    guard_pending: bool,
    conditional: bool,
}

impl NeedOwned {
    fn from_need(need: Need<'_>) -> Self {
        Self {
            files: need.files.into_iter().map(str::to_owned).collect(),
            guard_files: need.guard_files.into_iter().map(str::to_owned).collect(),
            invalidated_by: need.invalidated_by.into_iter().map(str::to_owned).collect(),
            steps: need.steps.into_iter().map(str::to_owned).collect(),
            guarded: need.guarded,
            guard_pending: need.guard_pending,
            conditional: need.conditional,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Plan, Selection};
    use crate::steps::{Step, Steps};

    fn step(
        files: Option<&[&str]>,
        needs: &[&str],
        follows: &[&str],
        pulls: &[&str],
        after: &[&str],
    ) -> Step {
        let own = |list: &[&str]| list.iter().map(|&one| one.to_owned()).collect();
        Step {
            run: vec!["true".to_owned()],
            files: files.map(own),
            needs: own(needs),
            follows: own(follows),
            pulls: own(pulls),
            after: own(after),
            ..Step::default()
        }
    }

    #[test]
    fn plan_builds_waves_four_edge_reasons_only_filter_and_round_trips_json() {
        let steps = Steps::new(BTreeMap::from([
            (
                "shared-tests".to_owned(),
                step(Some(&["shared/**"]), &[], &[], &[], &[]),
            ),
            (
                "api-build".to_owned(),
                step(Some(&["api/**"]), &[], &["shared-tests"], &[], &[]),
            ),
            (
                "web-build".to_owned(),
                step(Some(&["web/**"]), &[], &["shared-tests"], &[], &[]),
            ),
            (
                "api-tests".to_owned(),
                step(None, &["api-build"], &[], &[], &[]),
            ),
            (
                "web-tests".to_owned(),
                step(None, &["web-build"], &[], &[], &[]),
            ),
            (
                "slow-bench".to_owned(),
                step(Some(&["bench/**"]), &[], &[], &["api-build"], &[]),
            ),
            (
                "end-to-end".to_owned(),
                step(
                    Some(&["e2e/**"]),
                    &["api-build", "web-build"],
                    &[],
                    &[],
                    &["api-tests", "web-tests"],
                ),
            ),
        ]))
        .expect("sound");

        // Trace A Change 1: `api/code.txt` runs api-build -> api-tests, pulls web-build
        // (NOT web-tests, NOT shared-tests, NOT slow-bench!), then end-to-end.
        let api_plan = steps
            .plan(
                Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["api/code.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(
            api_plan.order,
            ["api-build", "web-build", "api-tests", "end-to-end"]
        );
        assert_eq!(
            api_plan.waves,
            vec![
                vec!["api-build".to_owned(), "web-build".to_owned()],
                vec!["api-tests".to_owned()],
                vec!["end-to-end".to_owned()],
            ]
        );
        assert!(!api_plan.steps["shared-tests"].needed);
        assert!(!api_plan.steps["web-tests"].needed);
        assert!(!api_plan.steps["slow-bench"].needed);
        assert_eq!(api_plan.steps["web-build"].pulled_by, ["end-to-end"]);
        assert_eq!(api_plan.steps["api-tests"].invalidated_by, ["api-build"]);
        assert_eq!(api_plan.steps["end-to-end"].invalidated_by, ["api-build"]);
        assert_eq!(
            api_plan.steps["end-to-end"].waits_for,
            ["api-build", "api-tests", "web-build"]
        );

        // Trace A Change 3: `bench/run.txt` pulls api-build only (no Pass 1 re-trigger).
        let bench_plan = steps
            .plan(
                Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["bench/run.txt".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(bench_plan.order, ["api-build", "slow-bench"]);
        assert_eq!(bench_plan.steps["api-build"].pulled_by, ["slow-bench"]);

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
    }
}
