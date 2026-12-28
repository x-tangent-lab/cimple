//! The `.cimple` domain-specific language: lexing, parsing, lowering to
//! [`Description`] (and `clic::tree::Table` when feature `command` is enabled),
//! and canonical comment-preserving formatting.

mod fmt;
mod lex;
mod lower;
mod parse;

use std::fmt as stdfmt;

use crate::steps::Description;

#[cfg(feature = "command")]
pub use lower::CimpleFormat;

/// A syntax or lowering diagnostic produced while reading or formatting a
/// `.cimple` document, located at 1-based `line` and `column` (and byte offset
/// `offset` within the source text).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DslError {
    /// 1-based line number where the error occurred.
    pub line: usize,
    /// 1-based column number (in Unicode scalar values) on `line`.
    pub column: usize,
    /// Byte offset inside the source text.
    pub offset: usize,
    /// Human-readable error message (including suggested fix where helpful).
    pub message: String,
}

impl DslError {
    pub(crate) fn new(
        line: usize,
        column: usize,
        offset: usize,
        message: impl Into<String>,
    ) -> Self {
        Self {
            line,
            column,
            offset,
            message: message.into(),
        }
    }
}

impl stdfmt::Display for DslError {
    fn fmt(&self, f: &mut stdfmt::Formatter<'_>) -> stdfmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for DslError {}

/// Options controlling canonical `.cimple` formatting via [`format_dsl`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FormatOptions {
    /// Spaces per indentation level (default `2`, must be at least `1`).
    pub indent: usize,
    /// Soft maximum line width for wrapping bracketed lists and inline maps (default `100`).
    pub width: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent: 2,
            width: 100,
        }
    }
}

impl FormatOptions {
    /// Creates default formatting options (2-space indentation, 100-column width).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the indentation width in spaces (clamped to at least `1`).
    pub fn indent(mut self, spaces: usize) -> Self {
        self.indent = spaces.max(1);
        self
    }

    /// Sets the soft line width in columns used for bracket wrapping.
    pub fn width(mut self, columns: usize) -> Self {
        self.width = columns.max(20);
        self
    }
}

/// Parses a standalone `.cimple` document into a [`Description`].
///
/// Any top-level run options (`base`, `everything`, `only`, `jobs`,
/// `fail_fast`, `stream`, `logs`, `results`) are still syntax-checked and
/// ignored when constructing the returned [`Description`].
///
/// # Errors
///
/// Returns every syntax or structure error discovered in the document, each
/// carrying its 1-based line and column.
pub fn parse_dsl(text: &str) -> Result<Description, Vec<DslError>> {
    let ast = parse::parse_file(text)?;
    lower::lower_description(&ast)
}

/// Formats a `.cimple` document canonically while preserving comments, item
/// order, and command text byte-for-byte.
///
/// # Errors
///
/// Returns every syntax error discovered in `text` without reformatting.
pub fn format_dsl(text: &str, options: &FormatOptions) -> Result<String, Vec<DslError>> {
    let ast = parse::parse_file(text)?;
    Ok(fmt::format_file(&ast, options))
}

// ---------------------------------------------------------------------------
// Shared lossless AST (consumed by both `lower` and `fmt`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: usize,
    pub line: usize,
    pub column: usize,
}

impl Span {
    #[cfg(feature = "command")]
    pub const ZERO: Self = Self {
        start: 0,
        line: 1,
        column: 1,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommentLine {
    pub text: String,
    pub blank_before: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trivia {
    pub leading: Vec<CommentLine>,
    pub blank_before: bool,
}

impl Trivia {
    pub const fn empty() -> Self {
        Self {
            leading: Vec::new(),
            blank_before: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.leading.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathPrefix {
    /// `./...` (repository-relative path)
    DotSlash,
    /// `../...` (parent-relative path, valid only on `logs` and `results`)
    DotDotSlash,
    /// `/...` (absolute path, valid only on `logs` and `results`)
    Slash,
}

impl PathPrefix {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DotSlash => "./",
            Self::DotDotSlash => "../",
            Self::Slash => "/",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathLiteral {
    pub prefix: PathPrefix,
    /// Path content after `prefix` (already unescaped if `quoted` was true).
    pub rest: String,
    pub quoted: bool,
    pub span: Span,
}

impl PathLiteral {
    /// Normalizes a repo-relative `./` path for `dir` (`./` -> `"."`, `./api` -> `"api"`).
    pub fn normalize_dir(&self) -> String {
        debug_assert_eq!(self.prefix, PathPrefix::DotSlash);
        let trimmed = self.rest.trim_end_matches('/');
        if trimmed.is_empty() {
            ".".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    /// Normalizes a repo-relative `./` path for file patterns (`./src/**` -> `"src/**"`).
    pub fn normalize_pattern(&self) -> String {
        debug_assert_eq!(self.prefix, PathPrefix::DotSlash);
        self.rest.clone()
    }

    /// Normalizes a general filesystem path for `logs` / `results`.
    #[cfg(feature = "command")]
    pub fn normalize_fs_path(&self) -> String {
        match self.prefix {
            PathPrefix::DotSlash => {
                if self.rest.is_empty() {
                    ".".to_owned()
                } else {
                    self.rest.clone()
                }
            }
            PathPrefix::DotDotSlash => format!("../{}", self.rest),
            PathPrefix::Slash => format!("/{}", self.rest),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListItem<T> {
    pub trivia: Trivia,
    pub value: T,
    pub trailing_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BracketList<T> {
    pub span: Span,
    pub items: Vec<ListItem<T>>,
    pub trailing_comments: Vec<CommentLine>,
}

impl<T> BracketList<T> {
    pub fn has_comments(&self) -> bool {
        !self.trailing_comments.is_empty()
            || self
                .items
                .iter()
                .any(|item| !item.trivia.is_empty() || item.trailing_comment.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapEntry<K, V> {
    pub trivia: Trivia,
    pub key: K,
    pub key_span: Span,
    pub value: V,
    pub value_span: Span,
    pub trailing_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapNode<K, V> {
    pub span: Span,
    pub entries: Vec<MapEntry<K, V>>,
    pub trailing_comments: Vec<CommentLine>,
    /// Inline `{ ... }` comment after closing `}` or after `key:`.
    pub header_comment: Option<String>,
}

impl<K, V> MapNode<K, V> {
    pub fn has_interior_comments(&self) -> bool {
        !self.trailing_comments.is_empty()
            || self
                .entries
                .iter()
                .any(|e| !e.trivia.is_empty() || e.trailing_comment.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MapKey {
    pub text: String,
    pub quoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpannedStr {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileEntryKind {
    Path(PathLiteral),
    SetRef(SpannedStr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileEntry {
    pub negated: bool,
    pub kind: FileEntryKind,
    pub span: Span,
}

impl FileEntry {
    pub fn lower(&self) -> String {
        let base = match &self.kind {
            FileEntryKind::Path(path) => path.normalize_pattern(),
            FileEntryKind::SetRef(name) => format!("@{}", name.text),
        };
        if self.negated {
            format!("!{base}")
        } else {
            base
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepRef {
    pub is_group: bool,
    pub name: String,
    pub span: Span,
}

impl StepRef {
    pub fn lower(&self) -> String {
        if self.is_group {
            format!("@{}", self.name)
        } else {
            self.name.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkipRuleKind {
    ExitCode(u64),
    ExitAnyNonZero,
    Output(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SkipRule {
    pub kind: SkipRuleKind,
    pub span: Span,
}

impl SkipRule {
    pub fn lower(&self) -> String {
        match &self.kind {
            SkipRuleKind::ExitCode(code) => format!("exit:{code}"),
            SkipRuleKind::ExitAnyNonZero => "exit:1+".to_owned(),
            SkipRuleKind::Output(text) => format!("output:{text}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AstFinallyOn {
    Always,
    Failure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AstForeachFormat {
    JsonList,
    JsonRecords,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AstFieldType {
    Text,
    Number,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellCmd {
    pub trivia: Trivia,
    pub text: String,
    pub block: bool,
    pub block_comment: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandsNode {
    /// One or more `$ ...` / `$:` shell commands.
    Shell(Vec<ShellCmd>),
    /// `$ ["prog", "arg", ...]` no-shell `exec` list.
    Exec {
        trivia: Trivia,
        args: BracketList<SpannedStr>,
        trailing_comment: Option<String>,
        span: Span,
    },
    /// `run = ["..."]` escape hatch for commands with invisible whitespace / control chars.
    RunList {
        trivia: Trivia,
        cmds: BracketList<SpannedStr>,
        trailing_comment: Option<String>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ControlField {
    Dir {
        trivia: Trivia,
        value: PathLiteral,
        trailing_comment: Option<String>,
        span: Span,
    },
    Timeout {
        trivia: Trivia,
        value: SpannedStr,
        trailing_comment: Option<String>,
        span: Span,
    },
    Retries {
        trivia: Trivia,
        value: u32,
        value_span: Span,
        trailing_comment: Option<String>,
        span: Span,
    },
    Env {
        trivia: Trivia,
        map: MapNode<MapKey, String>,
        span: Span,
    },
    Meta {
        trivia: Trivia,
        map: MapNode<MapKey, String>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AxisValue {
    List {
        items: BracketList<SpannedStr>,
        trailing_comment: Option<String>,
    },
    Map(MapNode<SpannedStr, String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AxisEntry {
    pub trivia: Trivia,
    pub name: SpannedStr,
    pub value: AxisValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedMapEntry<V> {
    pub trivia: Trivia,
    pub name: SpannedStr,
    pub map: MapNode<SpannedStr, V>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MatrixSection {
    Axes {
        trivia: Trivia,
        header_comment: Option<String>,
        entries: Vec<AxisEntry>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
    Rows {
        trivia: Trivia,
        header_comment: Option<String>,
        entries: Vec<NamedMapEntry<String>>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
    Exclude {
        trivia: Trivia,
        header_comment: Option<String>,
        entries: Vec<NamedMapEntry<SpannedStr>>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatrixBlock {
    pub trivia: Trivia,
    pub header_comment: Option<String>,
    pub sections: Vec<MatrixSection>,
    pub trailing_comments: Vec<CommentLine>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GuardItem {
    Timeout {
        trivia: Trivia,
        value: SpannedStr,
        trailing_comment: Option<String>,
        span: Span,
    },
    SkipOn {
        trivia: Trivia,
        rules: BracketList<SkipRule>,
        trailing_comment: Option<String>,
        span: Span,
    },
    Commands(CommandsNode),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuardBlock {
    pub trivia: Trivia,
    pub files: Option<BracketList<FileEntry>>,
    pub header_comment: Option<String>,
    pub items: Vec<GuardItem>,
    pub trailing_comments: Vec<CommentLine>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ForeachItem {
    Format {
        trivia: Trivia,
        value: AstForeachFormat,
        value_span: Span,
        trailing_comment: Option<String>,
        span: Span,
    },
    Item {
        trivia: Trivia,
        value: SpannedStr,
        trailing_comment: Option<String>,
        span: Span,
    },
    Fields {
        trivia: Trivia,
        map: MapNode<SpannedStr, AstFieldType>,
        span: Span,
    },
    Timeout {
        trivia: Trivia,
        value: SpannedStr,
        trailing_comment: Option<String>,
        span: Span,
    },
    Commands(CommandsNode),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeachBlock {
    pub trivia: Trivia,
    pub header_comment: Option<String>,
    pub items: Vec<ForeachItem>,
    pub trailing_comments: Vec<CommentLine>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BodyItem {
    Control(ControlField),
    AllowFailure {
        trivia: Trivia,
        value: bool,
        value_span: Span,
        trailing_comment: Option<String>,
        span: Span,
    },
    Matrix(MatrixBlock),
    Guard(GuardBlock),
    Foreach(ForeachBlock),
    Commands(CommandsNode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DeclKind {
    Template,
    Step,
    Finally,
}

impl DeclKind {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Template => "template",
            Self::Step => "step",
            Self::Finally => "finally",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepDecl {
    pub trivia: Trivia,
    pub kind: DeclKind,
    pub name: SpannedStr,
    pub on: Option<(AstFinallyOn, Span)>,
    pub use_templates: Vec<SpannedStr>,
    pub params: Vec<SpannedStr>,
    pub with: Option<MapNode<SpannedStr, String>>,
    pub files: Option<BracketList<FileEntry>>,
    pub needs: Option<BracketList<StepRef>>,
    pub follows: Option<BracketList<StepRef>>,
    pub pulls: Option<BracketList<StepRef>>,
    pub after: Option<BracketList<StepRef>>,
    pub header_comment: Option<String>,
    pub body: Option<Vec<BodyItem>>,
    pub trailing_comments: Vec<CommentLine>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileSetEntry {
    pub trivia: Trivia,
    pub name: SpannedStr,
    pub files: BracketList<FileEntry>,
    pub trailing_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupEntry {
    pub trivia: Trivia,
    pub name: SpannedStr,
    pub members: BracketList<StepRef>,
    pub trailing_comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TopOptionKind {
    Base(SpannedStr),
    Everything(bool, Span),
    Only(BracketList<StepRef>),
    Jobs(u64, Span),
    FailFast(bool, Span),
    Stream(bool, Span),
    Logs(PathLiteral),
    Results(PathLiteral),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopOption {
    pub trivia: Trivia,
    pub key: &'static str,
    pub value: TopOptionKind,
    pub trailing_comment: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TopItem {
    Files {
        trivia: Trivia,
        header_comment: Option<String>,
        entries: Vec<FileSetEntry>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
    Groups {
        trivia: Trivia,
        header_comment: Option<String>,
        entries: Vec<GroupEntry>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
    Defaults {
        trivia: Trivia,
        header_comment: Option<String>,
        fields: Vec<ControlField>,
        trailing_comments: Vec<CommentLine>,
        span: Span,
    },
    Option(TopOption),
    Decl(Box<StepDecl>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileAst {
    pub items: Vec<TopItem>,
    pub trailing_comments: Vec<CommentLine>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::{FieldType, FinallyOn, ForeachFormat, MatrixAxis, Steps};

    #[test]
    fn parses_every_dsl_construct_and_validates_with_steps() {
        let src = r#"# Full exercise of the `.cimple` language
base = "main"
everything = false
only = [@checks, licence]
jobs = 4
fail_fast = true
stream = false
logs = ./out/logs
results = ../reports/ci.json

files:
  shared = [./shared/**]
  docs = [./docs/**, ./"release notes/**", not ./docs/drafts/**]
  not = [./special/**]

groups:
  checks = [shared-tests, lint]

defaults:
  dir = ./
  timeout = 10m
  retries = 1
  env = { CI_MODE = "strict", "my.flag" = "1" }
  meta = { tier = "ci" }

template service params svc with { level = "1" } [./services/{{svc}}/**, shared]:
  dir = ./services/{{svc}}
  env:
    SVC = "{{svc}}"
    LEVEL = "{{level}}"

template service-check use service:
  $ ./scripts/check.sh

step shared-tests [shared, not docs, not not]:
  $ echo 'shared ok'

step api-build [./api/**] <(shared-tests):
  $ echo 'api built'

step api-tests <(api-build)>:
  $ echo 'api tested'

step slow-bench [./bench/**] (api-build)>:
  $ echo 'bench ran'

step end-to-end [./e2e/**] <(api-build)> (api-tests):
  $ echo 'e2e ok'

step lint use service-check with { svc = "{{svc}}", level = "2" }:
  dir = ./
  matrix:
    axes:
      svc = [api, web]
      mode = { quick = "--fast", strict = "--all" }
    rows:
      small = { workers = "1", pool = "std" }
      large = { workers = "4", pool = "big" }
    exclude:
      no-large-web = { svc = web, rows = large }
  meta = { pool = "{{pool}}" }

step guarded-suite [./core/**]:
  guard [./deps.lock]:
    timeout = 30s
    skip_on = [exit 1, exit 3, output "unchanged"]
    $ test -f deps.lock || exit 3
    $ grep -q core deps.lock
  $:
    for f in core/*.txt; do
      test -s "$f" || exit 1
    done
  $ echo 'suite ok'

step runtime-gate [./gate/**]:
  guard:
    skip_on = [exit 1+]
    $ ["test", "-e", "gate/enabled"]
  $ echo 'gate ok'

step shards [./shards.json] <(api-build)>:
  foreach:
    format = json-records
    fields = { path = text, workers = number }
    timeout = 30s
    $ ["cat", "shards.json"]
  $ echo "{{path}}:{{workers}}"

step pkgs [./pkgs.json]:
  foreach:
    format = json-list
    item = pkg
    $ cat pkgs.json
  $ echo "{{pkg}}"

step licence [./LICENCE]:
  retries = 0
  allow_failure = false
  $ ["test", "-s", "LICENCE"]

step manual []:
  $ echo 'manual'

finally cleanup:
  $ echo 'cleanup'

finally on-err on failure (cleanup):
  $ echo 'failed'
"#;

        let desc = parse_dsl(src).expect("valid .cimple parses");
        assert_eq!(
            desc.files["docs"],
            ["docs/**", "release notes/**", "!docs/drafts/**"]
        );
        assert_eq!(desc.defaults.dir.as_deref(), Some("."));
        assert_eq!(desc.defaults.retries, Some(1));
        assert_eq!(desc.defaults.env["my.flag"], "1");
        assert_eq!(
            desc.steps["shared-tests"].files.as_deref(),
            Some(
                &[
                    "@shared".to_owned(),
                    "!@docs".to_owned(),
                    "!@not".to_owned()
                ][..]
            )
        );
        assert_eq!(desc.steps["api-build"].follows, ["shared-tests"]);
        assert_eq!(desc.steps["api-tests"].needs, ["api-build"]);
        assert_eq!(desc.steps["api-tests"].files, None);
        assert_eq!(desc.steps["slow-bench"].pulls, ["api-build"]);
        assert_eq!(desc.steps["end-to-end"].after, ["api-tests"]);
        assert_eq!(desc.steps["manual"].files.as_deref(), Some(&[][..]));
        assert_eq!(
            desc.steps["guarded-suite"].guard.as_ref().unwrap().skip_on,
            ["exit:1", "exit:3", "output:unchanged"]
        );
        assert_eq!(
            desc.steps["runtime-gate"].guard.as_ref().unwrap().skip_on,
            ["exit:1+"]
        );
        assert_eq!(
            desc.steps["shards"].foreach.as_ref().unwrap().format,
            ForeachFormat::JsonRecords
        );
        assert_eq!(
            desc.steps["shards"].foreach.as_ref().unwrap().fields["workers"],
            FieldType::Number
        );
        assert_eq!(
            desc.steps["pkgs"].foreach.as_ref().unwrap().format,
            ForeachFormat::JsonList
        );
        assert_eq!(
            desc.steps["pkgs"].foreach.as_ref().unwrap().item.as_deref(),
            Some("pkg")
        );
        assert!(matches!(
            desc.steps["lint"].matrix.axes["svc"],
            MatrixAxis::Values(_)
        ));
        assert!(matches!(
            desc.steps["lint"].matrix.axes["mode"],
            MatrixAxis::Labeled(_)
        ));
        assert_eq!(desc.finally["cleanup"].on, FinallyOn::Always);
        assert_eq!(desc.finally["on-err"].on, FinallyOn::Failure);
        assert_eq!(desc.finally["on-err"].after, ["cleanup"]);

        // Validated end-to-end by `Steps::from_description`!
        let steps = Steps::from_description(desc.clone()).expect("valid Steps");
        assert!(steps.all().contains_key("lint-quick-api-small"));
        assert!(!steps.all().contains_key("lint-quick-web-large"));

        // Formatter properties: idempotent, preserves Description, preserves comments.
        let formatted = format_dsl(src, &FormatOptions::default()).expect("formats");
        let reformatted = format_dsl(&formatted, &FormatOptions::default()).expect("reformats");
        assert_eq!(formatted, reformatted, "formatter must be idempotent");
        assert_eq!(
            parse_dsl(&formatted).expect("formatted parses"),
            desc,
            "formatter must preserve Description identically"
        );
    }

    #[test]
    fn commands_survive_format_and_reparse_to_the_exact_byte() {
        let cases = [
            "echo hi",
            "echo a \\",
            "echo 'with # hash'  # shell comment",
            "[ -f foo ] && echo yes",
            "for x in a b; do\n  echo \"$x\"\ndone",
            "line1\n\nline3\n\tindented-with-tab",
            "  leading spaces",
            "\tleading tab",
            "trailing space ",
            "trailing tab\t",
            "\nleading newline",
            "trailing newline\n",
            "middle\n   \nspaces-only-line",
            "bell\u{0007}char",
            "echo {{param}} {{{{literal}}",
            "echo \"quoted\" 'single' \\back",
        ];

        for raw in cases {
            let escaped = fmt::fmt_string(raw);
            let src = format!("step probe [./a]:\n  run = [{escaped}]\n");
            let formatted = format_dsl(&src, &FormatOptions::default())
                .unwrap_or_else(|e| panic!("failed formatting {raw:?}: {e:?}"));
            let second = format_dsl(&formatted, &FormatOptions::default())
                .unwrap_or_else(|e| panic!("failed re-formatting {raw:?}: {e:?}"));
            assert_eq!(
                formatted, second,
                "not idempotent for {raw:?}:\n{formatted}"
            );
            let parsed = parse_dsl(&formatted)
                .unwrap_or_else(|e| panic!("failed re-parsing {raw:?}:\n{formatted}\n{e:?}"));
            assert_eq!(
                parsed.steps["probe"].run,
                vec![raw.to_owned()],
                "byte mismatch for {raw:?}:\n{formatted}"
            );
            if fmt::can_write_as_shell(raw) {
                assert!(
                    !formatted.contains("run ="),
                    "representable command {raw:?} should convert to $ / $: :\n{formatted}"
                );
            } else {
                assert!(
                    formatted.contains("run ="),
                    "non-representable command {raw:?} must stay in run = [...] :\n{formatted}"
                );
            }
        }
    }

    #[test]
    fn formatter_preserves_comments_width_wraps_and_is_layout_independent() {
        let messy_4space = "\
# file header comment
step   docs   [
    # leading pattern comment
    ./guides/**,  # inline guide
    ./reference/**,
    ./samples/**/*.txt,
    ./notes/released/**,
    not ./notes/released/drafts/**,
    # trailing list comment
]   <(build)>   (lints):  # header comment
    # body comment
    meta:
        pool = \"std\"
    run = [\"echo ok\"]
    # trailing inside docs

# comment before second step
step  build  [./src/**]:
    $:  # script comment
        echo one
        echo two
# trailing file comment
";

        let canon = format_dsl(messy_4space, &FormatOptions::default()).expect("formats");
        assert_eq!(
            format_dsl(&canon, &FormatOptions::default()).expect("idempotent"),
            canon
        );
        // Check all comments survived in exact order.
        let expected_comments = [
            "# file header comment",
            "# leading pattern comment",
            "# inline guide",
            "# trailing list comment",
            "# header comment",
            "# body comment",
            "# trailing inside docs",
            "# comment before second step",
            "# script comment",
            "# trailing file comment",
        ];
        let mut cursor = 0usize;
        for c in expected_comments {
            let rel = canon[cursor..]
                .find(c)
                .unwrap_or_else(|| panic!("missing comment `{c}` in:\n{canon}"));
            cursor += rel + c.len();
        }
        // `meta:` without interior comments collapses to inline `meta = { pool = "std" }`.
        assert!(canon.contains("  meta = { pool = \"std\" }\n"), "{canon}");
        // `run = ["echo ok"]` converts to `$ echo ok`.
        assert!(canon.contains("  $ echo ok\n"), "{canon}");
        // 4-space indent normalizes to 2 spaces (and `--indent 4` works too).
        let indent4 = format_dsl(&canon, &FormatOptions::new().indent(4)).expect("indent 4");
        assert!(
            indent4.contains("    meta = { pool = \"std\" }\n"),
            "{indent4}"
        );
        assert_eq!(
            format_dsl(&indent4, &FormatOptions::default()).expect("back to 2"),
            canon
        );
    }

    #[test]
    fn refuses_common_slips_with_exact_locations_and_fixes() {
        let cases: &[(&str, usize, usize, &str)] = &[
            (
                "step p [./x]:\n  $ [ -f foo ]\n",
                2,
                7,
                "no-shell argv list",
            ),
            ("step p [\"src/**\"]:\n  $ true\n", 1, 9, "./src/**"),
            ("step p [\"!docs/**\"]:\n  $ true\n", 1, 9, "not ./docs/**"),
            ("step p [@notes]:\n  $ true\n", 1, 9, "bare name `notes`"),
            ("step p [src/**]:\n  $ true\n", 1, 9, "./src/**"),
            ("step p [README.md]:\n  $ true\n", 1, 9, "./README.md"),
            (
                "step p [./x] ~(a):\n  $ true\n",
                1,
                14,
                "`~(...)` is not used",
            ),
            (
                "step p [./x] < (a):\n  $ true\n",
                1,
                14,
                "immediately after `<`",
            ),
            ("step p [./x] (a) >:\n  $ true\n", 1, 18, "unexpected `>`"),
            ("step p [./x] (a) <(b)>:\n  $ true\n", 1, 18, "out of order"),
            ("step p [./x]:\n  needs = [a]\n", 2, 3, "not a body field"),
            (
                "step p [./x]:\n  timeout = \"10m\"\n",
                2,
                13,
                "written bare: `timeout = 10m`",
            ),
            (
                "step p [./x]:\n  retries = \"0\"\n",
                2,
                13,
                "written bare: `retries = 0`",
            ),
            (
                "step p [./x]:\n  allow_failure = \"true\"\n",
                2,
                19,
                "written bare",
            ),
            ("step p [./x]:\n  dir = \"api\"\n", 2, 9, "dir = ./api"),
            (
                "step p [./x]:\n  dir = ../up\n",
                2,
                9,
                "repository-relative",
            ),
            (
                "step p [./x]:\n  guard:\n    skip_on = [\"exit:1\"]\n    $ true\n  $ true\n",
                3,
                16,
                "write `exit 1`",
            ),
            (
                "step p [./x]:\n  each:\n    format = json-list\n    $ true\n  $ true\n",
                2,
                3,
                "renamed to `foreach`",
            ),
            (
                "step p [./x]:\n  exec = [\"true\"]\n",
                2,
                3,
                "$ [\"prog\", \"arg\"]",
            ),
            (
                "step p [./x]:\n  $\n    echo hi\n",
                2,
                3,
                "or `$:` for a multi-line",
            ),
            (
                "step p [./x]:\n  $ echo a\n    echo b\n",
                3,
                5,
                "start a multi-line",
            ),
            ("step p [./x]:\n  env = {}\n", 2, 9, "empty map `{}`"),
            ("step p [./x]:\n\t$ true\n", 2, 1, "tabs are not allowed"),
            ("step p [./x]:\r\n  $ true\n", 1, 14, "carriage return"),
            (
                "step p [./x]:\n  $ echo hi \n",
                2,
                12,
                "trailing whitespace",
            ),
            (
                "step p [./x]:\n  $ true\nstep p [./y]:\n  $ true\n",
                3,
                6,
                "duplicate step `p`",
            ),
            ("step p [./x\n  $ true\n", 1, 8, "unclosed `[`"),
        ];

        for &(src, line, col, needle) in cases {
            let errs = parse_dsl(src).expect_err(&format!("expected error for:\n{src}"));
            assert!(
                errs.iter()
                    .any(|e| e.line == line && e.column == col && e.message.contains(needle)),
                "expected {line}:{col} containing `{needle}` for:\n{src}\ngot: {errs:?}"
            );
        }
    }

    #[cfg(feature = "command")]
    #[test]
    fn cimple_format_integrates_with_clic_multi_file_layering() {
        use clic::tree::Origin;
        use clic::{ConfigFormat, FormatRegistry};
        use std::path::PathBuf;

        let base_origin = Origin::file("ci.cimple", PathBuf::from("."), String::new());
        let base_text = "\
step build [./src/**]:
  retries = 2
  $ echo build

step test <(build)>:
  $ echo test
";
        let table = CimpleFormat
            .parse(&base_origin, base_text)
            .expect("parses into clic Table");
        assert!(table.contains_key("step"));

        // Partial override file omits commands and clears `needs` with `<()>`.
        let override_origin = Origin::file("local.cimple", PathBuf::from("."), String::new());
        let override_text = "\
fail_fast = true
step test <()>:
  retries = 0
";
        let ov_table = CimpleFormat
            .parse(&override_origin, override_text)
            .expect("partial override parses");
        assert!(ov_table.contains_key("fail_fast"));
        assert!(ov_table.contains_key("step"));

        // Registry recognizes `.cimple`.
        let mut reg = FormatRegistry::defaults();
        reg.register(Box::new(CimpleFormat));
        assert!(reg.for_extension("cimple").is_some());
    }

    #[test]
    fn template_matrix_parses_validates_and_formats_canonically() {
        let src = "\
template base params pkg with { runner = \"ubuntu\" } [./pkgs/{{pkg}}/**]:
  meta = { runner = \"{{runner}}\", pkg = \"{{pkg}}\" }
  $ echo {{pkg}} {{runner}}

template dual use base with { runner = \"{{runner}}\" }:
  matrix:
    axes:
      runner = { linux = \"ubuntu\", macos = \"macos\" }

step alpha use dual with { pkg = \"alpha\" }

step beta use dual with { pkg = \"beta\" } <(alpha)
";
        let formatted = format_dsl(src, &FormatOptions::default()).expect("format");
        assert_eq!(formatted, src);
        let desc = parse_dsl(&formatted).expect("parse");
        let steps = crate::Steps::from_description(desc).expect("validate");
        assert_eq!(
            steps.all().keys().cloned().collect::<Vec<_>>(),
            vec!["alpha-linux", "alpha-macos", "beta-linux", "beta-macos"]
        );
        assert_eq!(steps.all()["alpha-linux"].run, ["echo alpha ubuntu"]);
        assert_eq!(steps.all()["beta-macos"].meta["runner"], "macos");
        assert_eq!(
            steps.all()["beta-linux"].follows,
            ["alpha-linux", "alpha-macos"]
        );
    }
}
