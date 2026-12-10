//! Canonical JSON Schema (Draft 2020-12) definitions for `cimple` configuration
//! files and JSON output formats (`plan`, `report`, and `show`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Wire-format schema version stamped onto JSON outputs ([`Plan`](crate::Plan),
/// [`Report`](crate::Report), [`CheckReport`](crate::CheckReport), and
/// [`Resolved`](crate::Resolved)).
pub const SCHEMA_VERSION: u32 = 1;

/// Default serde value for `schema_version` fields.
pub(crate) fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// Which JSON Schema [`schema`] generates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum SchemaTarget {
    /// Configuration file schema (`cimple.toml` / JSON config).
    #[default]
    Config,
    /// Execution plan output schema (`cimple plan`).
    Plan,
    /// Run report output schema (`cimple run --results <file>`).
    Report,
    /// Resolved concrete step view schema (`cimple show`).
    Show,
}

/// Returns the canonical JSON Schema (Draft 2020-12) for `target`.
pub fn schema(target: SchemaTarget) -> Value {
    match target {
        SchemaTarget::Config => config_schema(),
        SchemaTarget::Plan => plan_schema(),
        SchemaTarget::Report => report_schema(),
        SchemaTarget::Show => show_schema(),
    }
}

/// Shared `$defs` fragment for `guard` and `each` used in both `config` and `show`.
fn guard_def(string_or_list_run: bool) -> Value {
    let run_schema = if string_or_list_run {
        json!({ "$ref": "#/$defs/stringOrList" })
    } else {
        json!({ "type": "array", "items": { "type": "string" } })
    };
    json!({
        "type": "object",
        "description": "Runtime guard evaluated before the step command runs.",
        "additionalProperties": false,
        "properties": {
            "run": run_schema,
            "exec": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Program and arguments run with no shell. Mutually exclusive with `run`."
            },
            "files": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Optional guarded file triggers; changes matching only these patterns invoke the guard."
            },
            "timeout": {
                "$ref": "#/$defs/duration",
                "description": "Optional time limit for the guard command."
            },
            "skip_on": {
                "type": "array",
                "items": {
                    "type": "string",
                    "pattern": "^(exit:([1-9][0-9]*|1\\+)|output:.*)$"
                },
                "description": "Rules matching when the guard skips the step (`exit:<n>`, `exit:1+`, or `output:<text>`)."
            }
        }
    })
}

/// Shared `$defs` fragment for `foreach` used in both `config` and `show`.
fn foreach_def(string_or_list_run: bool) -> Value {
    let run_schema = if string_or_list_run {
        json!({ "$ref": "#/$defs/stringOrList" })
    } else {
        json!({ "type": "array", "items": { "type": "string" } })
    };
    json!({
        "type": "object",
        "description": "Dynamic parallel fan-out configuration discovering items at runtime.",
        "additionalProperties": false,
        "required": ["format"],
        "properties": {
            "run": run_schema,
            "exec": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Program and arguments printing the JSON item list. Mutually exclusive with `run`."
            },
            "format": {
                "$ref": "#/$defs/foreachFormat",
                "description": "Expected JSON array format (`json-list` or `json-records`)."
            },
            "item": {
                "$ref": "#/$defs/identifier",
                "description": "Placeholder parameter name for `json-list` items (defaults to `item`)."
            },
            "fields": {
                "type": "object",
                "description": "Explicit typed field map for `json-records` (`field = \"text\" | \"number\"`).",
                "propertyNames": { "$ref": "#/$defs/recordField" },
                "additionalProperties": { "$ref": "#/$defs/fieldType" }
            },
            "timeout": {
                "$ref": "#/$defs/duration",
                "description": "Optional time limit for the discovery command."
            }
        }
    })
}

fn matrix_def() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "axes": {
                "type": "object",
                "description": "Independent Cartesian parameter axes.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": { "$ref": "#/$defs/matrixAxis" }
            },
            "rows": {
                "type": "object",
                "description": "Named coupled parameter rows (`row-label -> { param = value }`).",
                "propertyNames": { "$ref": "#/$defs/suffix" },
                "additionalProperties": {
                    "type": "object",
                    "minProperties": 1,
                    "propertyNames": { "$ref": "#/$defs/identifier" },
                    "additionalProperties": { "type": "string" }
                }
            },
            "exclude": {
                "type": "object",
                "description": "Named exclusion rules (`rule-name -> { axis = label }`, using `rows` for coupled rows).",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": {
                    "type": "object",
                    "minProperties": 1,
                    "additionalProperties": { "type": "string" }
                }
            }
        }
    })
}

fn step_like_properties(include_params: bool, include_matrix: bool, include_on: bool) -> Value {
    let mut map = serde_json::Map::new();
    if include_on {
        map.insert("on".to_owned(), json!({ "$ref": "#/$defs/finallyOn" }));
    }
    map.insert("use".to_owned(), json!({ "$ref": "#/$defs/stringOrList" }));
    if include_params {
        map.insert(
            "params".to_owned(),
            json!({
                "type": "array",
                "items": { "$ref": "#/$defs/identifier" },
                "description": "Required parameter names callers must bind via `with` or `matrix`."
            }),
        );
    }
    map.insert(
        "with".to_owned(),
        json!({
            "type": "object",
            "propertyNames": { "$ref": "#/$defs/identifier" },
            "additionalProperties": { "type": "string" }
        }),
    );
    map.insert("run".to_owned(), json!({ "$ref": "#/$defs/stringOrList" }));
    map.insert(
        "exec".to_owned(),
        json!({ "type": "array", "items": { "type": "string" } }),
    );
    map.insert(
        "files".to_owned(),
        json!({ "type": "array", "items": { "type": "string" } }),
    );
    map.insert(
        "needs".to_owned(),
        json!({ "$ref": "#/$defs/stringOrList" }),
    );
    map.insert(
        "follows".to_owned(),
        json!({ "$ref": "#/$defs/stringOrList" }),
    );
    map.insert(
        "pulls".to_owned(),
        json!({ "$ref": "#/$defs/stringOrList" }),
    );
    map.insert(
        "after".to_owned(),
        json!({ "$ref": "#/$defs/stringOrList" }),
    );
    map.insert(
        "dir".to_owned(),
        json!({ "type": "string", "minLength": 1 }),
    );
    map.insert("env".to_owned(), json!({ "$ref": "#/$defs/stringMap" }));
    map.insert("timeout".to_owned(), json!({ "$ref": "#/$defs/duration" }));
    map.insert(
        "retries".to_owned(),
        json!({ "type": "integer", "minimum": 0 }),
    );
    if include_matrix {
        map.insert("matrix".to_owned(), json!({ "$ref": "#/$defs/matrix" }));
    }
    map.insert("allow_failure".to_owned(), json!({ "type": "boolean" }));
    map.insert("meta".to_owned(), json!({ "$ref": "#/$defs/stringMap" }));
    map.insert("guard".to_owned(), json!({ "$ref": "#/$defs/guard" }));
    map.insert("foreach".to_owned(), json!({ "$ref": "#/$defs/foreach" }));
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": Value::Object(map)
    })
}

fn config_schema() -> Value {
    let defs = json!({
        "identifier": {
            "type": "string",
            "pattern": "^[a-z][a-z0-9-]*$"
        },
        "suffix": {
            "type": "string",
            "pattern": "^[a-z0-9-]+$"
        },
        "recordField": {
            "type": "string",
            "pattern": "^[a-z][a-z0-9]*$",
            "not": { "enum": ["use", "as", "type"] }
        },
        "duration": {
            "type": "string",
            "pattern": "^([0-9]+(d|h|m|s|ms|us|ns))+$"
        },
        "stringOrList": {
            "oneOf": [
                { "type": "string" },
                { "type": "array", "items": { "type": "string" } }
            ]
        },
        "stringMap": {
            "type": "object",
            "additionalProperties": { "type": "string" }
        },
        "defaults": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "dir": { "type": "string", "minLength": 1 },
                "env": { "$ref": "#/$defs/stringMap" },
                "timeout": { "$ref": "#/$defs/duration" },
                "retries": { "type": "integer", "minimum": 0 },
                "meta": { "$ref": "#/$defs/stringMap" }
            }
        },
        "matrixAxis": {
            "oneOf": [
                {
                    "type": "array",
                    "minItems": 1,
                    "items": { "$ref": "#/$defs/suffix" }
                },
                {
                    "type": "object",
                    "minProperties": 1,
                    "propertyNames": { "$ref": "#/$defs/suffix" },
                    "additionalProperties": { "type": "string" }
                }
            ]
        },
        "matrix": matrix_def(),
        "foreachFormat": {
            "type": "string",
            "enum": ["json-list", "json-records"]
        },
        "fieldType": {
            "type": "string",
            "enum": ["text", "number"]
        },
        "guard": guard_def(true),
        "foreach": foreach_def(true),
        "finallyOn": {
            "type": "string",
            "enum": ["always", "failure"]
        },
        "template": step_like_properties(true, true, false),
        "step": step_like_properties(false, true, false),
        "finallyStep": step_like_properties(false, true, true)
    });

    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "urn:cimple:schema:v1:config",
        "title": "cimple configuration",
        "description": "Configuration schema for cimple TOML and JSON files.",
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "files": {
                "type": "object",
                "description": "Named reusable file pattern sets referenced as `@name` or `!@name`.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": {
                    "type": "array",
                    "items": { "type": "string" }
                }
            },
            "groups": {
                "type": "object",
                "description": "Named reusable step groups referenced as `@name` in `needs`, `after`, other groups, and `only`.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": {
                    "type": "array",
                    "items": { "type": "string" }
                }
            },
            "defaults": {
                "$ref": "#/$defs/defaults",
                "description": "Shared defaults inherited by steps and `finally` steps."
            },
            "template": {
                "type": "object",
                "description": "Composable step templates referenced via `use` and `with`.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": { "$ref": "#/$defs/template" }
            },
            "step": {
                "type": "object",
                "description": "Main pipeline steps keyed by step name.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": { "$ref": "#/$defs/step" }
            },
            "finally": {
                "type": "object",
                "description": "End-of-run steps executed after the main phase, keyed by step name.",
                "propertyNames": { "$ref": "#/$defs/identifier" },
                "additionalProperties": { "$ref": "#/$defs/finallyStep" }
            },
            "base": {
                "type": "string",
                "description": "Git commit or ref to compare against."
            },
            "everything": {
                "type": "boolean",
                "description": "Mark every step needed regardless of changed files."
            },
            "only": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Restrict execution to these step names, matrix names, or `@group` references."
            },
            "jobs": {
                "type": "integer",
                "minimum": 1,
                "description": "Maximum number of steps running concurrently."
            },
            "fail_fast": {
                "type": "boolean",
                "description": "Cancel remaining steps as soon as one fails."
            },
            "stream": {
                "type": "boolean",
                "description": "Stream step output lines live prefixed with `[<step>]`."
            },
            "logs": {
                "type": "string",
                "description": "Folder where per-step stdout and stderr logs are written."
            },
            "results": {
                "type": "string",
                "description": "File path where the JSON run report is written."
            }
        },
        "$defs": defs
    })
}

fn plan_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "urn:cimple:schema:v1:plan",
        "title": "cimple execution plan",
        "description": "JSON output of `cimple plan`.",
        "type": "object",
        "additionalProperties": false,
        "required": ["schema_version", "selection", "order", "waves", "steps"],
        "properties": {
            "schema_version": { "type": "integer", "const": SCHEMA_VERSION },
            "selection": { "$ref": "#/$defs/selection" },
            "only": {
                "type": "array",
                "items": { "type": "string" }
            },
            "pending_guards": {
                "type": "array",
                "items": { "type": "string" }
            },
            "order": {
                "type": "array",
                "items": { "type": "string" }
            },
            "waves": {
                "type": "array",
                "items": {
                    "type": "array",
                    "items": { "type": "string" }
                }
            },
            "steps": {
                "type": "object",
                "additionalProperties": { "$ref": "#/$defs/stepPlan" }
            }
        },
        "$defs": {
            "selection": {
                "oneOf": [
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["kind", "reason"],
                        "properties": {
                            "kind": { "const": "everything" },
                            "reason": { "type": "string" }
                        }
                    },
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["kind", "base", "files"],
                        "properties": {
                            "kind": { "const": "changed" },
                            "base": { "type": "string" },
                            "files": { "type": "array", "items": { "type": "string" } }
                        }
                    }
                ]
            },
            "finallyOn": {
                "type": "string",
                "enum": ["always", "failure"]
            },
            "stepPlan": {
                "type": "object",
                "additionalProperties": false,
                "required": ["needed"],
                "properties": {
                    "needed": { "type": "boolean" },
                    "files": { "type": "array", "items": { "type": "string" } },
                    "guard_files": { "type": "array", "items": { "type": "string" } },
                    "guarded": { "type": "boolean" },
                    "guard_pending": { "type": "boolean" },
                    "conditional": { "type": "boolean" },
                    "dynamic": { "type": "boolean" },
                    "invalidated_by": { "type": "array", "items": { "type": "string" } },
                    "pulled_by": { "type": "array", "items": { "type": "string" } },
                    "waits_for": { "type": "array", "items": { "type": "string" } },
                    "wave": { "type": "integer", "minimum": 0 },
                    "finally_on": { "$ref": "#/$defs/finallyOn" },
                    "meta": {
                        "type": "object",
                        "additionalProperties": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn report_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "urn:cimple:schema:v1:report",
        "title": "cimple run report",
        "description": "JSON output of `cimple run --results <file>`.",
        "type": "object",
        "additionalProperties": false,
        "required": ["schema_version", "passed", "duration_ms", "steps"],
        "properties": {
            "schema_version": { "type": "integer", "const": SCHEMA_VERSION },
            "passed": { "type": "boolean" },
            "duration_ms": { "type": "integer", "minimum": 0 },
            "steps": {
                "type": "object",
                "additionalProperties": { "$ref": "#/$defs/stepResult" }
            }
        },
        "$defs": {
            "stepStatus": {
                "type": "string",
                "enum": [
                    "passed",
                    "failed",
                    "allowed-failure",
                    "skipped",
                    "blocked",
                    "not-needed"
                ]
            },
            "stepResult": {
                "type": "object",
                "additionalProperties": false,
                "required": ["status", "attempts", "duration_ms"],
                "properties": {
                    "status": { "$ref": "#/$defs/stepStatus" },
                    "timed_out": { "type": "boolean" },
                    "exit_status": { "type": "integer" },
                    "attempts": { "type": "integer", "minimum": 0 },
                    "duration_ms": { "type": "integer", "minimum": 0 },
                    "meta": {
                        "type": "object",
                        "additionalProperties": { "type": "string" }
                    }
                }
            }
        }
    })
}

fn show_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "urn:cimple:schema:v1:show",
        "title": "cimple resolved steps",
        "description": "JSON output of `cimple show`.",
        "type": "object",
        "additionalProperties": false,
        "required": ["schema_version", "steps"],
        "properties": {
            "schema_version": { "type": "integer", "const": SCHEMA_VERSION },
            "steps": {
                "type": "object",
                "additionalProperties": { "$ref": "#/$defs/resolvedStep" }
            }
        },
        "$defs": {
            "identifier": {
                "type": "string",
                "pattern": "^[a-z][a-z0-9-]*$"
            },
            "recordField": {
                "type": "string",
                "pattern": "^[a-z][a-z0-9]*$",
                "not": { "enum": ["use", "as", "type"] }
            },
            "duration": {
                "type": "string",
                "pattern": "^([0-9]+(d|h|m|s|ms|us|ns))+$"
            },
            "foreachFormat": {
                "type": "string",
                "enum": ["json-list", "json-records"]
            },
            "fieldType": {
                "type": "string",
                "enum": ["text", "number"]
            },
            "finallyOn": {
                "type": "string",
                "enum": ["always", "failure"]
            },
            "guard": guard_def(false),
            "foreach": foreach_def(false),
            "resolvedStep": {
                "type": "object",
                "additionalProperties": false,
                "required": ["files"],
                "properties": {
                    "run": { "type": "array", "items": { "type": "string" } },
                    "exec": { "type": "array", "items": { "type": "string" } },
                    "files": { "type": "array", "items": { "type": "string" } },
                    "needs": { "type": "array", "items": { "type": "string" } },
                    "follows": { "type": "array", "items": { "type": "string" } },
                    "pulls": { "type": "array", "items": { "type": "string" } },
                    "after": { "type": "array", "items": { "type": "string" } },
                    "dir": { "type": "string", "minLength": 1 },
                    "env": {
                        "type": "object",
                        "additionalProperties": { "type": "string" }
                    },
                    "timeout": { "$ref": "#/$defs/duration" },
                    "retries": { "type": "integer", "minimum": 0 },
                    "allow_failure": { "type": "boolean" },
                    "meta": {
                        "type": "object",
                        "additionalProperties": { "type": "string" }
                    },
                    "guard": { "$ref": "#/$defs/guard" },
                    "foreach": { "$ref": "#/$defs/foreach" },
                    "finally_on": { "$ref": "#/$defs/finallyOn" }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use serde_json::Value;

    use super::{SCHEMA_VERSION, SchemaTarget, schema};
    use crate::plan::Selection;
    use crate::run::Report;
    use crate::steps::{
        Description, FieldType, FinallyOn, FinallyStep, Foreach, ForeachFormat, Guard, Step, Steps,
    };

    /// Walks a JSON Schema object and verifies every `$ref` points to a real `$defs` entry.
    fn check_refs(node: &Value, defs: &serde_json::Map<String, Value>) {
        match node {
            Value::Object(map) => {
                if let Some(Value::String(reference)) = map.get("$ref") {
                    let target = reference
                        .strip_prefix("#/$defs/")
                        .unwrap_or_else(|| panic!("unexpected $ref `{reference}`"));
                    assert!(
                        defs.contains_key(target),
                        "broken $ref `{reference}` (missing `$defs.{target}`)"
                    );
                }
                for val in map.values() {
                    check_refs(val, defs);
                }
            }
            Value::Array(items) => {
                for item in items {
                    check_refs(item, defs);
                }
            }
            _ => {}
        }
    }

    /// Lightweight JSON Schema validator checking object keys (`additionalProperties: false`,
    /// `required`), types, `const`, `enum`, `oneOf`, arrays, and `$ref` against real outputs.
    fn conforms(value: &Value, node: &Value, root: &Value) -> Result<(), String> {
        let node = if let Some(Value::String(r)) = node.get("$ref") {
            let key = r.strip_prefix("#/$defs/").ok_or("bad $ref")?;
            &root["$defs"][key]
        } else {
            node
        };
        if let Some(expected) = node.get("const")
            && value != expected
        {
            return Err(format!("expected const {expected}, got {value}"));
        }
        if let Some(Value::Array(allowed)) = node.get("enum")
            && !allowed.contains(value)
        {
            return Err(format!("value {value} not in enum {allowed:?}"));
        }
        if let Some(Value::Array(variants)) = node.get("oneOf") {
            let matches = variants
                .iter()
                .filter(|v| conforms(value, v, root).is_ok())
                .count();
            if matches != 1 {
                return Err(format!(
                    "expected exactly 1 oneOf match for {value}, got {matches}"
                ));
            }
        }
        if let Some(Value::String(ty)) = node.get("type") {
            let ok = match ty.as_str() {
                "object" => value.is_object(),
                "array" => value.is_array(),
                "string" => value.is_string(),
                "boolean" => value.is_boolean(),
                "integer" => value.is_i64() || value.is_u64(),
                other => return Err(format!("unsupported type `{other}`")),
            };
            if !ok {
                return Err(format!("expected type `{ty}`, got {value}"));
            }
        }
        if let Value::Object(obj) = value {
            if let Some(Value::Array(req)) = node.get("required") {
                for key in req {
                    let k = key.as_str().unwrap();
                    if !obj.contains_key(k) {
                        return Err(format!("missing required property `{k}` in {value}"));
                    }
                }
            }
            let props = node.get("properties").and_then(Value::as_object);
            let addl = node.get("additionalProperties");
            for (k, v) in obj {
                if let Some(p) = props.and_then(|m| m.get(k)) {
                    conforms(v, p, root).map_err(|e| format!(".{k}: {e}"))?;
                } else if let Some(Value::Bool(false)) = addl {
                    return Err(format!("unexpected property `{k}`"));
                } else if let Some(addl_schema @ Value::Object(_)) = addl {
                    conforms(v, addl_schema, root).map_err(|e| format!(".{k}: {e}"))?;
                }
            }
        }
        if let Value::Array(items) = value
            && let Some(item_schema) = node.get("items")
        {
            for (i, item) in items.iter().enumerate() {
                conforms(item, item_schema, root).map_err(|e| format!("[{i}]: {e}"))?;
            }
        }
        Ok(())
    }

    #[test]
    fn all_schemas_are_self_consistent_and_match_real_wire_outputs() {
        for target in [
            SchemaTarget::Config,
            SchemaTarget::Plan,
            SchemaTarget::Report,
            SchemaTarget::Show,
        ] {
            let doc = schema(target);
            assert_eq!(
                doc["$schema"],
                "https://json-schema.org/draft/2020-12/schema"
            );
            assert_eq!(doc["type"], "object");
            let defs = doc["$defs"].as_object().expect("$defs object");
            check_refs(&doc, defs);
        }

        // Build a rich description covering guard, each, meta, and finally.
        let steps = Steps::from_description(Description {
            steps: BTreeMap::from([(
                "shards".to_owned(),
                Step {
                    run: vec!["echo '{{path}}:{{workers}}'".to_owned()],
                    files: Some(vec!["src/**".to_owned()]),
                    meta: BTreeMap::from([("pool".to_owned(), "cpu".to_owned())]),
                    guard: Some(Guard {
                        run: vec!["test -f ok".to_owned()],
                        files: vec!["deps.lock".to_owned()],
                        skip_on: vec!["exit:1".to_owned()],
                        ..Guard::default()
                    }),
                    foreach: Some(Foreach {
                        run: vec!["echo '[]'".to_owned()],
                        exec: Vec::new(),
                        format: ForeachFormat::JsonRecords,
                        item: None,
                        fields: BTreeMap::from([
                            ("path".to_owned(), FieldType::Text),
                            ("workers".to_owned(), FieldType::Number),
                        ]),
                        timeout: Some("10s".to_owned()),
                    }),
                    ..Step::default()
                },
            )]),
            finally: BTreeMap::from([(
                "clean".to_owned(),
                FinallyStep {
                    on: FinallyOn::Always,
                    run: vec!["true".to_owned()],
                    files: Some(vec!["**".to_owned()]),
                    ..FinallyStep::default()
                },
            )]),
            ..Description::default()
        })
        .expect("sound");

        let plan = steps
            .plan(
                Selection::Changed {
                    base: "main".to_owned(),
                    files: vec!["deps.lock".to_owned()],
                },
                std::iter::empty(),
            )
            .expect("planned");
        assert_eq!(plan.schema_version, SCHEMA_VERSION);
        let plan_val = serde_json::to_value(&plan).expect("plan value");
        let plan_doc = schema(SchemaTarget::Plan);
        conforms(&plan_val, &plan_doc, &plan_doc).expect("Plan conforms to plan schema");

        let report = Report::not_needed(&steps, Duration::from_millis(12));
        assert_eq!(report.schema_version, SCHEMA_VERSION);
        let report_val = serde_json::to_value(&report).expect("report value");
        let report_doc = schema(SchemaTarget::Report);
        conforms(&report_val, &report_doc, &report_doc).expect("Report conforms to report schema");

        let resolved = steps.resolved(std::iter::empty()).expect("resolved");
        assert_eq!(resolved.schema_version, SCHEMA_VERSION);
        let show_val = serde_json::to_value(&resolved).expect("resolved value");
        let show_doc = schema(SchemaTarget::Show);
        conforms(&show_val, &show_doc, &show_doc).expect("Resolved conforms to show schema");

        let sample_cfg = serde_json::json!({
            "files": { "src": ["src/**"] },
            "groups": { "ci": ["build"] },
            "defaults": { "timeout": "5m", "retries": 1, "meta": { "tier": "ci" } },
            "template": {
                "pkg": {
                    "params": ["name"],
                    "run": "echo {{name}}",
                    "files": ["pkg/{{name}}/**"]
                },
                "dual": {
                    "use": "pkg",
                    "matrix": {
                        "axes": { "os": ["linux", "mac"] },
                        "exclude": { "no-mac": { "os": "mac" } }
                    }
                }
            },
            "step": {
                "build": {
                    "use": "pkg",
                    "with": { "name": "core" },
                    "matrix": {
                        "axes": { "os": ["linux", "mac"] },
                        "exclude": { "no-mac": { "os": "mac" } }
                    }
                }
            },
            "finally": {
                "clean": { "on": "always", "run": "true", "files": ["**"] }
            }
        });
        let cfg_doc = schema(SchemaTarget::Config);
        conforms(&sample_cfg, &cfg_doc, &cfg_doc).expect("sample config conforms to config schema");
    }
}
