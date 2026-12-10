//! Canonical comment-preserving formatter for `.cimple` files.

use std::fmt::Write as _;

use super::parse::is_bare_map_key;
use super::{
    AstFieldType, AstFinallyOn, AstForeachFormat, AxisValue, BodyItem, BracketList, CommandsNode,
    CommentLine, ControlField, FileAst, FileEntry, FileEntryKind, ForeachBlock, ForeachItem,
    FormatOptions, GuardBlock, GuardItem, MapKey, MapNode, MatrixBlock, MatrixSection, PathLiteral,
    ShellCmd, SkipRule, SkipRuleKind, StepDecl, StepRef, TopItem, TopOption, TopOptionKind, Trivia,
};

/// Formats `ast` canonically according to `options`, preserving comments,
/// entry order, and command text byte-for-byte.
pub(crate) fn format_file(ast: &FileAst, options: &FormatOptions) -> String {
    let mut f = Formatter::new(options);
    f.write_file(ast);
    f.finish()
}

struct Formatter {
    indent_width: usize,
    max_width: usize,
    out: String,
}

impl Formatter {
    fn new(options: &FormatOptions) -> Self {
        Self {
            indent_width: options.indent.max(1),
            max_width: options.width.max(20),
            out: String::new(),
        }
    }

    fn finish(mut self) -> String {
        while self.out.ends_with("\n\n") {
            self.out.pop();
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        self.out
    }

    fn pad(&self, depth: usize) -> String {
        " ".repeat(depth * self.indent_width)
    }

    fn push_blank_if_needed(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }

    fn write_trivia(&mut self, trivia: &Trivia, depth: usize, is_first: bool, force_blank: bool) {
        let indent = self.pad(depth);
        let want_blank = !is_first
            && (force_blank
                || trivia
                    .leading
                    .first()
                    .map_or(trivia.blank_before, |c| c.blank_before));
        if want_blank {
            self.push_blank_if_needed();
        }
        for (idx, comment) in trivia.leading.iter().enumerate() {
            if idx > 0 && comment.blank_before {
                self.push_blank_if_needed();
            }
            let _ = writeln!(self.out, "{indent}{}", comment.text);
        }
        if !trivia.leading.is_empty() && trivia.blank_before {
            self.push_blank_if_needed();
        }
    }

    fn write_trailing_comments(&mut self, comments: &[CommentLine], depth: usize) {
        let indent = self.pad(depth);
        for comment in comments {
            if comment.blank_before {
                self.push_blank_if_needed();
            }
            let _ = writeln!(self.out, "{indent}{}", comment.text);
        }
    }

    fn write_inline_comment(&mut self, comment: Option<&str>) {
        if let Some(c) = comment {
            self.out.push_str("  ");
            self.out.push_str(c);
        }
    }

    fn write_file(&mut self, ast: &FileAst) {
        let mut prev_had_block = false;
        for (idx, item) in ast.items.iter().enumerate() {
            let has_block = top_item_has_block(item);
            let force_blank = idx > 0 && (prev_had_block || has_block);
            self.write_top_item(item, idx == 0, force_blank);
            prev_had_block = has_block;
        }
        self.write_trailing_comments(&ast.trailing_comments, 0);
    }

    fn write_top_item(&mut self, item: &TopItem, is_first: bool, force_blank: bool) {
        match item {
            TopItem::Files {
                trivia,
                header_comment,
                entries,
                trailing_comments,
                ..
            } => {
                self.write_trivia(trivia, 0, is_first, force_blank);
                self.out.push_str("files:");
                self.write_inline_comment(header_comment.as_deref());
                self.out.push('\n');
                for (i, entry) in entries.iter().enumerate() {
                    self.write_trivia(&entry.trivia, 1, i == 0, false);
                    let prefix = format!("{}{} = ", self.pad(1), entry.name.text);
                    self.write_bracket_list(
                        &prefix,
                        ("[", "]"),
                        &entry.files,
                        1,
                        fmt_file_entry,
                        entry.trailing_comment.as_deref(),
                    );
                }
                self.write_trailing_comments(trailing_comments, 1);
            }
            TopItem::Groups {
                trivia,
                header_comment,
                entries,
                trailing_comments,
                ..
            } => {
                self.write_trivia(trivia, 0, is_first, force_blank);
                self.out.push_str("groups:");
                self.write_inline_comment(header_comment.as_deref());
                self.out.push('\n');
                for (i, entry) in entries.iter().enumerate() {
                    self.write_trivia(&entry.trivia, 1, i == 0, false);
                    let prefix = format!("{}{} = ", self.pad(1), entry.name.text);
                    self.write_bracket_list(
                        &prefix,
                        ("[", "]"),
                        &entry.members,
                        1,
                        fmt_step_ref,
                        entry.trailing_comment.as_deref(),
                    );
                }
                self.write_trailing_comments(trailing_comments, 1);
            }
            TopItem::Defaults {
                trivia,
                header_comment,
                fields,
                trailing_comments,
                ..
            } => {
                self.write_trivia(trivia, 0, is_first, force_blank);
                self.out.push_str("defaults:");
                self.write_inline_comment(header_comment.as_deref());
                self.out.push('\n');
                for (i, field) in fields.iter().enumerate() {
                    self.write_control_field(field, 1, i == 0);
                }
                self.write_trailing_comments(trailing_comments, 1);
            }
            TopItem::Option(opt) => {
                self.write_top_option(opt, is_first, force_blank);
            }
            TopItem::Decl(decl) => {
                self.write_decl(decl, is_first, force_blank);
            }
        }
    }

    fn write_top_option(&mut self, opt: &TopOption, is_first: bool, force_blank: bool) {
        self.write_trivia(&opt.trivia, 0, is_first, force_blank);
        match &opt.value {
            TopOptionKind::Base(s) => {
                let _ = write!(self.out, "base = {}", fmt_string(&s.text));
                self.write_inline_comment(opt.trailing_comment.as_deref());
                self.out.push('\n');
            }
            TopOptionKind::Everything(b, _)
            | TopOptionKind::FailFast(b, _)
            | TopOptionKind::Stream(b, _) => {
                let _ = write!(self.out, "{} = {b}", opt.key);
                self.write_inline_comment(opt.trailing_comment.as_deref());
                self.out.push('\n');
            }
            TopOptionKind::Jobs(n, _) => {
                let _ = write!(self.out, "jobs = {n}");
                self.write_inline_comment(opt.trailing_comment.as_deref());
                self.out.push('\n');
            }
            TopOptionKind::Logs(p) | TopOptionKind::Results(p) => {
                let _ = write!(self.out, "{} = {}", opt.key, fmt_path(p));
                self.write_inline_comment(opt.trailing_comment.as_deref());
                self.out.push('\n');
            }
            TopOptionKind::Only(list) => {
                self.write_bracket_list(
                    "only = ",
                    ("[", "]"),
                    list,
                    0,
                    fmt_step_ref,
                    opt.trailing_comment.as_deref(),
                );
            }
        }
    }

    fn write_decl(&mut self, decl: &StepDecl, is_first: bool, force_blank: bool) {
        self.write_trivia(&decl.trivia, 0, is_first, force_blank);

        // Build header parts, deciding which bracketed groups must wrap.
        let mut head = format!("{} {}", decl.kind.keyword(), decl.name.text);
        if let Some((on, _)) = decl.on {
            head.push_str(match on {
                AstFinallyOn::Always => " on always",
                AstFinallyOn::Failure => " on failure",
            });
        }
        if !decl.use_templates.is_empty() {
            head.push_str(" use ");
            for (i, t) in decl.use_templates.iter().enumerate() {
                if i > 0 {
                    head.push_str(", ");
                }
                head.push_str(&t.text);
            }
        }
        if !decl.params.is_empty() {
            head.push_str(" params ");
            for (i, p) in decl.params.iter().enumerate() {
                if i > 0 {
                    head.push_str(", ");
                }
                head.push_str(&p.text);
            }
        }

        // Collect optional bracketed clauses for smart width wrapping.
        let mut clauses: Vec<Clause> = Vec::new();
        if let Some(with) = &decl.with {
            let single = self.fmt_inline_map_single(with, |k| k.text.clone(), |v| fmt_string(v));
            let multi = self.fmt_inline_map_multi(with, 0, |k| k.text.clone(), |v| fmt_string(v));
            clauses.push(Clause {
                prefix: " with ",
                single,
                multi,
                breakable: !with.entries.is_empty(),
                wrapped: with.has_interior_comments(),
            });
        }
        if let Some(files) = &decl.files {
            let single = fmt_list_single("[", "]", files, fmt_file_entry);
            let multi = self.fmt_list_multi("[", "]", files, 0, fmt_file_entry);
            clauses.push(Clause {
                prefix: " ",
                single,
                multi,
                breakable: !files.items.is_empty(),
                wrapped: files.has_comments(),
            });
        }
        for (open, close, maybe) in [
            ("<(", ")>", decl.needs.as_ref()),
            ("<(", ")", decl.follows.as_ref()),
            ("(", ")>", decl.pulls.as_ref()),
            ("(", ")", decl.after.as_ref()),
        ] {
            if let Some(list) = maybe {
                let single = fmt_list_single(open, close, list, fmt_step_ref);
                let multi = self.fmt_list_multi(open, close, list, 0, fmt_step_ref);
                clauses.push(Clause {
                    prefix: " ",
                    single,
                    multi,
                    breakable: !list.items.is_empty(),
                    wrapped: list.has_comments(),
                });
            }
        }

        let suffix_len = usize::from(decl.body.is_some())
            + decl
                .header_comment
                .as_ref()
                .map_or(0, |c| 2 + c.chars().count());

        // Greedily wrap longest non-wrapped breakable clause while any physical
        // line in the header exceeds `max_width`.
        loop {
            let candidate = render_header(&head, &clauses, decl.body.is_some());
            let max_line = candidate
                .split('\n')
                .enumerate()
                .map(|(idx, line)| {
                    let extra = if idx == candidate.matches('\n').count() {
                        suffix_len.saturating_sub(usize::from(decl.body.is_some()))
                    } else {
                        0
                    };
                    line.chars().count() + extra
                })
                .max()
                .unwrap_or(0);
            if max_line <= self.max_width {
                break;
            }
            let longest = clauses
                .iter()
                .enumerate()
                .filter(|(_, c)| c.breakable && !c.wrapped)
                .max_by_key(|(_, c)| c.single.chars().count())
                .map(|(i, _)| i);
            let Some(idx) = longest else {
                break;
            };
            clauses[idx].wrapped = true;
        }

        let header = render_header(&head, &clauses, decl.body.is_some());
        self.out.push_str(&header);
        self.write_inline_comment(decl.header_comment.as_deref());
        self.out.push('\n');

        if let Some(body) = &decl.body {
            for (i, item) in body.iter().enumerate() {
                self.write_body_item(item, 1, i == 0);
            }
            self.write_trailing_comments(&decl.trailing_comments, 1);
        }
    }

    fn write_body_item(&mut self, item: &BodyItem, depth: usize, is_first: bool) {
        match item {
            BodyItem::Control(ctrl) => self.write_control_field(ctrl, depth, is_first),
            BodyItem::AllowFailure {
                trivia,
                value,
                trailing_comment,
                ..
            } => {
                self.write_trivia(trivia, depth, is_first, false);
                let _ = write!(self.out, "{}allow_failure = {value}", self.pad(depth));
                self.write_inline_comment(trailing_comment.as_deref());
                self.out.push('\n');
            }
            BodyItem::Matrix(mb) => self.write_matrix_block(mb, depth, is_first),
            BodyItem::Guard(gb) => self.write_guard_block(gb, depth, is_first),
            BodyItem::Foreach(fb) => self.write_foreach_block(fb, depth, is_first),
            BodyItem::Commands(cmds) => self.write_commands(cmds, depth, is_first),
        }
    }

    fn write_control_field(&mut self, field: &ControlField, depth: usize, is_first: bool) {
        let indent = self.pad(depth);
        match field {
            ControlField::Dir {
                trivia,
                value,
                trailing_comment,
                ..
            } => {
                self.write_trivia(trivia, depth, is_first, false);
                let _ = write!(self.out, "{indent}dir = {}", fmt_path(value));
                self.write_inline_comment(trailing_comment.as_deref());
                self.out.push('\n');
            }
            ControlField::Timeout {
                trivia,
                value,
                trailing_comment,
                ..
            } => {
                self.write_trivia(trivia, depth, is_first, false);
                let _ = write!(self.out, "{indent}timeout = {}", value.text);
                self.write_inline_comment(trailing_comment.as_deref());
                self.out.push('\n');
            }
            ControlField::Retries {
                trivia,
                value,
                trailing_comment,
                ..
            } => {
                self.write_trivia(trivia, depth, is_first, false);
                let _ = write!(self.out, "{indent}retries = {value}");
                self.write_inline_comment(trailing_comment.as_deref());
                self.out.push('\n');
            }
            ControlField::Env { trivia, map, .. } => {
                self.write_trivia(trivia, depth, is_first, false);
                self.write_map_field("env", map, depth, fmt_map_key, |v| fmt_string(v));
            }
            ControlField::Meta { trivia, map, .. } => {
                self.write_trivia(trivia, depth, is_first, false);
                self.write_map_field("meta", map, depth, fmt_map_key, |v| fmt_string(v));
            }
        }
    }

    fn write_matrix_block(&mut self, mb: &MatrixBlock, depth: usize, is_first: bool) {
        self.write_trivia(&mb.trivia, depth, is_first, false);
        let _ = write!(self.out, "{}matrix:", self.pad(depth));
        self.write_inline_comment(mb.header_comment.as_deref());
        self.out.push('\n');
        for (i, sec) in mb.sections.iter().enumerate() {
            match sec {
                MatrixSection::Axes {
                    trivia,
                    header_comment,
                    entries,
                    trailing_comments,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}axes:", self.pad(depth + 1));
                    self.write_inline_comment(header_comment.as_deref());
                    self.out.push('\n');
                    for (j, entry) in entries.iter().enumerate() {
                        self.write_trivia(&entry.trivia, depth + 2, j == 0, false);
                        match &entry.value {
                            AxisValue::List {
                                items,
                                trailing_comment,
                            } => {
                                let prefix =
                                    format!("{}{} = ", self.pad(depth + 2), entry.name.text);
                                self.write_bracket_list(
                                    &prefix,
                                    ("[", "]"),
                                    items,
                                    depth + 2,
                                    |s| s.text.clone(),
                                    trailing_comment.as_deref(),
                                );
                            }
                            AxisValue::Map(map) => {
                                self.write_map_field(
                                    &entry.name.text,
                                    map,
                                    depth + 2,
                                    |k| k.text.clone(),
                                    |v| fmt_string(v),
                                );
                            }
                        }
                    }
                    self.write_trailing_comments(trailing_comments, depth + 2);
                }
                MatrixSection::Rows {
                    trivia,
                    header_comment,
                    entries,
                    trailing_comments,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}rows:", self.pad(depth + 1));
                    self.write_inline_comment(header_comment.as_deref());
                    self.out.push('\n');
                    for (j, entry) in entries.iter().enumerate() {
                        self.write_trivia(&entry.trivia, depth + 2, j == 0, false);
                        self.write_map_field(
                            &entry.name.text,
                            &entry.map,
                            depth + 2,
                            |k| k.text.clone(),
                            |v| fmt_string(v),
                        );
                    }
                    self.write_trailing_comments(trailing_comments, depth + 2);
                }
                MatrixSection::Exclude {
                    trivia,
                    header_comment,
                    entries,
                    trailing_comments,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}exclude:", self.pad(depth + 1));
                    self.write_inline_comment(header_comment.as_deref());
                    self.out.push('\n');
                    for (j, entry) in entries.iter().enumerate() {
                        self.write_trivia(&entry.trivia, depth + 2, j == 0, false);
                        self.write_map_field(
                            &entry.name.text,
                            &entry.map,
                            depth + 2,
                            |k| k.text.clone(),
                            |v| v.text.clone(),
                        );
                    }
                    self.write_trailing_comments(trailing_comments, depth + 2);
                }
            }
        }
        self.write_trailing_comments(&mb.trailing_comments, depth + 1);
    }

    fn write_guard_block(&mut self, gb: &GuardBlock, depth: usize, is_first: bool) {
        self.write_trivia(&gb.trivia, depth, is_first, false);
        let indent = self.pad(depth);
        if let Some(files) = &gb.files {
            let prefix = format!("{indent}guard ");
            let single = fmt_list_single("[", "]", files, fmt_file_entry);
            let comment_len = gb
                .header_comment
                .as_ref()
                .map_or(0, |c| 2 + c.chars().count());
            if !files.has_comments()
                && prefix.chars().count() + single.chars().count() + 1 + comment_len
                    <= self.max_width
            {
                let _ = write!(self.out, "{prefix}{single}:");
            } else {
                let multi = self.fmt_list_multi("[", "]", files, depth, fmt_file_entry);
                let _ = write!(self.out, "{prefix}{multi}:");
            }
        } else {
            let _ = write!(self.out, "{indent}guard:");
        }
        self.write_inline_comment(gb.header_comment.as_deref());
        self.out.push('\n');

        for (i, item) in gb.items.iter().enumerate() {
            match item {
                GuardItem::Timeout {
                    trivia,
                    value,
                    trailing_comment,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}timeout = {}", self.pad(depth + 1), value.text);
                    self.write_inline_comment(trailing_comment.as_deref());
                    self.out.push('\n');
                }
                GuardItem::SkipOn {
                    trivia,
                    rules,
                    trailing_comment,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let prefix = format!("{}skip_on = ", self.pad(depth + 1));
                    self.write_bracket_list(
                        &prefix,
                        ("[", "]"),
                        rules,
                        depth + 1,
                        fmt_skip_rule,
                        trailing_comment.as_deref(),
                    );
                }
                GuardItem::Commands(cmds) => self.write_commands(cmds, depth + 1, i == 0),
            }
        }
        self.write_trailing_comments(&gb.trailing_comments, depth + 1);
    }

    fn write_foreach_block(&mut self, fb: &ForeachBlock, depth: usize, is_first: bool) {
        self.write_trivia(&fb.trivia, depth, is_first, false);
        let _ = write!(self.out, "{}foreach:", self.pad(depth));
        self.write_inline_comment(fb.header_comment.as_deref());
        self.out.push('\n');

        for (i, item) in fb.items.iter().enumerate() {
            match item {
                ForeachItem::Format {
                    trivia,
                    value,
                    trailing_comment,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let text = match value {
                        AstForeachFormat::JsonList => "json-list",
                        AstForeachFormat::JsonRecords => "json-records",
                    };
                    let _ = write!(self.out, "{}format = {text}", self.pad(depth + 1));
                    self.write_inline_comment(trailing_comment.as_deref());
                    self.out.push('\n');
                }
                ForeachItem::Item {
                    trivia,
                    value,
                    trailing_comment,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}item = {}", self.pad(depth + 1), value.text);
                    self.write_inline_comment(trailing_comment.as_deref());
                    self.out.push('\n');
                }
                ForeachItem::Fields { trivia, map, .. } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    self.write_map_field(
                        "fields",
                        map,
                        depth + 1,
                        |k| k.text.clone(),
                        |v| match v {
                            AstFieldType::Text => "text".to_owned(),
                            AstFieldType::Number => "number".to_owned(),
                        },
                    );
                }
                ForeachItem::Timeout {
                    trivia,
                    value,
                    trailing_comment,
                    ..
                } => {
                    self.write_trivia(trivia, depth + 1, i == 0, false);
                    let _ = write!(self.out, "{}timeout = {}", self.pad(depth + 1), value.text);
                    self.write_inline_comment(trailing_comment.as_deref());
                    self.out.push('\n');
                }
                ForeachItem::Commands(cmds) => self.write_commands(cmds, depth + 1, i == 0),
            }
        }
        self.write_trailing_comments(&fb.trailing_comments, depth + 1);
    }

    fn write_commands(&mut self, cmds: &CommandsNode, depth: usize, is_first: bool) {
        match cmds {
            CommandsNode::Shell(shells) => {
                for (i, cmd) in shells.iter().enumerate() {
                    self.write_shell_cmd(cmd, depth, is_first && i == 0);
                }
            }
            CommandsNode::Exec {
                trivia,
                args,
                trailing_comment,
                ..
            } => {
                self.write_trivia(trivia, depth, is_first, false);
                let prefix = format!("{}$ ", self.pad(depth));
                self.write_bracket_list(
                    &prefix,
                    ("[", "]"),
                    args,
                    depth,
                    |s| fmt_string(&s.text),
                    trailing_comment.as_deref(),
                );
            }
            CommandsNode::RunList {
                trivia,
                cmds,
                trailing_comment,
                ..
            } => {
                // Convert `run = [...]` into `$` / `$:` lines whenever every entry
                // has a lossless visible spelling and no comments would be lost.
                let convertible = !cmds.items.is_empty()
                    && !cmds.has_comments()
                    && trailing_comment.is_none()
                    && cmds
                        .items
                        .iter()
                        .all(|item| can_write_as_shell(&item.value.text));
                if convertible {
                    for (i, item) in cmds.items.iter().enumerate() {
                        let cmd = ShellCmd {
                            trivia: if i == 0 {
                                trivia.clone()
                            } else {
                                Trivia::empty()
                            },
                            text: item.value.text.clone(),
                            block: item.value.text.contains('\n')
                                || item.value.text.starts_with('['),
                            block_comment: None,
                            span: item.value.span,
                        };
                        self.write_shell_cmd(&cmd, depth, is_first && i == 0);
                    }
                } else {
                    self.write_trivia(trivia, depth, is_first, false);
                    let prefix = format!("{}run = ", self.pad(depth));
                    self.write_bracket_list(
                        &prefix,
                        ("[", "]"),
                        cmds,
                        depth,
                        |s| fmt_string(&s.text),
                        trailing_comment.as_deref(),
                    );
                }
            }
        }
    }

    fn write_shell_cmd(&mut self, cmd: &ShellCmd, depth: usize, is_first: bool) {
        self.write_trivia(&cmd.trivia, depth, is_first, false);
        let indent = self.pad(depth);
        let must_block = cmd.block || cmd.text.contains('\n') || cmd.text.starts_with('[');
        if must_block {
            let _ = write!(self.out, "{indent}$:");
            self.write_inline_comment(cmd.block_comment.as_deref());
            self.out.push('\n');
            let body_indent = self.pad(depth + 1);
            for line in cmd.text.split('\n') {
                if line.is_empty() {
                    self.out.push('\n');
                } else {
                    let _ = writeln!(self.out, "{body_indent}{line}");
                }
            }
        } else {
            let _ = writeln!(self.out, "{indent}$ {}", cmd.text);
        }
    }

    fn write_bracket_list<T>(
        &mut self,
        prefix: &str,
        (open, close): (&str, &str),
        list: &BracketList<T>,
        depth: usize,
        fmt_item: impl Fn(&T) -> String,
        trailing_comment: Option<&str>,
    ) {
        let single = fmt_list_single(open, close, list, &fmt_item);
        let comment_len = trailing_comment.map_or(0, |c| 2 + c.chars().count());
        if !list.has_comments()
            && prefix.chars().count() + single.chars().count() + comment_len <= self.max_width
        {
            self.out.push_str(prefix);
            self.out.push_str(&single);
        } else {
            let multi = self.fmt_list_multi(open, close, list, depth, &fmt_item);
            self.out.push_str(prefix);
            self.out.push_str(&multi);
        }
        self.write_inline_comment(trailing_comment);
        self.out.push('\n');
    }

    fn fmt_list_multi<T>(
        &self,
        open: &str,
        close: &str,
        list: &BracketList<T>,
        depth: usize,
        fmt_item: impl Fn(&T) -> String,
    ) -> String {
        let mut s = String::new();
        s.push_str(open);
        s.push('\n');
        let item_indent = self.pad(depth + 1);
        for (i, item) in list.items.iter().enumerate() {
            if i > 0
                && item
                    .trivia
                    .leading
                    .first()
                    .map_or(item.trivia.blank_before, |c| c.blank_before)
            {
                s.push('\n');
            }
            for (ci, c) in item.trivia.leading.iter().enumerate() {
                if ci > 0 && c.blank_before {
                    s.push('\n');
                }
                let _ = writeln!(s, "{item_indent}{}", c.text);
            }
            if !item.trivia.leading.is_empty() && item.trivia.blank_before {
                s.push('\n');
            }
            let _ = write!(s, "{item_indent}{},", fmt_item(&item.value));
            if let Some(tc) = &item.trailing_comment {
                s.push_str("  ");
                s.push_str(tc);
            }
            s.push('\n');
        }
        for c in &list.trailing_comments {
            if c.blank_before && !s.ends_with("\n\n") {
                s.push('\n');
            }
            let _ = writeln!(s, "{item_indent}{}", c.text);
        }
        s.push_str(&self.pad(depth));
        s.push_str(close);
        s
    }

    fn write_map_field<K, V>(
        &mut self,
        name: &str,
        map: &MapNode<K, V>,
        depth: usize,
        fmt_key: impl Fn(&K) -> String,
        fmt_val: impl Fn(&V) -> String,
    ) {
        let indent = self.pad(depth);
        let inline = self.fmt_inline_map_single(map, &fmt_key, &fmt_val);
        let comment_len = map
            .header_comment
            .as_ref()
            .map_or(0, |c| 2 + c.chars().count());
        let single_len = indent.chars().count()
            + name.chars().count()
            + 3 // " = "
            + inline.chars().count()
            + comment_len;
        if !map.has_interior_comments() && single_len <= self.max_width {
            let _ = write!(self.out, "{indent}{name} = {inline}");
            self.write_inline_comment(map.header_comment.as_deref());
            self.out.push('\n');
        } else {
            let _ = write!(self.out, "{indent}{name}:");
            self.write_inline_comment(map.header_comment.as_deref());
            self.out.push('\n');
            let entry_indent = self.pad(depth + 1);
            for (i, entry) in map.entries.iter().enumerate() {
                self.write_trivia(&entry.trivia, depth + 1, i == 0, false);
                let _ = write!(
                    self.out,
                    "{entry_indent}{} = {}",
                    fmt_key(&entry.key),
                    fmt_val(&entry.value)
                );
                self.write_inline_comment(entry.trailing_comment.as_deref());
                self.out.push('\n');
            }
            self.write_trailing_comments(&map.trailing_comments, depth + 1);
        }
    }

    fn fmt_inline_map_single<K, V>(
        &self,
        map: &MapNode<K, V>,
        fmt_key: impl Fn(&K) -> String,
        fmt_val: impl Fn(&V) -> String,
    ) -> String {
        let mut s = String::from("{ ");
        for (i, e) in map.entries.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            let _ = write!(s, "{} = {}", fmt_key(&e.key), fmt_val(&e.value));
        }
        s.push_str(" }");
        s
    }

    fn fmt_inline_map_multi<K, V>(
        &self,
        map: &MapNode<K, V>,
        depth: usize,
        fmt_key: impl Fn(&K) -> String,
        fmt_val: impl Fn(&V) -> String,
    ) -> String {
        let mut s = String::from("{\n");
        let item_indent = self.pad(depth + 1);
        for (i, e) in map.entries.iter().enumerate() {
            if i > 0
                && e.trivia
                    .leading
                    .first()
                    .map_or(e.trivia.blank_before, |c| c.blank_before)
            {
                s.push('\n');
            }
            for (ci, c) in e.trivia.leading.iter().enumerate() {
                if ci > 0 && c.blank_before {
                    s.push('\n');
                }
                let _ = writeln!(s, "{item_indent}{}", c.text);
            }
            if !e.trivia.leading.is_empty() && e.trivia.blank_before {
                s.push('\n');
            }
            let _ = write!(
                s,
                "{item_indent}{} = {},",
                fmt_key(&e.key),
                fmt_val(&e.value)
            );
            if let Some(tc) = &e.trailing_comment {
                s.push_str("  ");
                s.push_str(tc);
            }
            s.push('\n');
        }
        for c in &map.trailing_comments {
            if c.blank_before && !s.ends_with("\n\n") {
                s.push('\n');
            }
            let _ = writeln!(s, "{item_indent}{}", c.text);
        }
        s.push_str(&self.pad(depth));
        s.push('}');
        s
    }
}

struct Clause {
    prefix: &'static str,
    single: String,
    multi: String,
    breakable: bool,
    wrapped: bool,
}

fn render_header(head: &str, clauses: &[Clause], has_body: bool) -> String {
    let mut s = String::from(head);
    for c in clauses {
        s.push_str(c.prefix);
        s.push_str(if c.wrapped { &c.multi } else { &c.single });
    }
    if has_body {
        s.push(':');
    }
    s
}
fn fmt_list_single<T>(
    open: &str,
    close: &str,
    list: &BracketList<T>,
    fmt_item: impl Fn(&T) -> String,
) -> String {
    let mut s = String::from(open);
    for (i, item) in list.items.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(&fmt_item(&item.value));
    }
    s.push_str(close);
    s
}

fn top_item_has_block(item: &TopItem) -> bool {
    match item {
        TopItem::Files { .. } | TopItem::Groups { .. } | TopItem::Defaults { .. } => true,
        TopItem::Option(_) => false,
        TopItem::Decl(decl) => decl.body.is_some(),
    }
}

fn fmt_file_entry(entry: &FileEntry) -> String {
    let base = match &entry.kind {
        FileEntryKind::Path(path) => fmt_path(path),
        FileEntryKind::SetRef(name) => name.text.clone(),
    };
    if entry.negated {
        format!("not {base}")
    } else {
        base
    }
}

fn fmt_step_ref(r: &StepRef) -> String {
    if r.is_group {
        format!("@{}", r.name)
    } else {
        r.name.clone()
    }
}

fn fmt_skip_rule(rule: &SkipRule) -> String {
    match &rule.kind {
        SkipRuleKind::ExitCode(code) => format!("exit {code}"),
        SkipRuleKind::ExitAnyNonZero => "exit 1+".to_owned(),
        SkipRuleKind::Output(text) => format!("output {}", fmt_string(text)),
    }
}

fn fmt_map_key(key: &MapKey) -> String {
    if is_bare_map_key(&key.text) {
        key.text.clone()
    } else {
        fmt_string(&key.text)
    }
}

fn fmt_path(path: &PathLiteral) -> String {
    let prefix = path.prefix.as_str();
    if path.rest.is_empty() {
        return prefix.to_owned();
    }
    if needs_quoted_path(&path.rest) {
        format!("{prefix}{}", fmt_string(&path.rest))
    } else {
        format!("{prefix}{}", path.rest)
    }
}

fn needs_quoted_path(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if rest[i..].starts_with("{{{{") {
            i += 4;
            continue;
        }
        if rest[i..].starts_with("{{") {
            if let Some(end) = rest[i + 2..].find("}}") {
                i += 2 + end + 2;
                continue;
            }
            return true;
        }
        let ch = rest[i..].chars().next().expect("non-empty");
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, ',' | ']' | '}' | ')' | '#' | '"' | ':')
        {
            return true;
        }
        i += ch.len_utf8();
    }
    false
}

pub(crate) fn fmt_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Returns `true` iff `text` has a lossless visible `$ ...` or `$:` spelling.
pub(crate) fn can_write_as_shell(text: &str) -> bool {
    if text.is_empty() || text.starts_with(['\n', ' ', '\t']) || text.ends_with('\n') {
        return false;
    }
    for line in text.split('\n') {
        if line.ends_with([' ', '\t']) {
            return false;
        }
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return false;
        }
    }
    true
}
