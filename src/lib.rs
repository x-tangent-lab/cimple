#![warn(missing_docs)]
#![doc = include_str!("../README.md")]
//!
//! ## Library guide
//!
//! Every capability of the `cimple` command is exposed through the library
//! under the same concepts, arranged as a five-stage pipeline:
//!
//! 1. **Discover changed files** (optional — callers can supply any path list):
//!    [`root`] locates the git repository root and [`changed`] lists paths
//!    differing from the merge-base with a commit.
//! 2. **Describe, validate, and inspect steps**:
//!    Build [`Step`] definitions (with optional composable [`Template`]s via
//!    `use`/`with`, shell `run` or no-shell `exec`, ordered `files` patterns,
//!    hard `needs`, soft `after`, `dir`, `env`, `timeout`, `retries`,
//!    `allow_failure`, `meta`, optional runtime [`Guard`], optional dynamic
//!    [`Each`] fan-out ([`EachFormat`], [`FieldType`]), and optional
//!    [`Matrix`] / [`MatrixAxis`] parameter matrices), optional end-of-run
//!    [`FinallyStep`] steps ([`FinallyOn`]), shared [`Defaults`], named file
//!    sets (`[files]`), and named step groups (`[groups]`), and validate them
//!    all at once with [`Steps::from_description`] (or shorthands [`Steps::new`]
//!    and [`Steps::with_files`]). Use [`check_description`] ([`CheckReport`])
//!    to validate both rules and compiled `machine` graphs offline,
//!    [`Steps::resolved`] ([`Resolved`], [`ResolvedStep`]) to inspect every
//!    concrete resolved step as JSON, and [`schema`] ([`SchemaTarget`],
//!    [`SCHEMA_VERSION`]) to emit Draft 2020-12 JSON Schemas.
//! 3. **Select, subset, and plan**:
//!    Call [`Steps::needed`] to get the [`Need`] (matching files and pulling
//!    steps) for each affected step, or [`Steps::plan`] with a [`Selection`]
//!    and optional `only` subset to build a JSON-serializable [`Plan`]
//!    (topological `order`, parallel `waves`, and per-step [`StepPlan`]
//!    details, formatted with [`Plan::to_json`]).
//! 4. **Compile to a `machine`**:
//!    Call [`Steps::machine`], [`Steps::machine_with`] (with `fail_fast`), or
//!    [`Steps::machine_for_plan`] (honouring conditional [`StepPlan::guarded`]
//!    flags) to produce a [`Made`] containing the canonical `.machine` text and
//!    flat executable graph.
//! 5. **Run, stream, cancel, and report**:
//!    Run a [`Made`] with [`Made::run`], [`Made::run_with`], or
//!    [`Made::run_report`], passing [`RunOptions`] (working directory, `jobs`
//!    cap, `logs` folder, live `stream`, and a [`Cancel`] handle). The callback
//!    receives serialized [`Told`] events (including [`Stream`] lines), and
//!    execution returns either per-step [`End`] values or a JSON-serializable
//!    [`Report`] ([`StepResult`], [`StepStatus`], [`Report::not_needed`],
//!    [`Report::to_json`]).
//!
//! ## Crate features
//!
//! - **`command`** *(enabled by default)*: builds the `cimple` binary and
//!   enables `clic` configuration and CLI parsing.
//! - Without default features (`--no-default-features`), only the library is
//!   built, depending on `machine` (with `run`), `serde`, and `serde_json`.

mod change;
mod check;
mod made;
mod order;
mod pattern;
mod plan;
mod run;
mod schema;
mod steps;

pub use crate::change::{changed, root};
pub use crate::check::{CheckReport, check_description};
pub use crate::made::Made;
pub use crate::plan::{Plan, Selection, StepPlan};
pub use crate::run::{Cancel, End, Report, RunOptions, StepResult, StepStatus, Stream, Told};
pub use crate::schema::{SCHEMA_VERSION, SchemaTarget, schema};
pub use crate::steps::{
    Defaults, Description, Each, EachFormat, FieldType, FinallyOn, FinallyStep, Guard, Matrix,
    MatrixAxis, Need, Resolved, ResolvedStep, Step, Steps, Template,
};
