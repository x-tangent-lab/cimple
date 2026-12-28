//! Lowers a parsed [`FileAst`] into either a standalone [`Description`] (pure
//! library, no `clic` dependency) or a [`clic::tree::Table`] with exact byte
//! provenance (behind the `command` feature).

use std::collections::BTreeMap;

use crate::steps::{
    Defaults, Description, FieldType, FinallyOn, FinallyStep, Foreach, ForeachFormat, Guard,
    Matrix, MatrixAxis, Step, Template,
};

use super::{
    AstFieldType, AstFinallyOn, AstForeachFormat, AxisValue, BodyItem, CommandsNode, ControlField,
    DeclKind, DslError, FileAst, ForeachBlock, ForeachItem, GuardBlock, GuardItem, MatrixBlock,
    MatrixSection, StepDecl, TopItem,
};

#[cfg(feature = "command")]
use super::{BracketList, MapNode, Span, TopOption, TopOptionKind, parse};

/// Lowers `ast` into a standalone [`Description`], validating any standalone
/// requirements (such as `foreach` requiring `format`).
pub(crate) fn lower_description(ast: &FileAst) -> Result<Description, Vec<DslError>> {
    let mut desc = Description::default();
    let mut errors = Vec::new();

    for item in &ast.items {
        match item {
            TopItem::Files { entries, .. } => {
                for entry in entries {
                    let rules = entry.files.items.iter().map(|i| i.value.lower()).collect();
                    desc.files.insert(entry.name.text.clone(), rules);
                }
            }
            TopItem::Groups { entries, .. } => {
                for entry in entries {
                    let members = entry
                        .members
                        .items
                        .iter()
                        .map(|i| i.value.lower())
                        .collect();
                    desc.groups.insert(entry.name.text.clone(), members);
                }
            }
            TopItem::Defaults { fields, .. } => {
                apply_controls_to_defaults(&mut desc.defaults, fields);
            }
            TopItem::Option(_) => {
                // Top-level CLI options (`base`, `jobs`, etc.) are syntax-checked
                // by the parser and ignored when building a pure `Description`.
            }
            TopItem::Decl(decl) => match decl.kind {
                DeclKind::Template => {
                    let tmpl = lower_template(decl, &mut errors);
                    desc.templates.insert(decl.name.text.clone(), tmpl);
                }
                DeclKind::Step => {
                    let step = lower_step(decl, &mut errors);
                    desc.steps.insert(decl.name.text.clone(), step);
                }
                DeclKind::Finally => {
                    let fin = lower_finally(decl, &mut errors);
                    desc.finally.insert(decl.name.text.clone(), fin);
                }
            },
        }
    }

    if errors.is_empty() {
        Ok(desc)
    } else {
        Err(errors)
    }
}

fn apply_controls_to_defaults(defaults: &mut Defaults, fields: &[ControlField]) {
    for field in fields {
        match field {
            ControlField::Dir { value, .. } => defaults.dir = Some(value.normalize_dir()),
            ControlField::Timeout { value, .. } => defaults.timeout = Some(value.text.clone()),
            ControlField::Retries { value, .. } => defaults.retries = Some(*value),
            ControlField::Env { map, .. } => {
                for entry in &map.entries {
                    defaults
                        .env
                        .insert(entry.key.text.clone(), entry.value.clone());
                }
            }
            ControlField::Meta { map, .. } => {
                for entry in &map.entries {
                    defaults
                        .meta
                        .insert(entry.key.text.clone(), entry.value.clone());
                }
            }
        }
    }
}

fn lower_step(decl: &StepDecl, errors: &mut Vec<DslError>) -> Step {
    let mut step = Step {
        use_templates: decl.use_templates.iter().map(|s| s.text.clone()).collect(),
        with: decl
            .with
            .as_ref()
            .map(|m| {
                m.entries
                    .iter()
                    .map(|e| (e.key.text.clone(), e.value.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        files: decl
            .files
            .as_ref()
            .map(|list| list.items.iter().map(|i| i.value.lower()).collect()),
        needs: lower_dep_list(decl.needs.as_ref()),
        follows: lower_dep_list(decl.follows.as_ref()),
        pulls: lower_dep_list(decl.pulls.as_ref()),
        after: lower_dep_list(decl.after.as_ref()),
        ..Step::default()
    };

    if let Some(body) = &decl.body {
        for item in body {
            match item {
                BodyItem::Control(ctrl) => match ctrl {
                    ControlField::Dir { value, .. } => step.dir = Some(value.normalize_dir()),
                    ControlField::Timeout { value, .. } => step.timeout = Some(value.text.clone()),
                    ControlField::Retries { value, .. } => step.retries = Some(*value),
                    ControlField::Env { map, .. } => {
                        for entry in &map.entries {
                            step.env.insert(entry.key.text.clone(), entry.value.clone());
                        }
                    }
                    ControlField::Meta { map, .. } => {
                        for entry in &map.entries {
                            step.meta
                                .insert(entry.key.text.clone(), entry.value.clone());
                        }
                    }
                },
                BodyItem::AllowFailure { value, .. } => step.allow_failure = Some(*value),
                BodyItem::Matrix(mb) => step.matrix = lower_matrix(mb),
                BodyItem::Guard(gb) => step.guard = Some(lower_guard(gb)),
                BodyItem::Foreach(fb) => {
                    if let Some(f) = lower_foreach(fb, errors) {
                        step.foreach = Some(f);
                    }
                }
                BodyItem::Commands(cmds) => apply_commands(cmds, &mut step.run, &mut step.exec),
            }
        }
    }
    step
}

fn lower_template(decl: &StepDecl, errors: &mut Vec<DslError>) -> Template {
    let step = lower_step(decl, errors);
    Template {
        use_templates: step.use_templates,
        params: decl.params.iter().map(|s| s.text.clone()).collect(),
        with: step.with,
        run: step.run,
        exec: step.exec,
        files: step.files,
        needs: step.needs,
        follows: step.follows,
        pulls: step.pulls,
        after: step.after,
        dir: step.dir,
        env: step.env,
        timeout: step.timeout,
        retries: step.retries,
        matrix: step.matrix,
        allow_failure: step.allow_failure,
        meta: step.meta,
        guard: step.guard,
        foreach: step.foreach,
    }
}

fn lower_finally(decl: &StepDecl, errors: &mut Vec<DslError>) -> FinallyStep {
    let on = match decl.on.map(|(v, _)| v) {
        Some(AstFinallyOn::Failure) => FinallyOn::Failure,
        Some(AstFinallyOn::Always) | None => FinallyOn::Always,
    };
    let step = lower_step(decl, errors);
    FinallyStep {
        on,
        use_templates: step.use_templates,
        with: step.with,
        run: step.run,
        exec: step.exec,
        files: step.files,
        needs: step.needs,
        follows: step.follows,
        pulls: step.pulls,
        after: step.after,
        dir: step.dir,
        env: step.env,
        timeout: step.timeout,
        retries: step.retries,
        matrix: step.matrix,
        allow_failure: step.allow_failure,
        meta: step.meta,
        guard: step.guard,
        foreach: step.foreach,
    }
}

fn lower_dep_list(list: Option<&super::BracketList<super::StepRef>>) -> Vec<String> {
    list.map(|l| l.items.iter().map(|i| i.value.lower()).collect())
        .unwrap_or_default()
}

fn apply_commands(cmds: &CommandsNode, run: &mut Vec<String>, exec: &mut Vec<String>) {
    match cmds {
        CommandsNode::Shell(shells) => {
            *run = shells.iter().map(|s| s.text.clone()).collect();
        }
        CommandsNode::Exec { args, .. } => {
            *exec = args.items.iter().map(|i| i.value.text.clone()).collect();
        }
        CommandsNode::RunList { cmds, .. } => {
            *run = cmds.items.iter().map(|i| i.value.text.clone()).collect();
        }
    }
}

fn lower_matrix(mb: &MatrixBlock) -> Matrix {
    let mut matrix = Matrix::default();
    for section in &mb.sections {
        match section {
            MatrixSection::Axes { entries, .. } => {
                for entry in entries {
                    let axis = match &entry.value {
                        AxisValue::List { items, .. } => MatrixAxis::Values(
                            items.items.iter().map(|i| i.value.text.clone()).collect(),
                        ),
                        AxisValue::Map(map) => MatrixAxis::Labeled(
                            map.entries
                                .iter()
                                .map(|e| (e.key.text.clone(), e.value.clone()))
                                .collect(),
                        ),
                    };
                    matrix.axes.insert(entry.name.text.clone(), axis);
                }
            }
            MatrixSection::Rows { entries, .. } => {
                for entry in entries {
                    let row: BTreeMap<String, String> = entry
                        .map
                        .entries
                        .iter()
                        .map(|e| (e.key.text.clone(), e.value.clone()))
                        .collect();
                    matrix.rows.insert(entry.name.text.clone(), row);
                }
            }
            MatrixSection::Exclude { entries, .. } => {
                for entry in entries {
                    let rule: BTreeMap<String, String> = entry
                        .map
                        .entries
                        .iter()
                        .map(|e| (e.key.text.clone(), e.value.text.clone()))
                        .collect();
                    matrix.exclude.insert(entry.name.text.clone(), rule);
                }
            }
        }
    }
    matrix
}

fn lower_guard(gb: &GuardBlock) -> Guard {
    let mut guard = Guard {
        files: gb
            .files
            .as_ref()
            .map(|l| l.items.iter().map(|i| i.value.lower()).collect())
            .unwrap_or_default(),
        ..Guard::default()
    };
    for item in &gb.items {
        match item {
            GuardItem::Timeout { value, .. } => guard.timeout = Some(value.text.clone()),
            GuardItem::SkipOn { rules, .. } => {
                guard.skip_on = rules.items.iter().map(|i| i.value.lower()).collect();
            }
            GuardItem::Commands(cmds) => apply_commands(cmds, &mut guard.run, &mut guard.exec),
        }
    }
    guard
}

fn lower_foreach(fb: &ForeachBlock, errors: &mut Vec<DslError>) -> Option<Foreach> {
    let mut format: Option<ForeachFormat> = None;
    let mut item: Option<String> = None;
    let mut fields: BTreeMap<String, FieldType> = BTreeMap::new();
    let mut timeout: Option<String> = None;
    let mut run = Vec::new();
    let mut exec = Vec::new();

    for entry in &fb.items {
        match entry {
            ForeachItem::Format { value, .. } => {
                format = Some(match value {
                    AstForeachFormat::JsonList => ForeachFormat::JsonList,
                    AstForeachFormat::JsonRecords => ForeachFormat::JsonRecords,
                });
            }
            ForeachItem::Item { value, .. } => item = Some(value.text.clone()),
            ForeachItem::Fields { map, .. } => {
                for e in &map.entries {
                    let ty = match e.value {
                        AstFieldType::Text => FieldType::Text,
                        AstFieldType::Number => FieldType::Number,
                    };
                    fields.insert(e.key.text.clone(), ty);
                }
            }
            ForeachItem::Timeout { value, .. } => timeout = Some(value.text.clone()),
            ForeachItem::Commands(cmds) => apply_commands(cmds, &mut run, &mut exec),
        }
    }

    let Some(format) = format else {
        errors.push(DslError::new(
            fb.span.line,
            fb.span.column,
            fb.span.start,
            "`foreach` is missing required `format = json-list` or `format = json-records`",
        ));
        return None;
    };

    Some(Foreach {
        run,
        exec,
        format,
        item,
        fields,
        timeout,
    })
}

// ---------------------------------------------------------------------------
// `clic::ConfigFormat` implementation (feature `command`)
// ---------------------------------------------------------------------------

#[cfg(feature = "command")]
use std::rc::Rc;

#[cfg(feature = "command")]
use clic::tree::{Entry, Node, Origin, Scalar, Table};
#[cfg(feature = "command")]
use clic::{ConfigFormat, Error as ClicError, ErrorKind, Issue};

/// Pluggable [`clic::ConfigFormat`] for `.cimple` files, allowing `-c` chains
/// to mix `.cimple`, `.toml`, and `.json` files seamlessly with exact file and
/// line provenance.
#[cfg(feature = "command")]
#[derive(Debug, Default, Clone, Copy)]
pub struct CimpleFormat;

#[cfg(feature = "command")]
impl ConfigFormat for CimpleFormat {
    fn extensions(&self) -> &[&str] {
        &["cimple"]
    }

    fn parse(&self, origin: &Rc<Origin>, text: &str) -> Result<Table, ClicError> {
        let ast = parse::parse_file(text).map_err(|errors| {
            let issues: Vec<Issue> = errors
                .into_iter()
                .map(|err| {
                    let mut issue = Issue::new(ErrorKind::Syntax, err.message)
                        .with_origin(format!("{}:{}:{}", origin.name(), err.line, err.column));
                    if let Some(line) = origin.line(err.offset) {
                        issue = issue.with_line(line);
                    }
                    issue
                })
                .collect();
            ClicError::from_issues(issues).expect("non-empty error list")
        })?;
        Ok(lower_clic_table(&ast, origin))
    }
}

#[cfg(feature = "command")]
fn lower_clic_table(ast: &FileAst, origin: &Rc<Origin>) -> Table {
    let mut root = Table::new();
    let mut templates = Table::new();
    let mut steps = Table::new();
    let mut finallies = Table::new();
    let mut templates_span: Option<Span> = None;
    let mut steps_span: Option<Span> = None;
    let mut finally_span: Option<Span> = None;

    for item in &ast.items {
        match item {
            TopItem::Files { entries, span, .. } => {
                let mut tbl = Table::new();
                for entry in entries {
                    let list = lower_str_list(&entry.files, |f| (f.lower(), f.span), origin);
                    tbl.insert(
                        entry.name.text.clone(),
                        entry_node(list, origin, entry.name.span),
                    );
                }
                root.insert(
                    "files".to_owned(),
                    entry_node(Node::Table(tbl), origin, *span),
                );
            }
            TopItem::Groups { entries, span, .. } => {
                let mut tbl = Table::new();
                for entry in entries {
                    let list = lower_str_list(&entry.members, |m| (m.lower(), m.span), origin);
                    tbl.insert(
                        entry.name.text.clone(),
                        entry_node(list, origin, entry.name.span),
                    );
                }
                root.insert(
                    "groups".to_owned(),
                    entry_node(Node::Table(tbl), origin, *span),
                );
            }
            TopItem::Defaults { fields, span, .. } => {
                let mut tbl = Table::new();
                lower_controls_into(&mut tbl, fields, origin);
                root.insert(
                    "defaults".to_owned(),
                    entry_node(Node::Table(tbl), origin, *span),
                );
            }
            TopItem::Option(opt) => {
                insert_top_option(&mut root, opt, origin);
            }
            TopItem::Decl(decl) => {
                let tbl = lower_decl_table(decl, origin);
                let entry = entry_node(Node::Table(tbl), origin, decl.span);
                match decl.kind {
                    DeclKind::Template => {
                        templates_span.get_or_insert(decl.span);
                        templates.insert(decl.name.text.clone(), entry);
                    }
                    DeclKind::Step => {
                        steps_span.get_or_insert(decl.span);
                        steps.insert(decl.name.text.clone(), entry);
                    }
                    DeclKind::Finally => {
                        finally_span.get_or_insert(decl.span);
                        finallies.insert(decl.name.text.clone(), entry);
                    }
                }
            }
        }
    }

    if let Some(sp) = templates_span {
        root.insert(
            "template".to_owned(),
            entry_node(Node::Table(templates), origin, sp),
        );
    }
    if let Some(sp) = steps_span {
        root.insert(
            "step".to_owned(),
            entry_node(Node::Table(steps), origin, sp),
        );
    }
    if let Some(sp) = finally_span {
        root.insert(
            "finally".to_owned(),
            entry_node(Node::Table(finallies), origin, sp),
        );
    }

    root
}

#[cfg(feature = "command")]
fn insert_top_option(root: &mut Table, opt: &TopOption, origin: &Rc<Origin>) {
    let (node, sp) = match &opt.value {
        TopOptionKind::Base(s) => (Node::Scalar(Scalar::String(s.text.clone())), s.span),
        TopOptionKind::Everything(b, sp)
        | TopOptionKind::FailFast(b, sp)
        | TopOptionKind::Stream(b, sp) => (Node::Scalar(Scalar::Bool(*b)), *sp),
        TopOptionKind::Jobs(n, sp) => (Node::Scalar(Scalar::Uint(u128::from(*n))), *sp),
        TopOptionKind::Only(list) => (
            lower_str_list(list, |m| (m.lower(), m.span), origin),
            list.span,
        ),
        TopOptionKind::Logs(p) | TopOptionKind::Results(p) => {
            (Node::Scalar(Scalar::String(p.normalize_fs_path())), p.span)
        }
    };
    root.insert(opt.key.to_owned(), entry_node(node, origin, sp));
}

#[cfg(feature = "command")]
fn lower_decl_table(decl: &StepDecl, origin: &Rc<Origin>) -> Table {
    let mut tbl = Table::new();
    if let Some((on, sp)) = decl.on {
        let val = match on {
            AstFinallyOn::Always => "always",
            AstFinallyOn::Failure => "failure",
        };
        tbl.insert(
            "on".to_owned(),
            entry_node(Node::Scalar(Scalar::String(val.to_owned())), origin, sp),
        );
    }
    if !decl.use_templates.is_empty() {
        let items = decl
            .use_templates
            .iter()
            .map(|s| entry_node(Node::Scalar(Scalar::String(s.text.clone())), origin, s.span))
            .collect();
        tbl.insert(
            "use".to_owned(),
            entry_node(Node::List(items), origin, decl.use_templates[0].span),
        );
    }
    if !decl.params.is_empty() {
        let items = decl
            .params
            .iter()
            .map(|s| entry_node(Node::Scalar(Scalar::String(s.text.clone())), origin, s.span))
            .collect();
        tbl.insert(
            "params".to_owned(),
            entry_node(Node::List(items), origin, decl.params[0].span),
        );
    }
    if let Some(with) = &decl.with {
        tbl.insert(
            "with".to_owned(),
            entry_node(
                Node::Table(lower_str_map(
                    with,
                    |k| k.text.as_str(),
                    |v| v.clone(),
                    origin,
                )),
                origin,
                with.span,
            ),
        );
    }
    if let Some(files) = &decl.files {
        tbl.insert(
            "files".to_owned(),
            entry_node(
                lower_str_list(files, |f| (f.lower(), f.span), origin),
                origin,
                files.span,
            ),
        );
    }
    for (key, maybe_list) in [
        ("needs", decl.needs.as_ref()),
        ("follows", decl.follows.as_ref()),
        ("pulls", decl.pulls.as_ref()),
        ("after", decl.after.as_ref()),
    ] {
        if let Some(list) = maybe_list {
            tbl.insert(
                key.to_owned(),
                entry_node(
                    lower_str_list(list, |r| (r.lower(), r.span), origin),
                    origin,
                    list.span,
                ),
            );
        }
    }

    if let Some(body) = &decl.body {
        for item in body {
            match item {
                BodyItem::Control(ctrl) => lower_control_into(&mut tbl, ctrl, origin),
                BodyItem::AllowFailure {
                    value, value_span, ..
                } => {
                    tbl.insert(
                        "allow_failure".to_owned(),
                        entry_node(Node::Scalar(Scalar::Bool(*value)), origin, *value_span),
                    );
                }
                BodyItem::Matrix(mb) => {
                    tbl.insert(
                        "matrix".to_owned(),
                        entry_node(Node::Table(lower_matrix_table(mb, origin)), origin, mb.span),
                    );
                }
                BodyItem::Guard(gb) => {
                    tbl.insert(
                        "guard".to_owned(),
                        entry_node(Node::Table(lower_guard_table(gb, origin)), origin, gb.span),
                    );
                }
                BodyItem::Foreach(fb) => {
                    tbl.insert(
                        "foreach".to_owned(),
                        entry_node(
                            Node::Table(lower_foreach_table(fb, origin)),
                            origin,
                            fb.span,
                        ),
                    );
                }
                BodyItem::Commands(cmds) => lower_commands_into(&mut tbl, cmds, origin),
            }
        }
    }

    tbl
}

#[cfg(feature = "command")]
fn lower_controls_into(tbl: &mut Table, fields: &[ControlField], origin: &Rc<Origin>) {
    for field in fields {
        lower_control_into(tbl, field, origin);
    }
}

#[cfg(feature = "command")]
fn lower_control_into(tbl: &mut Table, field: &ControlField, origin: &Rc<Origin>) {
    match field {
        ControlField::Dir { value, .. } => {
            tbl.insert(
                "dir".to_owned(),
                entry_node(
                    Node::Scalar(Scalar::String(value.normalize_dir())),
                    origin,
                    value.span,
                ),
            );
        }
        ControlField::Timeout { value, .. } => {
            tbl.insert(
                "timeout".to_owned(),
                entry_node(
                    Node::Scalar(Scalar::String(value.text.clone())),
                    origin,
                    value.span,
                ),
            );
        }
        ControlField::Retries {
            value, value_span, ..
        } => {
            tbl.insert(
                "retries".to_owned(),
                entry_node(
                    Node::Scalar(Scalar::Uint(u128::from(*value))),
                    origin,
                    *value_span,
                ),
            );
        }
        ControlField::Env { map, span, .. } => {
            tbl.insert(
                "env".to_owned(),
                entry_node(
                    Node::Table(lower_str_map(
                        map,
                        |k| k.text.as_str(),
                        |v| v.clone(),
                        origin,
                    )),
                    origin,
                    *span,
                ),
            );
        }
        ControlField::Meta { map, span, .. } => {
            tbl.insert(
                "meta".to_owned(),
                entry_node(
                    Node::Table(lower_str_map(
                        map,
                        |k| k.text.as_str(),
                        |v| v.clone(),
                        origin,
                    )),
                    origin,
                    *span,
                ),
            );
        }
    }
}

#[cfg(feature = "command")]
fn lower_commands_into(tbl: &mut Table, cmds: &CommandsNode, origin: &Rc<Origin>) {
    match cmds {
        CommandsNode::Shell(shells) => {
            let sp = shells.first().map_or(Span::ZERO, |s| s.span);
            let items = shells
                .iter()
                .map(|s| entry_node(Node::Scalar(Scalar::String(s.text.clone())), origin, s.span))
                .collect();
            tbl.insert("run".to_owned(), entry_node(Node::List(items), origin, sp));
        }
        CommandsNode::Exec { args, span, .. } => {
            tbl.insert(
                "exec".to_owned(),
                entry_node(
                    lower_str_list(args, |s| (s.text.clone(), s.span), origin),
                    origin,
                    *span,
                ),
            );
        }
        CommandsNode::RunList { cmds, span, .. } => {
            tbl.insert(
                "run".to_owned(),
                entry_node(
                    lower_str_list(cmds, |s| (s.text.clone(), s.span), origin),
                    origin,
                    *span,
                ),
            );
        }
    }
}

#[cfg(feature = "command")]
fn lower_matrix_table(mb: &MatrixBlock, origin: &Rc<Origin>) -> Table {
    let mut tbl = Table::new();
    for section in &mb.sections {
        match section {
            MatrixSection::Axes { entries, span, .. } => {
                let mut axes = Table::new();
                for entry in entries {
                    let node = match &entry.value {
                        AxisValue::List { items, .. } => {
                            lower_str_list(items, |s| (s.text.clone(), s.span), origin)
                        }
                        AxisValue::Map(map) => Node::Table(lower_str_map(
                            map,
                            |k| k.text.as_str(),
                            |v| v.clone(),
                            origin,
                        )),
                    };
                    axes.insert(
                        entry.name.text.clone(),
                        entry_node(node, origin, entry.name.span),
                    );
                }
                tbl.insert(
                    "axes".to_owned(),
                    entry_node(Node::Table(axes), origin, *span),
                );
            }
            MatrixSection::Rows { entries, span, .. } => {
                let mut rows = Table::new();
                for entry in entries {
                    let row = lower_str_map(&entry.map, |k| k.text.as_str(), |v| v.clone(), origin);
                    rows.insert(
                        entry.name.text.clone(),
                        entry_node(Node::Table(row), origin, entry.name.span),
                    );
                }
                tbl.insert(
                    "rows".to_owned(),
                    entry_node(Node::Table(rows), origin, *span),
                );
            }
            MatrixSection::Exclude { entries, span, .. } => {
                let mut excl = Table::new();
                for entry in entries {
                    let rule =
                        lower_str_map(&entry.map, |k| k.text.as_str(), |v| v.text.clone(), origin);
                    excl.insert(
                        entry.name.text.clone(),
                        entry_node(Node::Table(rule), origin, entry.name.span),
                    );
                }
                tbl.insert(
                    "exclude".to_owned(),
                    entry_node(Node::Table(excl), origin, *span),
                );
            }
        }
    }
    tbl
}

#[cfg(feature = "command")]
fn lower_guard_table(gb: &GuardBlock, origin: &Rc<Origin>) -> Table {
    let mut tbl = Table::new();
    if let Some(files) = &gb.files {
        tbl.insert(
            "files".to_owned(),
            entry_node(
                lower_str_list(files, |f| (f.lower(), f.span), origin),
                origin,
                files.span,
            ),
        );
    }
    for item in &gb.items {
        match item {
            GuardItem::Timeout { value, .. } => {
                tbl.insert(
                    "timeout".to_owned(),
                    entry_node(
                        Node::Scalar(Scalar::String(value.text.clone())),
                        origin,
                        value.span,
                    ),
                );
            }
            GuardItem::SkipOn { rules, .. } => {
                tbl.insert(
                    "skip_on".to_owned(),
                    entry_node(
                        lower_str_list(rules, |r| (r.lower(), r.span), origin),
                        origin,
                        rules.span,
                    ),
                );
            }
            GuardItem::Commands(cmds) => lower_commands_into(&mut tbl, cmds, origin),
        }
    }
    tbl
}

#[cfg(feature = "command")]
fn lower_foreach_table(fb: &ForeachBlock, origin: &Rc<Origin>) -> Table {
    let mut tbl = Table::new();
    for item in &fb.items {
        match item {
            ForeachItem::Format {
                value, value_span, ..
            } => {
                let text = match value {
                    AstForeachFormat::JsonList => "json-list",
                    AstForeachFormat::JsonRecords => "json-records",
                };
                tbl.insert(
                    "format".to_owned(),
                    entry_node(
                        Node::Scalar(Scalar::String(text.to_owned())),
                        origin,
                        *value_span,
                    ),
                );
            }
            ForeachItem::Item { value, .. } => {
                tbl.insert(
                    "item".to_owned(),
                    entry_node(
                        Node::Scalar(Scalar::String(value.text.clone())),
                        origin,
                        value.span,
                    ),
                );
            }
            ForeachItem::Fields { map, span, .. } => {
                let fields = lower_str_map(
                    map,
                    |k| k.text.as_str(),
                    |v| match v {
                        AstFieldType::Text => "text".to_owned(),
                        AstFieldType::Number => "number".to_owned(),
                    },
                    origin,
                );
                tbl.insert(
                    "fields".to_owned(),
                    entry_node(Node::Table(fields), origin, *span),
                );
            }
            ForeachItem::Timeout { value, .. } => {
                tbl.insert(
                    "timeout".to_owned(),
                    entry_node(
                        Node::Scalar(Scalar::String(value.text.clone())),
                        origin,
                        value.span,
                    ),
                );
            }
            ForeachItem::Commands(cmds) => lower_commands_into(&mut tbl, cmds, origin),
        }
    }
    tbl
}

#[cfg(feature = "command")]
fn entry_node(node: Node, origin: &Rc<Origin>, span: Span) -> Entry {
    Entry::new(node, Rc::clone(origin), Some(span.start))
}

#[cfg(feature = "command")]
fn lower_str_list<T>(
    list: &BracketList<T>,
    project: impl Fn(&T) -> (String, Span),
    origin: &Rc<Origin>,
) -> Node {
    Node::List(
        list.items
            .iter()
            .map(|item| {
                let (s, sp) = project(&item.value);
                entry_node(Node::Scalar(Scalar::String(s)), origin, sp)
            })
            .collect(),
    )
}

#[cfg(feature = "command")]
fn lower_str_map<K, V>(
    map: &MapNode<K, V>,
    key_str: impl Fn(&K) -> &str,
    val_str: impl Fn(&V) -> String,
    origin: &Rc<Origin>,
) -> Table {
    let mut tbl = Table::new();
    for entry in &map.entries {
        tbl.insert(
            key_str(&entry.key).to_owned(),
            entry_node(
                Node::Scalar(Scalar::String(val_str(&entry.value))),
                origin,
                entry.value_span,
            ),
        );
    }
    tbl
}
