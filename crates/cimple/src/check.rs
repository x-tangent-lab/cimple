//! Static validation of a [`Description`] and its compiled `machine` graphs,
//! returning a structured JSON-serializable [`CheckReport`].

use serde::{Deserialize, Serialize};

use crate::plan::{Plan, Selection};
use crate::schema::{SCHEMA_VERSION, default_schema_version};
use crate::steps::{Description, Steps};

/// Result of statically validating a [`Description`] and verifying that its
/// compiled `machine` graphs pass `machine`'s checks for both normal and
/// `fail_fast` execution modes.
///
/// Returned by [`check_description`] and printed by `cimple check --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CheckReport {
    /// Wire-format schema version ([`SCHEMA_VERSION`]).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// `true` when the description is valid and compiles cleanly for both
    /// normal and `fail_fast` modes.
    pub valid: bool,
    /// Sorted concrete step names present in the description when valid
    /// (omitted from JSON when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Validation or machine-compilation diagnostics (omitted from JSON when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

impl CheckReport {
    /// Constructs a failing [`CheckReport`] from a list of diagnostics (useful
    /// when configuration parsing fails before a [`Description`] can be built).
    pub fn invalid(diagnostics: Vec<String>) -> CheckReport {
        CheckReport {
            schema_version: SCHEMA_VERSION,
            valid: false,
            steps: Vec::new(),
            diagnostics,
        }
    }

    /// Formats the check report as pretty-printed JSON.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|err| err.to_string())
    }
}

/// Validates `description` and compiles its full `machine` graphs (main,
/// `finally`, and any conditional `guard.files` phase) for both
/// `fail_fast = false` and `fail_fast = true` without inspecting git or
/// executing any command.
pub fn check_description(description: Description) -> CheckReport {
    let steps = match Steps::from_description(description) {
        Ok(steps) => steps,
        Err(diagnostics) => return CheckReport::invalid(diagnostics),
    };
    let all: Vec<&str> = steps.all().keys().map(String::as_str).collect();
    let cond_guards: Vec<String> = steps
        .all()
        .iter()
        .filter(|(_, step)| step.guard.as_ref().is_some_and(|g| !g.files.is_empty()))
        .map(|(name, _)| name.clone())
        .collect();
    let empty_plan: Plan = steps
        .plan(
            Selection::Everything {
                reason: "check".to_owned(),
            },
            std::iter::empty(),
        )
        .expect("empty `only` is always valid");
    let mut diagnostics = Vec::new();
    for fail_fast in [false, true] {
        if let Err(mut wrong) = steps.machine_with(all.iter().copied(), fail_fast) {
            diagnostics.append(&mut wrong);
        }
        if !cond_guards.is_empty()
            && let Err(mut wrong) =
                steps.compile_guard_machine(&cond_guards, &empty_plan, fail_fast)
        {
            diagnostics.append(&mut wrong);
        }
    }
    if diagnostics.is_empty() {
        CheckReport {
            schema_version: SCHEMA_VERSION,
            valid: true,
            steps: all.into_iter().map(str::to_owned).collect(),
            diagnostics: Vec::new(),
        }
    } else {
        CheckReport::invalid(diagnostics)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{CheckReport, check_description};
    use crate::schema::SCHEMA_VERSION;
    use crate::steps::{Description, Matrix, MatrixAxis, Step, Template};

    #[test]
    fn check_description_validates_templates_matrices_and_machines() {
        let ok = check_description(Description {
            templates: BTreeMap::from([(
                "pkg".to_owned(),
                Template {
                    params: vec!["name".to_owned()],
                    run: vec!["echo {{name}}".to_owned()],
                    files: Some(vec!["pkg/{{name}}/**".to_owned()]),
                    ..Template::default()
                },
            )]),
            steps: BTreeMap::from([(
                "test".to_owned(),
                Step {
                    use_templates: vec!["pkg".to_owned()],
                    with: BTreeMap::from([("name".to_owned(), "{{name}}".to_owned())]),
                    matrix: Matrix {
                        axes: BTreeMap::from([(
                            "name".to_owned(),
                            MatrixAxis::Values(vec!["a".to_owned(), "b".to_owned()]),
                        )]),
                        ..Matrix::default()
                    },
                    ..Step::default()
                },
            )]),
            ..Description::default()
        });
        assert!(ok.valid, "{ok:?}");
        assert_eq!(ok.schema_version, SCHEMA_VERSION);
        assert_eq!(ok.steps, ["test-a", "test-b"]);
        assert!(ok.diagnostics.is_empty());

        let json = ok.to_json().expect("serializes");
        let back: CheckReport = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, ok);

        let bad = check_description(Description {
            steps: BTreeMap::from([(
                "broken".to_owned(),
                Step {
                    use_templates: vec!["missing".to_owned()],
                    ..Step::default()
                },
            )]),
            ..Description::default()
        });
        assert!(!bad.valid);
        assert!(bad.steps.is_empty());
        assert!(
            bad.diagnostics
                .iter()
                .any(|m| m.contains("uses template `missing`")),
            "{bad:?}"
        );
    }
}
