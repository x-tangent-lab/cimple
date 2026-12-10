//! Recursive-descent parser for `.cimple` files, turning the token stream from
//! [`super::lex`] into a lossless [`FileAst`] with exact spans and comments,
//! collecting syntax errors across top-level items.

use std::collections::BTreeMap;

use super::lex::{Token, TokenKind, lex};
use super::{
    AstFieldType, AstFinallyOn, AstForeachFormat, AxisEntry, AxisValue, BodyItem, BracketList,
    CommandsNode, CommentLine, ControlField, DeclKind, DslError, FileAst, FileEntry, FileEntryKind,
    FileSetEntry, ForeachBlock, ForeachItem, GroupEntry, GuardBlock, GuardItem, ListItem, MapEntry,
    MapKey, MapNode, MatrixBlock, MatrixSection, NamedMapEntry, PathLiteral, PathPrefix, ShellCmd,
    SkipRule, SkipRuleKind, Span, SpannedStr, StepDecl, StepRef, TopItem, TopOption, TopOptionKind,
    Trivia,
};

/// Parses `src` into a lossless [`FileAst`], collecting all syntax errors.
pub(crate) fn parse_file(src: &str) -> Result<FileAst, Vec<DslError>> {
    let tokens = lex(src)?;
    let mut parser = Parser::new(tokens);
    let ast = parser.parse();
    if parser.errors.is_empty() {
        Ok(ast)
    } else {
        Err(parser.errors)
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<DslError>,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            errors: Vec::new(),
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("has Eof"))
    }

    fn peek_n(&self, n: usize) -> &Token {
        self.tokens
            .get(self.pos + n)
            .unwrap_or_else(|| self.tokens.last().expect("has Eof"))
    }

    fn advance(&mut self) -> Token {
        if self.pos < self.tokens.len() - 1 {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            tok
        } else {
            self.tokens.last().expect("has Eof").clone()
        }
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek().kind, TokenKind::Eof)
    }

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.errors
            .push(DslError::new(span.line, span.column, span.start, msg));
    }

    fn parse(&mut self) -> FileAst {
        let mut items = Vec::new();
        let mut seen_sections: BTreeMap<&'static str, Span> = BTreeMap::new();
        let mut seen_options: BTreeMap<&'static str, Span> = BTreeMap::new();
        let mut seen_decls: BTreeMap<(DeclKind, String), Span> = BTreeMap::new();

        while !self.at_eof() {
            match &self.peek().kind {
                TokenKind::Indent => {
                    let tok = self.advance();
                    self.error(tok.span, "unexpected indentation at top level");
                    self.skip_block();
                    continue;
                }
                TokenKind::Dedent | TokenKind::Newline => {
                    self.advance();
                    continue;
                }
                _ => {}
            }

            let start_pos = self.pos;
            let err_before = self.errors.len();
            if let Some(item) =
                self.parse_top_item(&mut seen_sections, &mut seen_options, &mut seen_decls)
            {
                items.push(item);
            } else {
                // Recover to the next top-level line.
                if self.pos == start_pos {
                    self.advance();
                }
                self.sync_to_top_level();
                let _ = err_before;
            }
        }

        let eof = self.peek().clone();
        FileAst {
            items,
            trailing_comments: eof.trivia.leading,
        }
    }

    fn sync_to_top_level(&mut self) {
        let mut depth = 0usize;
        while !self.at_eof() {
            match self.peek().kind {
                TokenKind::Indent => {
                    depth += 1;
                    self.advance();
                }
                TokenKind::Dedent => {
                    if depth == 0 {
                        self.advance();
                        break;
                    }
                    depth -= 1;
                    self.advance();
                }
                TokenKind::Newline if depth == 0 => {
                    self.advance();
                    break;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    fn skip_block(&mut self) {
        let mut depth = 1usize;
        while !self.at_eof() && depth > 0 {
            match self.peek().kind {
                TokenKind::Indent => {
                    depth += 1;
                    self.advance();
                }
                TokenKind::Dedent => {
                    depth -= 1;
                    self.advance();
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    fn skip_to_eol(&mut self) {
        while !self.at_eof() {
            match self.peek().kind {
                TokenKind::Newline => {
                    self.advance();
                    break;
                }
                TokenKind::Dedent | TokenKind::CommandLine(_) | TokenKind::CommandBlock(_) => {
                    break;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    fn expect_eol(&mut self) -> Option<String> {
        match self.peek().kind {
            TokenKind::Newline => {
                let nl = self.advance();
                nl.trailing_comment
            }
            TokenKind::Eof | TokenKind::Dedent => None,
            _ => {
                let tok = self.peek().clone();
                self.error(
                    tok.span,
                    format!("unexpected {} at end of line", describe_token(&tok.kind)),
                );
                self.skip_to_eol();
                None
            }
        }
    }

    fn expect_block_open(&mut self) -> Option<String> {
        if matches!(self.peek().kind, TokenKind::Colon) {
            self.advance();
            let comment = if matches!(self.peek().kind, TokenKind::Newline) {
                self.advance().trailing_comment
            } else {
                let tok = self.peek().clone();
                self.error(tok.span, "nothing more is expected on this line after `:`");
                self.skip_to_eol();
                None
            };
            if matches!(self.peek().kind, TokenKind::Indent) {
                self.advance();
                Some(comment.unwrap_or_default())
            } else {
                let tok = self.peek().clone();
                self.error(tok.span, "expected an indented block after `:`");
                None
            }
        } else {
            let tok = self.peek().clone();
            self.error(
                tok.span,
                format!(
                    "expected `:` to open block, found {}",
                    describe_token(&tok.kind)
                ),
            );
            self.skip_to_eol();
            None
        }
    }

    fn parse_top_item(
        &mut self,
        seen_sections: &mut BTreeMap<&'static str, Span>,
        seen_options: &mut BTreeMap<&'static str, Span>,
        seen_decls: &mut BTreeMap<(DeclKind, String), Span>,
    ) -> Option<TopItem> {
        let first = self.peek().clone();
        let TokenKind::Word(word) = &first.kind else {
            self.error(
                first.span,
                "a top-level line must start with a section (`files`, `groups`, `defaults`), \
                 `template`, `step`, `finally`, or an option",
            );
            return None;
        };

        match word.as_str() {
            "files" => {
                self.advance();
                self.check_dup_key(seen_sections, "files", first.span, "section");
                let hc = self.expect_block_open()?;
                let header_comment = (!hc.is_empty()).then_some(hc);
                let (entries, trailing_comments) = self.parse_files_section();
                Some(TopItem::Files {
                    trivia: first.trivia,
                    header_comment,
                    entries,
                    trailing_comments,
                    span: first.span,
                })
            }
            "groups" => {
                self.advance();
                self.check_dup_key(seen_sections, "groups", first.span, "section");
                let hc = self.expect_block_open()?;
                let header_comment = (!hc.is_empty()).then_some(hc);
                let (entries, trailing_comments) = self.parse_groups_section();
                Some(TopItem::Groups {
                    trivia: first.trivia,
                    header_comment,
                    entries,
                    trailing_comments,
                    span: first.span,
                })
            }
            "defaults" => {
                self.advance();
                self.check_dup_key(seen_sections, "defaults", first.span, "section");
                let hc = self.expect_block_open()?;
                let header_comment = (!hc.is_empty()).then_some(hc);
                let (fields, trailing_comments) = self.parse_defaults_section();
                Some(TopItem::Defaults {
                    trivia: first.trivia,
                    header_comment,
                    fields,
                    trailing_comments,
                    span: first.span,
                })
            }
            "template" => {
                self.advance();
                let decl = self.parse_decl(DeclKind::Template, first.trivia, first.span)?;
                self.check_dup_decl(seen_decls, DeclKind::Template, &decl.name);
                Some(TopItem::Decl(Box::new(decl)))
            }
            "step" => {
                self.advance();
                let decl = self.parse_decl(DeclKind::Step, first.trivia, first.span)?;
                self.check_dup_decl(seen_decls, DeclKind::Step, &decl.name);
                Some(TopItem::Decl(Box::new(decl)))
            }
            "finally" => {
                self.advance();
                let decl = self.parse_decl(DeclKind::Finally, first.trivia, first.span)?;
                self.check_dup_decl(seen_decls, DeclKind::Finally, &decl.name);
                Some(TopItem::Decl(Box::new(decl)))
            }
            "base" | "everything" | "only" | "jobs" | "fail_fast" | "stream" | "logs"
            | "results" => {
                let key = match word.as_str() {
                    "base" => "base",
                    "everything" => "everything",
                    "only" => "only",
                    "jobs" => "jobs",
                    "fail_fast" => "fail_fast",
                    "stream" => "stream",
                    "logs" => "logs",
                    "results" => "results",
                    _ => unreachable!(),
                };
                self.advance();
                self.check_dup_key(seen_options, key, first.span, "option");
                let opt = self.parse_top_option(key, first.trivia, first.span)?;
                Some(TopItem::Option(opt))
            }
            other => {
                let hint = if matches!(
                    self.peek_n(1).kind,
                    TokenKind::LBracket
                        | TokenKind::LtLParen
                        | TokenKind::LParen
                        | TokenKind::Colon
                ) {
                    format!(" (a step is written `step {other} ...`)")
                } else {
                    String::new()
                };
                self.error(
                    first.span,
                    format!(
                        "unexpected `{other}` at top level: expected a section (`files`, \
                         `groups`, `defaults`), `template`, `step`, `finally`, or an option \
                         (`base`, `everything`, `only`, `jobs`, `fail_fast`, `stream`, `logs`, \
                         `results`){hint}"
                    ),
                );
                None
            }
        }
    }

    fn check_dup_key(
        &mut self,
        seen: &mut BTreeMap<&'static str, Span>,
        key: &'static str,
        span: Span,
        kind: &str,
    ) {
        if let Some(prev) = seen.insert(key, span) {
            self.error(
                span,
                format!(
                    "duplicate {kind} `{key}` (first defined at {}:{})",
                    prev.line, prev.column
                ),
            );
        }
    }

    fn check_dup_string(
        &mut self,
        seen: &mut BTreeMap<String, Span>,
        key: &str,
        span: Span,
        kind: &str,
    ) {
        if let Some(prev) = seen.insert(key.to_owned(), span) {
            self.error(
                span,
                format!(
                    "duplicate {kind} `{key}` (first defined at {}:{})",
                    prev.line, prev.column
                ),
            );
        }
    }

    fn check_dup_decl(
        &mut self,
        seen: &mut BTreeMap<(DeclKind, String), Span>,
        kind: DeclKind,
        name: &SpannedStr,
    ) {
        if let Some(prev) = seen.insert((kind, name.text.clone()), name.span) {
            self.error(
                name.span,
                format!(
                    "duplicate {} `{}` (first defined at {}:{})",
                    kind.keyword(),
                    name.text,
                    prev.line,
                    prev.column
                ),
            );
        }
    }

    fn expect_eq(&mut self, key: &str) -> bool {
        if matches!(self.peek().kind, TokenKind::Eq) {
            self.advance();
            true
        } else {
            let tok = self.peek().clone();
            self.error(
                tok.span,
                format!(
                    "expected `=` after `{key}`, found {}",
                    describe_token(&tok.kind)
                ),
            );
            false
        }
    }

    fn parse_top_option(
        &mut self,
        key: &'static str,
        trivia: Trivia,
        span: Span,
    ) -> Option<TopOption> {
        if !self.expect_eq(key) {
            return None;
        }
        let value = match key {
            "base" => TopOptionKind::Base(self.parse_string(key)?),
            "everything" => {
                let (b, sp) = self.parse_bool(key)?;
                TopOptionKind::Everything(b, sp)
            }
            "fail_fast" => {
                let (b, sp) = self.parse_bool(key)?;
                TopOptionKind::FailFast(b, sp)
            }
            "stream" => {
                let (b, sp) = self.parse_bool(key)?;
                TopOptionKind::Stream(b, sp)
            }
            "jobs" => {
                let (n, sp) = self.parse_uint(key)?;
                TopOptionKind::Jobs(n, sp)
            }
            "only" => TopOptionKind::Only(self.parse_member_list(false)?),
            "logs" => TopOptionKind::Logs(self.parse_fs_path(key)?),
            "results" => TopOptionKind::Results(self.parse_fs_path(key)?),
            _ => unreachable!(),
        };
        let trailing_comment = self.expect_eol();
        Some(TopOption {
            trivia,
            key,
            value,
            trailing_comment,
            span,
        })
    }

    fn parse_files_section(&mut self) -> (Vec<FileSetEntry>, Vec<CommentLine>) {
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            let trivia = tok.trivia.clone();
            if let Some(name) = self.parse_name("file set name") {
                self.check_dup_string(&mut seen, &name.text, name.span, "file set");
                if self.expect_eq(&name.text)
                    && let Some(files) = self.parse_file_list()
                {
                    let trailing_comment = self.expect_eol();
                    entries.push(FileSetEntry {
                        trivia,
                        name,
                        files,
                        trailing_comment,
                    });
                } else {
                    self.skip_to_eol();
                }
            } else {
                self.skip_to_eol();
            }
        }
        let trailing = self.consume_dedent();
        (entries, trailing)
    }

    fn parse_groups_section(&mut self) -> (Vec<GroupEntry>, Vec<CommentLine>) {
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            let trivia = tok.trivia.clone();
            if let Some(name) = self.parse_name("group name") {
                self.check_dup_string(&mut seen, &name.text, name.span, "step group");
                if self.expect_eq(&name.text)
                    && let Some(members) = self.parse_member_list(false)
                {
                    let trailing_comment = self.expect_eol();
                    entries.push(GroupEntry {
                        trivia,
                        name,
                        members,
                        trailing_comment,
                    });
                } else {
                    self.skip_to_eol();
                }
            } else {
                self.skip_to_eol();
            }
        }
        let trailing = self.consume_dedent();
        (entries, trailing)
    }

    fn parse_defaults_section(&mut self) -> (Vec<ControlField>, Vec<CommentLine>) {
        let mut fields = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            if let TokenKind::Word(word) = &tok.kind {
                if let Some(ctrl) = self.parse_control_field(word.as_str(), &mut seen, "defaults") {
                    fields.push(ctrl);
                } else {
                    self.skip_to_eol();
                    if matches!(self.peek().kind, TokenKind::Indent) {
                        self.advance();
                        self.skip_block();
                    }
                }
            } else {
                self.error(
                    tok.span,
                    format!(
                        "expected a defaults field (`dir`, `env`, `timeout`, `retries`, `meta`), \
                         found {}",
                        describe_token(&tok.kind)
                    ),
                );
                self.skip_to_eol();
            }
        }
        let trailing = self.consume_dedent();
        (fields, trailing)
    }

    fn parse_control_field(
        &mut self,
        word: &str,
        seen: &mut BTreeMap<&'static str, Span>,
        context: &str,
    ) -> Option<ControlField> {
        let tok = self.peek().clone();
        match word {
            "dir" => {
                self.advance();
                self.check_dup_key(seen, "dir", tok.span, "field");
                if !self.expect_eq("dir") {
                    return None;
                }
                let value = self.parse_rel_path("dir", true)?;
                let trailing_comment = self.expect_eol();
                Some(ControlField::Dir {
                    trivia: tok.trivia,
                    value,
                    trailing_comment,
                    span: tok.span,
                })
            }
            "timeout" => {
                self.advance();
                self.check_dup_key(seen, "timeout", tok.span, "field");
                if !self.expect_eq("timeout") {
                    return None;
                }
                let value = self.parse_duration()?;
                let trailing_comment = self.expect_eol();
                Some(ControlField::Timeout {
                    trivia: tok.trivia,
                    value,
                    trailing_comment,
                    span: tok.span,
                })
            }
            "retries" => {
                self.advance();
                self.check_dup_key(seen, "retries", tok.span, "field");
                if !self.expect_eq("retries") {
                    return None;
                }
                let (val, value_span) = self.parse_uint("retries")?;
                let Ok(retries) = u32::try_from(val) else {
                    self.error(value_span, format!("`retries` value `{val}` is too large"));
                    return None;
                };
                let trailing_comment = self.expect_eol();
                Some(ControlField::Retries {
                    trivia: tok.trivia,
                    value: retries,
                    value_span,
                    trailing_comment,
                    span: tok.span,
                })
            }
            "env" => {
                self.advance();
                self.check_dup_key(seen, "env", tok.span, "field");
                let map = self.parse_map("env", Self::parse_map_key, |p| {
                    p.parse_string_val("env value")
                })?;
                Some(ControlField::Env {
                    trivia: tok.trivia,
                    map,
                    span: tok.span,
                })
            }
            "meta" => {
                self.advance();
                self.check_dup_key(seen, "meta", tok.span, "field");
                let map = self.parse_map("meta", Self::parse_map_key, |p| {
                    p.parse_string_val("meta value")
                })?;
                Some(ControlField::Meta {
                    trivia: tok.trivia,
                    map,
                    span: tok.span,
                })
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "`{other}` is not a valid field of `{context}` (expected `dir`, `env`, \
                         `timeout`, `retries`, or `meta`)"
                    ),
                );
                None
            }
        }
    }

    fn parse_decl(&mut self, kind: DeclKind, trivia: Trivia, span: Span) -> Option<StepDecl> {
        let name = self.parse_name(&format!("{} name", kind.keyword()))?;

        // Fixed header clause order:
        //   0: on (finally only)
        //   1: use
        //   2: params (template only)
        //   3: with
        //   4: [files]
        //   5: <(needs)>
        //   6: <(follows)
        //   7: (pulls)>
        //   8: (after)
        let mut stage: u8 = 0;
        let mut on = None;
        let mut use_templates = Vec::new();
        let mut params = Vec::new();
        let mut with = None;
        let mut files = None;
        let mut needs = None;
        let mut follows = None;
        let mut pulls = None;
        let mut after = None;

        const HEADER_ORDER: &str = "header clauses must appear in order: `on`, `use`, `params`, `with`, `[files]`, \
             `<(needs)>`, `<(follows)`, `(pulls)>`, `(after)`";

        loop {
            match &self.peek().kind {
                TokenKind::Colon | TokenKind::Newline | TokenKind::Eof | TokenKind::Dedent => {
                    break;
                }
                TokenKind::Word(word) => match word.as_str() {
                    "on" => {
                        let kw_span = self.advance().span;
                        if kind != DeclKind::Finally {
                            self.error(kw_span, "`on` is only allowed on `finally` steps");
                            return None;
                        }
                        if stage >= 1 {
                            self.error(kw_span, format!("`on` is out of order ({HEADER_ORDER})"));
                        }
                        stage = 1;
                        let val = self.peek().clone();
                        match &val.kind {
                            TokenKind::Word(w) if w == "always" => {
                                self.advance();
                                on = Some((AstFinallyOn::Always, val.span));
                            }
                            TokenKind::Word(w) if w == "failure" => {
                                self.advance();
                                on = Some((AstFinallyOn::Failure, val.span));
                            }
                            TokenKind::String(s) if s == "always" || s == "failure" => {
                                self.advance();
                                self.error(
                                    val.span,
                                    format!("`on` value is written bare: `on {s}`"),
                                );
                            }
                            _ => {
                                self.error(val.span, "expected `always` or `failure` after `on`");
                                return None;
                            }
                        }
                    }
                    "use" => {
                        let kw_span = self.advance().span;
                        if stage >= 2 {
                            self.error(kw_span, format!("`use` is out of order ({HEADER_ORDER})"));
                        }
                        stage = 2;
                        loop {
                            let tmpl = self.parse_name("template name")?;
                            use_templates.push(tmpl);
                            if matches!(self.peek().kind, TokenKind::Comma) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                    }
                    "params" => {
                        let kw_span = self.advance().span;
                        if kind != DeclKind::Template {
                            self.error(kw_span, "`params` is only allowed on `template` headers");
                            return None;
                        }
                        if stage >= 3 {
                            self.error(
                                kw_span,
                                format!("`params` is out of order ({HEADER_ORDER})"),
                            );
                        }
                        stage = 3;
                        loop {
                            let param = self.parse_name("parameter name")?;
                            params.push(param);
                            if matches!(self.peek().kind, TokenKind::Comma) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                    }
                    "with" => {
                        let kw_span = self.advance().span;
                        if stage >= 4 {
                            self.error(kw_span, format!("`with` is out of order ({HEADER_ORDER})"));
                        }
                        stage = 4;
                        if !matches!(self.peek().kind, TokenKind::LBrace) {
                            let tok = self.peek().clone();
                            self.error(
                                tok.span,
                                "expected `{ ... }` after `with` (no `=` in header clauses)",
                            );
                            return None;
                        }
                        with = Some(self.parse_inline_map(
                            "with",
                            |p| p.parse_name("parameter name"),
                            |p| p.parse_string("`with` parameter value"),
                        )?);
                    }
                    other => {
                        let sp = self.peek().span;
                        self.error(
                            sp,
                            format!(
                                "unexpected `{other}` in {} header ({HEADER_ORDER})",
                                kind.keyword()
                            ),
                        );
                        return None;
                    }
                },
                TokenKind::LBracket => {
                    let sp = self.peek().span;
                    if stage >= 5 {
                        self.error(sp, format!("`[files]` is out of order ({HEADER_ORDER})"));
                    }
                    stage = 5;
                    files = Some(self.parse_file_list()?);
                }
                TokenKind::LtLParen => {
                    let (list, closed_gt) = self.parse_dep_list(true)?;
                    if closed_gt {
                        // `<(...)>` = needs (stage 6)
                        if stage >= 6 {
                            self.error(
                                list.span,
                                format!("`<(...)>` (`needs`) is out of order ({HEADER_ORDER})"),
                            );
                        }
                        stage = 6;
                        needs = Some(list);
                    } else {
                        // `<(...)` = follows (stage 7)
                        if stage >= 7 {
                            self.error(
                                list.span,
                                format!("`<(...)` (`follows`) is out of order ({HEADER_ORDER})"),
                            );
                        }
                        stage = 7;
                        follows = Some(list);
                    }
                }
                TokenKind::LParen => {
                    let (list, closed_gt) = self.parse_dep_list(false)?;
                    if closed_gt {
                        // `(...)>` = pulls (stage 8)
                        if stage >= 8 {
                            self.error(
                                list.span,
                                format!("`(...)>` (`pulls`) is out of order ({HEADER_ORDER})"),
                            );
                        }
                        stage = 8;
                        pulls = Some(list);
                    } else {
                        // `(...)` = after (stage 9)
                        if stage >= 9 {
                            self.error(
                                list.span,
                                format!("`(...)` (`after`) is out of order ({HEADER_ORDER})"),
                            );
                        }
                        stage = 9;
                        after = Some(list);
                    }
                }
                _ => {
                    let tok = self.peek().clone();
                    self.error(
                        tok.span,
                        format!(
                            "unexpected {} in {} header",
                            describe_token(&tok.kind),
                            kind.keyword()
                        ),
                    );
                    return None;
                }
            }
        }

        let (header_comment, body, trailing_comments) = if matches!(
            self.peek().kind,
            TokenKind::Colon
        ) {
            self.advance();
            let hc = if matches!(self.peek().kind, TokenKind::Newline) {
                self.advance().trailing_comment
            } else {
                let tok = self.peek().clone();
                self.error(
                    tok.span,
                    "nothing more is expected on this line after `:`; files and dependencies come before `:`",
                );
                self.skip_to_eol();
                None
            };
            if matches!(self.peek().kind, TokenKind::Indent) {
                self.advance();
                let (items, trailing) = self.parse_decl_body(kind);
                (hc, Some(items), trailing)
            } else {
                let tok = self.peek().clone();
                self.error(tok.span, "expected an indented body after `:`");
                (hc, Some(Vec::new()), Vec::new())
            }
        } else {
            let hc = self.expect_eol();
            if matches!(self.peek().kind, TokenKind::Indent) {
                let tok = self.advance();
                self.error(
                    tok.span,
                    "unexpected indented block: add `:` to the end of the header line to open a body",
                );
                self.skip_block();
            }
            (hc, None, Vec::new())
        };

        Some(StepDecl {
            trivia,
            kind,
            name,
            on,
            use_templates,
            params,
            with,
            files,
            needs,
            follows,
            pulls,
            after,
            header_comment,
            body,
            trailing_comments,
            span,
        })
    }

    fn parse_decl_body(&mut self, kind: DeclKind) -> (Vec<BodyItem>, Vec<CommentLine>) {
        let mut items = Vec::new();
        let mut seen: BTreeMap<&'static str, Span> = BTreeMap::new();
        let mut seen_commands: Option<Span> = None;

        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            match &tok.kind {
                TokenKind::CommandLine(_) | TokenKind::CommandBlock(_) | TokenKind::Dollar => {
                    if let Some(prev) = seen_commands {
                        self.error(
                            tok.span,
                            format!(
                                "commands must be grouped together and cannot be mixed with `run`/`exec` \
                                 (first command at {}:{})",
                                prev.line, prev.column
                            ),
                        );
                    }
                    seen_commands = Some(tok.span);
                    if let Some(cmds) = self.parse_commands() {
                        items.push(BodyItem::Commands(cmds));
                    }
                }
                TokenKind::Word(word) => match word.as_str() {
                    "dir" | "timeout" | "retries" | "env" | "meta" => {
                        if let Some(ctrl) =
                            self.parse_control_field(word.as_str(), &mut seen, kind.keyword())
                        {
                            items.push(BodyItem::Control(ctrl));
                        } else {
                            self.recover_body_item();
                        }
                    }
                    "allow_failure" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "allow_failure", tok.span, "field");
                        if self.expect_eq("allow_failure")
                            && let Some((value, value_span)) = self.parse_bool("allow_failure")
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(BodyItem::AllowFailure {
                                trivia: tok.trivia,
                                value,
                                value_span,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "matrix" => {
                        self.advance();
                        if kind == DeclKind::Template {
                            self.error(tok.span, "`matrix` is not allowed inside a `template`");
                            self.recover_body_item();
                            continue;
                        }
                        self.check_dup_key(&mut seen, "matrix", tok.span, "field");
                        if let Some(mb) = self.parse_matrix_block(tok.trivia, tok.span) {
                            items.push(BodyItem::Matrix(mb));
                        } else {
                            self.recover_body_item();
                        }
                    }
                    "guard" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "guard", tok.span, "field");
                        if let Some(gb) = self.parse_guard_block(tok.trivia, tok.span) {
                            items.push(BodyItem::Guard(gb));
                        } else {
                            self.recover_body_item();
                        }
                    }
                    "foreach" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "foreach", tok.span, "field");
                        if let Some(fb) = self.parse_foreach_block(tok.trivia, tok.span) {
                            items.push(BodyItem::Foreach(fb));
                        } else {
                            self.recover_body_item();
                        }
                    }
                    "each" => {
                        self.advance();
                        self.error(
                            tok.span,
                            "`each` was renamed to `foreach`; write `foreach:`",
                        );
                        self.recover_body_item();
                    }
                    "run" => {
                        self.advance();
                        if let Some(prev) = seen_commands {
                            self.error(
                                tok.span,
                                format!(
                                    "`run` cannot be combined with `$` commands (first command at {}:{})",
                                    prev.line, prev.column
                                ),
                            );
                        }
                        seen_commands = Some(tok.span);
                        if let Some(cmds) = self.parse_run_list(tok.trivia, tok.span) {
                            items.push(BodyItem::Commands(cmds));
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "exec" => {
                        self.advance();
                        self.error(
                            tok.span,
                            "`exec` is written `$ [\"prog\", \"arg\"]`, not `exec = [...]`",
                        );
                        self.skip_to_eol();
                    }
                    "files" | "needs" | "follows" | "pulls" | "after" | "use" | "params"
                    | "with" | "on" => {
                        let suggestion = match word.as_str() {
                            "files" => "on its header as `[./...]`",
                            "needs" => "on its header as `<(...)>`",
                            "follows" => "on its header as `<(...)`",
                            "pulls" => "on its header as `(...)>`",
                            "after" => "on its header as `(...)`",
                            "use" => "on its header as `use <template>`",
                            "params" => "on a template header as `params <name>`",
                            "with" => "on its header as `with { ... }`",
                            "on" => "on a `finally` header as `on always` or `on failure`",
                            _ => unreachable!(),
                        };
                        self.advance();
                        self.error(
                            tok.span,
                            format!("`{word}` is not a body field; write it {suggestion}"),
                        );
                        self.recover_body_item();
                    }
                    other => {
                        self.advance();
                        self.error(
                            tok.span,
                            format!("unknown field `{other}` in {} body", kind.keyword()),
                        );
                        self.recover_body_item();
                    }
                },
                _ => {
                    self.error(
                        tok.span,
                        format!(
                            "unexpected {} in {} body",
                            describe_token(&tok.kind),
                            kind.keyword()
                        ),
                    );
                    self.advance();
                    self.recover_body_item();
                }
            }
        }
        let trailing = self.consume_dedent();
        (items, trailing)
    }

    fn recover_body_item(&mut self) {
        self.skip_to_eol();
        if matches!(self.peek().kind, TokenKind::Indent) {
            self.advance();
            self.skip_block();
        }
    }

    fn parse_commands(&mut self) -> Option<CommandsNode> {
        match &self.peek().kind {
            TokenKind::Dollar => {
                let tok = self.advance();
                let args = self.parse_argv_list()?;
                let trailing_comment = self.expect_eol();
                Some(CommandsNode::Exec {
                    trivia: tok.trivia,
                    args,
                    trailing_comment,
                    span: tok.span,
                })
            }
            TokenKind::CommandLine(_) | TokenKind::CommandBlock(_) => {
                let mut shells = Vec::new();
                while matches!(
                    self.peek().kind,
                    TokenKind::CommandLine(_) | TokenKind::CommandBlock(_)
                ) {
                    let tok = self.advance();
                    match tok.kind {
                        TokenKind::CommandLine(text) => {
                            shells.push(ShellCmd {
                                trivia: tok.trivia,
                                text,
                                block: false,
                                block_comment: None,
                                span: tok.span,
                            });
                        }
                        TokenKind::CommandBlock(text) => {
                            shells.push(ShellCmd {
                                trivia: tok.trivia,
                                text,
                                block: true,
                                block_comment: tok.trailing_comment,
                                span: tok.span,
                            });
                        }
                        _ => unreachable!(),
                    }
                }
                // Catch accidental indentation directly after a one-line `$ cmd`.
                if matches!(self.peek().kind, TokenKind::Indent) {
                    let ind = self.advance();
                    self.error(
                        ind.span,
                        "unexpected indented line after a one-line `$` command; start a \
                         multi-line shell script with `$:`",
                    );
                    self.skip_block();
                }
                Some(CommandsNode::Shell(shells))
            }
            _ => None,
        }
    }

    fn parse_run_list(&mut self, trivia: Trivia, span: Span) -> Option<CommandsNode> {
        if !self.expect_eq("run") {
            return None;
        }
        let cmds = self.parse_string_list("`run` command", false)?;
        let trailing_comment = self.expect_eol();
        Some(CommandsNode::RunList {
            trivia,
            cmds,
            trailing_comment,
            span,
        })
    }

    fn parse_matrix_block(&mut self, trivia: Trivia, span: Span) -> Option<MatrixBlock> {
        let hc = self.expect_block_open()?;
        let header_comment = (!hc.is_empty()).then_some(hc);
        let mut sections = Vec::new();
        let mut seen: BTreeMap<&'static str, Span> = BTreeMap::new();

        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            let TokenKind::Word(word) = &tok.kind else {
                self.error(
                    tok.span,
                    "expected `axes:`, `rows:`, or `exclude:` inside `matrix:`",
                );
                self.recover_body_item();
                continue;
            };
            match word.as_str() {
                "axes" => {
                    self.advance();
                    self.check_dup_key(&mut seen, "axes", tok.span, "matrix section");
                    if let Some(shc) = self.expect_block_open() {
                        let (entries, trailing_comments) = self.parse_axes_block();
                        sections.push(MatrixSection::Axes {
                            trivia: tok.trivia,
                            header_comment: (!shc.is_empty()).then_some(shc),
                            entries,
                            trailing_comments,
                            span: tok.span,
                        });
                    } else {
                        self.recover_body_item();
                    }
                }
                "rows" => {
                    self.advance();
                    self.check_dup_key(&mut seen, "rows", tok.span, "matrix section");
                    if let Some(shc) = self.expect_block_open() {
                        let (entries, trailing_comments) = self.parse_rows_block();
                        sections.push(MatrixSection::Rows {
                            trivia: tok.trivia,
                            header_comment: (!shc.is_empty()).then_some(shc),
                            entries,
                            trailing_comments,
                            span: tok.span,
                        });
                    } else {
                        self.recover_body_item();
                    }
                }
                "exclude" => {
                    self.advance();
                    self.check_dup_key(&mut seen, "exclude", tok.span, "matrix section");
                    if let Some(shc) = self.expect_block_open() {
                        let (entries, trailing_comments) = self.parse_exclude_block();
                        sections.push(MatrixSection::Exclude {
                            trivia: tok.trivia,
                            header_comment: (!shc.is_empty()).then_some(shc),
                            entries,
                            trailing_comments,
                            span: tok.span,
                        });
                    } else {
                        self.recover_body_item();
                    }
                }
                other => {
                    self.advance();
                    self.error(
                        tok.span,
                        format!(
                            "`{other}` is not a valid `matrix` key (expected `axes:`, `rows:`, \
                             or `exclude:`)"
                        ),
                    );
                    self.recover_body_item();
                }
            }
        }
        let trailing_comments = self.consume_dedent();
        Some(MatrixBlock {
            trivia,
            header_comment,
            sections,
            trailing_comments,
            span,
        })
    }

    fn parse_axes_block(&mut self) -> (Vec<AxisEntry>, Vec<CommentLine>) {
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let trivia = self.peek().trivia.clone();
            let Some(name) = self.parse_name("matrix axis parameter") else {
                self.recover_body_item();
                continue;
            };
            self.check_dup_string(&mut seen, &name.text, name.span, "matrix axis");
            match self.peek().kind {
                TokenKind::Eq => {
                    if matches!(self.peek_n(1).kind, TokenKind::LBracket) {
                        self.advance();
                        if let Some(items) = self.parse_label_list() {
                            let trailing_comment = self.expect_eol();
                            entries.push(AxisEntry {
                                trivia,
                                name,
                                value: AxisValue::List {
                                    items,
                                    trailing_comment,
                                },
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    } else if let Some(map) = self.parse_map(
                        &name.text,
                        |p| p.parse_label("axis label"),
                        |p| p.parse_string_val("axis value"),
                    ) {
                        entries.push(AxisEntry {
                            trivia,
                            name,
                            value: AxisValue::Map(map),
                        });
                    } else {
                        self.recover_body_item();
                    }
                }
                TokenKind::Colon => {
                    if let Some(map) = self.parse_map(
                        &name.text,
                        |p| p.parse_label("axis label"),
                        |p| p.parse_string_val("axis value"),
                    ) {
                        entries.push(AxisEntry {
                            trivia,
                            name,
                            value: AxisValue::Map(map),
                        });
                    } else {
                        self.recover_body_item();
                    }
                }
                _ => {
                    let tok = self.peek().clone();
                    self.error(
                        tok.span,
                        format!("expected `=` or `:` after axis `{}`", name.text),
                    );
                    self.recover_body_item();
                }
            }
        }
        let trailing = self.consume_dedent();
        (entries, trailing)
    }

    fn parse_rows_block(&mut self) -> (Vec<NamedMapEntry<String>>, Vec<CommentLine>) {
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let trivia = self.peek().trivia.clone();
            let Some((name, _, _)) = self.parse_label("matrix row label") else {
                self.recover_body_item();
                continue;
            };
            self.check_dup_string(&mut seen, &name.text, name.span, "matrix row");
            if let Some(map) = self.parse_map(
                &name.text,
                |p| p.parse_name_key("row parameter name"),
                |p| p.parse_string_val("row parameter value"),
            ) {
                entries.push(NamedMapEntry { trivia, name, map });
            } else {
                self.recover_body_item();
            }
        }
        let trailing = self.consume_dedent();
        (entries, trailing)
    }

    fn parse_exclude_block(&mut self) -> (Vec<NamedMapEntry<SpannedStr>>, Vec<CommentLine>) {
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let trivia = self.peek().trivia.clone();
            let Some(name) = self.parse_name("exclusion rule name") else {
                self.recover_body_item();
                continue;
            };
            self.check_dup_string(&mut seen, &name.text, name.span, "exclusion rule");
            if let Some(map) = self.parse_map(
                &name.text,
                |p| p.parse_name_key("excluded dimension name"),
                |p| p.parse_label_val("excluded label"),
            ) {
                entries.push(NamedMapEntry { trivia, name, map });
            } else {
                self.recover_body_item();
            }
        }
        let trailing = self.consume_dedent();
        (entries, trailing)
    }

    fn parse_guard_block(&mut self, trivia: Trivia, span: Span) -> Option<GuardBlock> {
        let files = if matches!(self.peek().kind, TokenKind::LBracket) {
            Some(self.parse_file_list()?)
        } else {
            None
        };
        let hc = self.expect_block_open()?;
        let header_comment = (!hc.is_empty()).then_some(hc);
        let mut items = Vec::new();
        let mut seen: BTreeMap<&'static str, Span> = BTreeMap::new();
        let mut seen_commands: Option<Span> = None;

        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            match &tok.kind {
                TokenKind::CommandLine(_) | TokenKind::CommandBlock(_) | TokenKind::Dollar => {
                    if let Some(prev) = seen_commands {
                        self.error(
                            tok.span,
                            format!(
                                "guard commands must be grouped together and cannot be mixed with `run`/`exec` \
                                 (first command at {}:{})",
                                prev.line, prev.column
                            ),
                        );
                    }
                    seen_commands = Some(tok.span);
                    if let Some(cmds) = self.parse_commands() {
                        items.push(GuardItem::Commands(cmds));
                    }
                }
                TokenKind::Word(word) => match word.as_str() {
                    "timeout" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "timeout", tok.span, "guard field");
                        if self.expect_eq("timeout")
                            && let Some(value) = self.parse_duration()
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(GuardItem::Timeout {
                                trivia: tok.trivia,
                                value,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "skip_on" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "skip_on", tok.span, "guard field");
                        if self.expect_eq("skip_on")
                            && let Some(rules) = self.parse_skip_on_list()
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(GuardItem::SkipOn {
                                trivia: tok.trivia,
                                rules,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "run" => {
                        self.advance();
                        if let Some(prev) = seen_commands {
                            self.error(
                                tok.span,
                                format!(
                                    "`run` cannot be combined with `$` commands (first command at {}:{})",
                                    prev.line, prev.column
                                ),
                            );
                        }
                        seen_commands = Some(tok.span);
                        if let Some(cmds) = self.parse_run_list(tok.trivia, tok.span) {
                            items.push(GuardItem::Commands(cmds));
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "files" => {
                        self.advance();
                        self.error(
                            tok.span,
                            "`files` belongs on the `guard` header: `guard [./...]:`",
                        );
                        self.skip_to_eol();
                    }
                    "exec" => {
                        self.advance();
                        self.error(
                            tok.span,
                            "`exec` is written `$ [\"prog\", \"arg\"]`, not `exec = [...]`",
                        );
                        self.skip_to_eol();
                    }
                    other => {
                        self.advance();
                        self.error(
                            tok.span,
                            format!(
                                "`{other}` is not a valid `guard` field (expected `timeout`, \
                                 `skip_on`, or `$` commands)"
                            ),
                        );
                        self.recover_body_item();
                    }
                },
                _ => {
                    self.error(
                        tok.span,
                        format!("unexpected {} in `guard` block", describe_token(&tok.kind)),
                    );
                    self.advance();
                    self.recover_body_item();
                }
            }
        }
        let trailing_comments = self.consume_dedent();
        Some(GuardBlock {
            trivia,
            files,
            header_comment,
            items,
            trailing_comments,
            span,
        })
    }

    fn parse_foreach_block(&mut self, trivia: Trivia, span: Span) -> Option<ForeachBlock> {
        let hc = self.expect_block_open()?;
        let header_comment = (!hc.is_empty()).then_some(hc);
        let mut items = Vec::new();
        let mut seen: BTreeMap<&'static str, Span> = BTreeMap::new();
        let mut seen_commands: Option<Span> = None;

        while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
            let tok = self.peek().clone();
            match &tok.kind {
                TokenKind::CommandLine(_) | TokenKind::CommandBlock(_) | TokenKind::Dollar => {
                    if let Some(prev) = seen_commands {
                        self.error(
                            tok.span,
                            format!(
                                "`foreach` commands must be grouped together and cannot be mixed \
                                 with `run`/`exec` (first command at {}:{})",
                                prev.line, prev.column
                            ),
                        );
                    }
                    seen_commands = Some(tok.span);
                    if let Some(cmds) = self.parse_commands() {
                        items.push(ForeachItem::Commands(cmds));
                    }
                }
                TokenKind::Word(word) => match word.as_str() {
                    "format" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "format", tok.span, "foreach field");
                        if self.expect_eq("format")
                            && let Some((value, value_span)) = self.parse_foreach_format()
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(ForeachItem::Format {
                                trivia: tok.trivia,
                                value,
                                value_span,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "item" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "item", tok.span, "foreach field");
                        if self.expect_eq("item")
                            && let Some(value) = self.parse_name("foreach item name")
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(ForeachItem::Item {
                                trivia: tok.trivia,
                                value,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "fields" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "fields", tok.span, "foreach field");
                        if let Some(map) = self.parse_map(
                            "fields",
                            |p| p.parse_record_field(),
                            |p| p.parse_field_type(),
                        ) {
                            items.push(ForeachItem::Fields {
                                trivia: tok.trivia,
                                map,
                                span: tok.span,
                            });
                        } else {
                            self.recover_body_item();
                        }
                    }
                    "timeout" => {
                        self.advance();
                        self.check_dup_key(&mut seen, "timeout", tok.span, "foreach field");
                        if self.expect_eq("timeout")
                            && let Some(value) = self.parse_duration()
                        {
                            let trailing_comment = self.expect_eol();
                            items.push(ForeachItem::Timeout {
                                trivia: tok.trivia,
                                value,
                                trailing_comment,
                                span: tok.span,
                            });
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "run" => {
                        self.advance();
                        if let Some(prev) = seen_commands {
                            self.error(
                                tok.span,
                                format!(
                                    "`run` cannot be combined with `$` commands (first command at {}:{})",
                                    prev.line, prev.column
                                ),
                            );
                        }
                        seen_commands = Some(tok.span);
                        if let Some(cmds) = self.parse_run_list(tok.trivia, tok.span) {
                            items.push(ForeachItem::Commands(cmds));
                        } else {
                            self.skip_to_eol();
                        }
                    }
                    "exec" => {
                        self.advance();
                        self.error(
                            tok.span,
                            "`exec` is written `$ [\"prog\", \"arg\"]`, not `exec = [...]`",
                        );
                        self.skip_to_eol();
                    }
                    other => {
                        self.advance();
                        self.error(
                            tok.span,
                            format!(
                                "`{other}` is not a valid `foreach` field (expected `format`, \
                                 `item`, `fields`, `timeout`, or `$` commands)"
                            ),
                        );
                        self.recover_body_item();
                    }
                },
                _ => {
                    self.error(
                        tok.span,
                        format!(
                            "unexpected {} in `foreach` block",
                            describe_token(&tok.kind)
                        ),
                    );
                    self.advance();
                    self.recover_body_item();
                }
            }
        }
        let trailing_comments = self.consume_dedent();
        Some(ForeachBlock {
            trivia,
            header_comment,
            items,
            trailing_comments,
            span,
        })
    }

    fn consume_dedent(&mut self) -> Vec<CommentLine> {
        if matches!(self.peek().kind, TokenKind::Dedent) {
            self.advance().trivia.leading
        } else {
            Vec::new()
        }
    }

    // -----------------------------------------------------------------------
    // Lists & Maps
    // -----------------------------------------------------------------------

    fn parse_bracket_list<T>(
        &mut self,
        open: TokenKind,
        is_close: impl Fn(&TokenKind) -> bool,
        mut parse_item: impl FnMut(&mut Self) -> Option<T>,
    ) -> Option<(BracketList<T>, Token)> {
        if self.peek().kind != open {
            let tok = self.peek().clone();
            self.error(
                tok.span,
                format!(
                    "expected {}, found {}",
                    describe_token(&open),
                    describe_token(&tok.kind)
                ),
            );
            return None;
        }
        let open_tok = self.advance();
        let mut items = Vec::new();
        while !is_close(&self.peek().kind) && !self.at_eof() {
            let trivia = self.peek().trivia.clone();
            let Some(value) = parse_item(self) else {
                // Skip to comma or closing bracket to recover.
                while !is_close(&self.peek().kind)
                    && !matches!(self.peek().kind, TokenKind::Comma | TokenKind::Eof)
                {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
                continue;
            };
            let mut trailing_comment = self.tokens[self.pos.saturating_sub(1)]
                .trailing_comment
                .clone();
            if matches!(self.peek().kind, TokenKind::Comma) {
                let comma = self.advance();
                if comma.trailing_comment.is_some() {
                    trailing_comment = comma.trailing_comment;
                }
            } else if !is_close(&self.peek().kind) {
                let tok = self.peek().clone();
                self.error(
                    tok.span,
                    format!(
                        "expected `,` or closing bracket, found {}",
                        describe_token(&tok.kind)
                    ),
                );
                while !is_close(&self.peek().kind)
                    && !matches!(self.peek().kind, TokenKind::Comma | TokenKind::Eof)
                {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
            }
            items.push(ListItem {
                trivia,
                value,
                trailing_comment,
            });
        }
        let close_tok = if is_close(&self.peek().kind) {
            self.advance()
        } else {
            self.peek().clone()
        };
        let list = BracketList {
            span: open_tok.span,
            items,
            trailing_comments: close_tok.trivia.leading.clone(),
        };
        Some((list, close_tok))
    }

    fn parse_file_list(&mut self) -> Option<BracketList<FileEntry>> {
        let (list, _) = self.parse_bracket_list(
            TokenKind::LBracket,
            |k| matches!(k, TokenKind::RBracket),
            Self::parse_file_entry,
        )?;
        Some(list)
    }

    fn parse_file_entry(&mut self) -> Option<FileEntry> {
        let tok = self.peek().clone();
        // Two-token lookahead for `not`: `[not]` is a file set named `not`,
        // `[not ./docs/**]` / `[not generated]` / `[not not]` is negated.
        let negated = if matches!(&tok.kind, TokenKind::Word(w) if w == "not")
            && matches!(
                self.peek_n(1).kind,
                TokenKind::Path(_) | TokenKind::Word(_) | TokenKind::String(_) | TokenKind::At
            ) {
            self.advance();
            true
        } else {
            false
        };

        let item = self.peek().clone();
        let entry_span = tok.span;
        match item.kind {
            TokenKind::Path(path) => {
                self.advance();
                self.validate_pattern_path(&path)?;
                Some(FileEntry {
                    negated,
                    kind: FileEntryKind::Path(path),
                    span: entry_span,
                })
            }
            TokenKind::Word(word) => {
                self.advance();
                if !is_ref(&word) {
                    self.error(
                        item.span,
                        format!(
                            "invalid file set name `{word}`: expected a lowercase name (or a path \
                             starting with `./`)"
                        ),
                    );
                    return None;
                }
                Some(FileEntry {
                    negated,
                    kind: FileEntryKind::SetRef(SpannedStr {
                        text: word,
                        span: item.span,
                    }),
                    span: entry_span,
                })
            }
            TokenKind::String(s) => {
                self.advance();
                let fix = if let Some(inner) = s.strip_prefix('!') {
                    if let Some(set) = inner.strip_prefix('@') {
                        format!("write `not {set}`")
                    } else {
                        format!("write `not ./{inner}`")
                    }
                } else if let Some(set) = s.strip_prefix('@') {
                    format!("file sets are bare names: write `{set}`")
                } else if s.contains(' ') {
                    format!("paths start with `./`: write `./\"{s}\"`")
                } else {
                    format!("paths start with `./`: write `./{s}`")
                };
                self.error(
                    item.span,
                    format!("file patterns use path syntax, not plain strings ({fix})"),
                );
                None
            }
            TokenKind::At => {
                self.advance();
                let next = if let TokenKind::Word(w) = &self.peek().kind {
                    let w = w.clone();
                    self.advance();
                    w
                } else {
                    "name".to_owned()
                };
                self.error(
                    item.span,
                    format!(
                        "`@` is only for step groups; reference a file set by its bare name `{next}`"
                    ),
                );
                None
            }
            other => {
                self.error(
                    item.span,
                    format!(
                        "expected a path (`./...`) or file set name, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn validate_pattern_path(&mut self, path: &PathLiteral) -> Option<()> {
        if path.prefix != PathPrefix::DotSlash {
            self.error(
                path.span,
                format!(
                    "file patterns must be repository-relative and start with `./` (found `{}`)",
                    path.prefix.as_str()
                ),
            );
            return None;
        }
        if path.rest.is_empty() {
            self.error(
                path.span,
                "bare `./` is not a file pattern; write `./**` to match every file",
            );
            return None;
        }
        if let Some(rest) = path.rest.strip_prefix('!') {
            self.error(
                path.span,
                format!("a pattern cannot start with `!`; write `not ./{rest}` for an exclusion"),
            );
            return None;
        }
        if let Some(rest) = path.rest.strip_prefix('@') {
            self.error(
                path.span,
                format!(
                    "a pattern cannot start with `@`; write bare `{rest}` to reference a file set"
                ),
            );
            return None;
        }
        Some(())
    }

    fn parse_dep_list(&mut self, opened_lt: bool) -> Option<(BracketList<StepRef>, bool)> {
        let open = if opened_lt {
            TokenKind::LtLParen
        } else {
            TokenKind::LParen
        };
        let (list, close_tok) = self.parse_bracket_list(
            open,
            |k| matches!(k, TokenKind::RParen | TokenKind::RParenGt),
            |p| p.parse_step_ref(true),
        )?;
        let closed_gt = matches!(close_tok.kind, TokenKind::RParenGt);
        Some((list, closed_gt))
    }

    fn parse_member_list(&mut self, allow_placeholders: bool) -> Option<BracketList<StepRef>> {
        let (list, _) = self.parse_bracket_list(
            TokenKind::LBracket,
            |k| matches!(k, TokenKind::RBracket),
            |p| p.parse_step_ref(allow_placeholders),
        )?;
        Some(list)
    }

    fn parse_step_ref(&mut self, allow_placeholders: bool) -> Option<StepRef> {
        let first = self.peek().clone();
        let is_group = if matches!(first.kind, TokenKind::At) {
            self.advance();
            true
        } else {
            false
        };
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(word) => {
                self.advance();
                let valid = if allow_placeholders {
                    is_ref(&word)
                } else {
                    is_name(&word)
                };
                if !valid {
                    let msg = if !allow_placeholders && word.contains("{{") {
                        format!("placeholders are not allowed here (`{word}`)")
                    } else {
                        format!(
                            "invalid {} name `{word}`: must start with a lowercase letter and \
                             contain only lowercase letters, digits, and `-`",
                            if is_group { "group" } else { "step" }
                        )
                    };
                    self.error(tok.span, msg);
                    return None;
                }
                Some(StepRef {
                    is_group,
                    name: word,
                    span: first.span,
                })
            }
            TokenKind::String(s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("step and group names are written bare, not quoted: write `{s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected a step name or `@group`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_argv_list(&mut self) -> Option<BracketList<SpannedStr>> {
        self.parse_string_list("program argument", true)
    }

    fn parse_string_list(
        &mut self,
        what: &str,
        is_exec_argv: bool,
    ) -> Option<BracketList<SpannedStr>> {
        let (list, _) = self.parse_bracket_list(
            TokenKind::LBracket,
            |k| matches!(k, TokenKind::RBracket),
            |p| {
                let tok = p.peek().clone();
                match tok.kind {
                    TokenKind::String(text) => {
                        p.advance();
                        Some(SpannedStr {
                            text,
                            span: tok.span,
                        })
                    }
                    other => {
                        if is_exec_argv {
                            p.error(
                                tok.span,
                                "expected text in quotes. A command that starts with `[` is a \
                                 no-shell argv list: `$ [\"test\", \"-f\", \"foo\"]`. For shell \
                                 `[`, write `$ test -f foo` or put it in a `$:` block",
                            );
                        } else {
                            p.error(
                                tok.span,
                                format!("expected quoted {what}, found {}", describe_token(&other)),
                            );
                        }
                        None
                    }
                }
            },
        )?;
        Some(list)
    }

    fn parse_label_list(&mut self) -> Option<BracketList<SpannedStr>> {
        let (list, _) = self.parse_bracket_list(
            TokenKind::LBracket,
            |k| matches!(k, TokenKind::RBracket),
            |p| p.parse_label("matrix label").map(|(s, _, _)| s),
        )?;
        Some(list)
    }

    fn parse_skip_on_list(&mut self) -> Option<BracketList<SkipRule>> {
        let (list, _) = self.parse_bracket_list(
            TokenKind::LBracket,
            |k| matches!(k, TokenKind::RBracket),
            Self::parse_skip_rule,
        )?;
        Some(list)
    }

    fn parse_skip_rule(&mut self) -> Option<SkipRule> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Word(w) if w == "exit" => {
                self.advance();
                let next = self.peek().clone();
                match &next.kind {
                    TokenKind::Word(num) if is_uint(num) => {
                        let code: u64 = num.parse().ok()?;
                        self.advance();
                        if matches!(self.peek().kind, TokenKind::Plus) {
                            let plus = self.advance();
                            if code != 1 {
                                self.error(
                                    plus.span,
                                    "only `exit 1+` is supported for range exit rules",
                                );
                                return None;
                            }
                            Some(SkipRule {
                                kind: SkipRuleKind::ExitAnyNonZero,
                                span: tok.span,
                            })
                        } else if code == 0 {
                            self.error(
                                next.span,
                                "`exit 0` is invalid: exit 0 runs unless matched by `output \"...\"`",
                            );
                            None
                        } else {
                            Some(SkipRule {
                                kind: SkipRuleKind::ExitCode(code),
                                span: tok.span,
                            })
                        }
                    }
                    _ => {
                        self.error(
                            next.span,
                            "expected a positive exit code (`exit 1`) or `exit 1+` after `exit`",
                        );
                        None
                    }
                }
            }
            TokenKind::Word(w) if w == "output" => {
                self.advance();
                let s = self.parse_string("`output` text")?;
                Some(SkipRule {
                    kind: SkipRuleKind::Output(s.text),
                    span: tok.span,
                })
            }
            TokenKind::String(s) => {
                self.advance();
                let fix = if let Some(rest) = s.strip_prefix("exit:") {
                    format!("write `exit {rest}`")
                } else if let Some(rest) = s.strip_prefix("output:") {
                    format!("write `output \"{rest}\"`")
                } else {
                    "write `exit 1`, `exit 1+`, or `output \"...\"`".to_owned()
                };
                self.error(
                    tok.span,
                    format!("`skip_on` rules are typed, not quoted strings ({fix})"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected `exit <n>`, `exit 1+`, or `output \"...\"`, found {}",
                        describe_token(other)
                    ),
                );
                None
            }
        }
    }

    fn parse_map<K, V>(
        &mut self,
        field_name: &str,
        mut parse_key: impl FnMut(&mut Self) -> Option<(K, String, Span)>,
        mut parse_val: impl FnMut(&mut Self) -> Option<(V, Span)>,
    ) -> Option<MapNode<K, V>> {
        match self.peek().kind {
            TokenKind::Eq => {
                self.advance();
                if !matches!(self.peek().kind, TokenKind::LBrace) {
                    let tok = self.peek().clone();
                    self.error(
                        tok.span,
                        format!(
                            "expected `{{ ... }}` after `{field_name} =`, found {}",
                            describe_token(&tok.kind)
                        ),
                    );
                    return None;
                }
                let mut map = self.parse_inline_map_inner(field_name, parse_key, parse_val)?;
                map.header_comment = self.expect_eol();
                Some(map)
            }
            TokenKind::Colon => {
                let colon_span = self.peek().span;
                let hc = self.expect_block_open()?;
                let header_comment = (!hc.is_empty()).then_some(hc);
                let mut entries = Vec::new();
                let mut seen = BTreeMap::new();
                while !matches!(self.peek().kind, TokenKind::Dedent | TokenKind::Eof) {
                    let trivia = self.peek().trivia.clone();
                    let Some((key, key_str, key_span)) = parse_key(self) else {
                        self.skip_to_eol();
                        continue;
                    };
                    self.check_dup_string(&mut seen, &key_str, key_span, "key");
                    if !self.expect_eq(&key_str) {
                        self.skip_to_eol();
                        continue;
                    }
                    let Some((value, value_span)) = parse_val(self) else {
                        self.skip_to_eol();
                        continue;
                    };
                    let trailing_comment = self.expect_eol();
                    entries.push(MapEntry {
                        trivia,
                        key,
                        key_span,
                        value,
                        value_span,
                        trailing_comment,
                    });
                }
                let trailing_comments = self.consume_dedent();
                if entries.is_empty() {
                    self.error(
                        colon_span,
                        format!("empty map block for `{field_name}` is not allowed"),
                    );
                }
                Some(MapNode {
                    span: colon_span,
                    entries,
                    trailing_comments,
                    header_comment,
                })
            }
            _ => {
                let tok = self.peek().clone();
                self.error(
                    tok.span,
                    format!(
                        "expected `=` or `:` after `{field_name}`, found {}",
                        describe_token(&tok.kind)
                    ),
                );
                None
            }
        }
    }

    fn parse_inline_map<V>(
        &mut self,
        field_name: &str,
        mut parse_key: impl FnMut(&mut Self) -> Option<SpannedStr>,
        mut parse_val: impl FnMut(&mut Self) -> Option<SpannedStr>,
    ) -> Option<MapNode<SpannedStr, V>>
    where
        V: From<String>,
    {
        self.parse_inline_map_inner(
            field_name,
            |p| {
                let s = parse_key(p)?;
                let name = s.text.clone();
                let sp = s.span;
                Some((s, name, sp))
            },
            |p| {
                let s = parse_val(p)?;
                Some((V::from(s.text), s.span))
            },
        )
    }

    fn parse_inline_map_inner<K, V>(
        &mut self,
        field_name: &str,
        mut parse_key: impl FnMut(&mut Self) -> Option<(K, String, Span)>,
        mut parse_val: impl FnMut(&mut Self) -> Option<(V, Span)>,
    ) -> Option<MapNode<K, V>> {
        let open = self.advance(); // `{`
        let mut entries = Vec::new();
        let mut seen = BTreeMap::new();
        while !matches!(self.peek().kind, TokenKind::RBrace | TokenKind::Eof) {
            let trivia = self.peek().trivia.clone();
            let Some((key, key_str, key_span)) = parse_key(self) else {
                while !matches!(
                    self.peek().kind,
                    TokenKind::Comma | TokenKind::RBrace | TokenKind::Eof
                ) {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
                continue;
            };
            self.check_dup_string(&mut seen, &key_str, key_span, "key");
            if !self.expect_eq(&key_str) {
                while !matches!(
                    self.peek().kind,
                    TokenKind::Comma | TokenKind::RBrace | TokenKind::Eof
                ) {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
                continue;
            }
            let Some((value, value_span)) = parse_val(self) else {
                while !matches!(
                    self.peek().kind,
                    TokenKind::Comma | TokenKind::RBrace | TokenKind::Eof
                ) {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
                continue;
            };
            let mut trailing_comment = self.tokens[self.pos.saturating_sub(1)]
                .trailing_comment
                .clone();
            if matches!(self.peek().kind, TokenKind::Comma) {
                let comma = self.advance();
                if comma.trailing_comment.is_some() {
                    trailing_comment = comma.trailing_comment;
                }
            } else if !matches!(self.peek().kind, TokenKind::RBrace) {
                let tok = self.peek().clone();
                self.error(
                    tok.span,
                    format!(
                        "expected `,` or `}}` in `{field_name}`, found {}",
                        describe_token(&tok.kind)
                    ),
                );
                while !matches!(
                    self.peek().kind,
                    TokenKind::Comma | TokenKind::RBrace | TokenKind::Eof
                ) {
                    self.advance();
                }
                if matches!(self.peek().kind, TokenKind::Comma) {
                    self.advance();
                }
            }
            entries.push(MapEntry {
                trivia,
                key,
                key_span,
                value,
                value_span,
                trailing_comment,
            });
        }
        let close = if matches!(self.peek().kind, TokenKind::RBrace) {
            self.advance()
        } else {
            self.peek().clone()
        };
        if entries.is_empty() {
            self.error(
                open.span,
                format!("empty map `{{}}` is not allowed for `{field_name}`"),
            );
        }
        Some(MapNode {
            span: open.span,
            entries,
            trailing_comments: close.trivia.leading,
            header_comment: None,
        })
    }

    // -----------------------------------------------------------------------
    // Primitives
    // -----------------------------------------------------------------------

    fn parse_name(&mut self, what: &str) -> Option<SpannedStr> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(word) => {
                self.advance();
                if !is_name(&word) {
                    self.error(
                        tok.span,
                        format!(
                            "invalid {what} `{word}`: must start with a lowercase letter and \
                             contain only lowercase letters, digits, and `-`"
                        ),
                    );
                    return None;
                }
                Some(SpannedStr {
                    text: word,
                    span: tok.span,
                })
            }
            TokenKind::String(s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("{what} is written bare, not quoted: write `{s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!("expected {what}, found {}", describe_token(&other)),
                );
                None
            }
        }
    }

    fn parse_label(&mut self, what: &str) -> Option<(SpannedStr, String, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(word) => {
                self.advance();
                if !is_label(&word) {
                    self.error(
                        tok.span,
                        format!(
                            "invalid {what} `{word}`: must contain only lowercase letters, \
                             digits, and `-`"
                        ),
                    );
                    return None;
                }
                let text = word.clone();
                Some((
                    SpannedStr {
                        text: word,
                        span: tok.span,
                    },
                    text,
                    tok.span,
                ))
            }
            TokenKind::String(s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("{what} is written bare, not quoted: write `{s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!("expected {what}, found {}", describe_token(&other)),
                );
                None
            }
        }
    }

    fn parse_label_val(&mut self, what: &str) -> Option<(SpannedStr, Span)> {
        let (s, _, sp) = self.parse_label(what)?;
        Some((s, sp))
    }

    fn parse_record_field(&mut self) -> Option<(SpannedStr, String, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(word) => {
                self.advance();
                if !is_record_field(&word) {
                    self.error(
                        tok.span,
                        format!(
                            "invalid record field `{word}`: must start with a lowercase letter \
                             and contain only lowercase letters and digits"
                        ),
                    );
                    return None;
                }
                let text = word.clone();
                Some((
                    SpannedStr {
                        text: word,
                        span: tok.span,
                    },
                    text,
                    tok.span,
                ))
            }
            TokenKind::String(s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("record field name is written bare, not quoted: write `{s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected record field name, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_map_key(&mut self) -> Option<(MapKey, String, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(word) => {
                self.advance();
                if !is_bare_map_key(&word) {
                    self.error(
                        tok.span,
                        format!(
                            "key `{word}` must be quoted or contain only letters, digits, `_`, and `-`"
                        ),
                    );
                    return None;
                }
                let text = word.clone();
                Some((
                    MapKey {
                        text: word,
                        quoted: false,
                    },
                    text,
                    tok.span,
                ))
            }
            TokenKind::String(text) => {
                self.advance();
                let raw = text.clone();
                Some((MapKey { text, quoted: true }, raw, tok.span))
            }
            other => {
                self.error(
                    tok.span,
                    format!("expected map key, found {}", describe_token(&other)),
                );
                None
            }
        }
    }

    fn parse_string(&mut self, what: &str) -> Option<SpannedStr> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::String(text) => {
                self.advance();
                Some(SpannedStr {
                    text,
                    span: tok.span,
                })
            }
            TokenKind::Word(w) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("expected text in quotes for {what}: write `\"{w}\"`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected quoted text for {what}, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_string_val(&mut self, what: &str) -> Option<(String, Span)> {
        let s = self.parse_string(what)?;
        Some((s.text, s.span))
    }

    fn parse_rel_path(&mut self, field: &str, allow_root: bool) -> Option<PathLiteral> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Path(path) => {
                self.advance();
                if path.prefix != PathPrefix::DotSlash {
                    self.error(
                        path.span,
                        format!(
                            "`{field}` must be repository-relative and start with `./` (found `{}`)",
                            path.prefix.as_str()
                        ),
                    );
                    return None;
                }
                if !allow_root && path.rest.is_empty() {
                    self.error(path.span, format!("`{field}` cannot be bare `./`"));
                    return None;
                }
                Some(path)
            }
            TokenKind::String(s) => {
                self.advance();
                let fix = if s == "." {
                    "./".to_owned()
                } else if s.contains(' ') {
                    format!("./\"{s}\"")
                } else {
                    format!("./{s}")
                };
                self.error(
                    tok.span,
                    format!("`{field}` takes a path, not a string: write `{field} = {fix}`"),
                );
                None
            }
            TokenKind::Word(w) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("`{field}` takes a path starting with `./`: write `{field} = ./{w}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected a `./` path for `{field}`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_fs_path(&mut self, field: &str) -> Option<PathLiteral> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Path(path) => {
                self.advance();
                Some(path)
            }
            TokenKind::String(s) => {
                self.advance();
                let fix = if s.starts_with('/') || s.starts_with("../") || s.starts_with("./") {
                    s
                } else if s.contains(' ') {
                    format!("./\"{s}\"")
                } else {
                    format!("./{s}")
                };
                self.error(
                    tok.span,
                    format!("`{field}` takes a path, not a string: write `{field} = {fix}`"),
                );
                None
            }
            TokenKind::Word(w) => {
                self.advance();
                self.error(
                    tok.span,
                    format!(
                        "`{field}` takes a path starting with `./`, `../`, or `/`: write `{field} = ./{w}`"
                    ),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected a path for `{field}`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_bool(&mut self, field: &str) -> Option<(bool, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(w) if w == "true" => {
                self.advance();
                Some((true, tok.span))
            }
            TokenKind::Word(w) if w == "false" => {
                self.advance();
                Some((false, tok.span))
            }
            TokenKind::String(s) if s == "true" || s == "false" => {
                self.advance();
                self.error(
                    tok.span,
                    format!("a boolean is written bare: `{field} = {s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected `true` or `false` for `{field}`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_uint(&mut self, field: &str) -> Option<(u64, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(w) if is_uint(&w) => {
                self.advance();
                match w.parse::<u64>() {
                    Ok(n) => Some((n, tok.span)),
                    Err(_) => {
                        self.error(tok.span, format!("integer `{w}` overflowed for `{field}`"));
                        None
                    }
                }
            }
            TokenKind::String(s) if is_uint(&s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("a whole number is written bare: `{field} = {s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected a whole number for `{field}`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_duration(&mut self) -> Option<SpannedStr> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(w) if is_duration(&w) => {
                self.advance();
                Some(SpannedStr {
                    text: w,
                    span: tok.span,
                })
            }
            TokenKind::String(s) if is_duration(&s) => {
                self.advance();
                self.error(
                    tok.span,
                    format!("a duration is written bare: `timeout = {s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected a duration (such as `30s`, `10m`, `1h30m`), found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_foreach_format(&mut self) -> Option<(AstForeachFormat, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(w) if w == "json-list" => {
                self.advance();
                Some((AstForeachFormat::JsonList, tok.span))
            }
            TokenKind::Word(w) if w == "json-records" => {
                self.advance();
                Some((AstForeachFormat::JsonRecords, tok.span))
            }
            TokenKind::String(s) if s == "json-list" || s == "json-records" => {
                self.advance();
                self.error(
                    tok.span,
                    format!("`format` is written bare: `format = {s}`"),
                );
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected `json-list` or `json-records` for `format`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }

    fn parse_field_type(&mut self) -> Option<(AstFieldType, Span)> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Word(w) if w == "text" => {
                self.advance();
                Some((AstFieldType::Text, tok.span))
            }
            TokenKind::Word(w) if w == "number" => {
                self.advance();
                Some((AstFieldType::Number, tok.span))
            }
            TokenKind::String(s) if s == "text" || s == "number" => {
                self.advance();
                self.error(tok.span, format!("field type is written bare: `{s}`"));
                None
            }
            other => {
                self.error(
                    tok.span,
                    format!(
                        "expected `text` or `number`, found {}",
                        describe_token(&other)
                    ),
                );
                None
            }
        }
    }
}

// Adapter wrappers for `parse_map` closures (avoid type inference noise).
impl Parser {
    fn parse_name_key(&mut self, what: &str) -> Option<(SpannedStr, String, Span)> {
        let s = self.parse_name(what)?;
        let raw = s.text.clone();
        let sp = s.span;
        Some((s, raw, sp))
    }
}

fn describe_token(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Indent => "indentation".to_owned(),
        TokenKind::Dedent => "end of block".to_owned(),
        TokenKind::Newline => "end of line".to_owned(),
        TokenKind::Eof => "end of file".to_owned(),
        TokenKind::Word(w) => format!("`{w}`"),
        TokenKind::String(s) => format!("\"{s}\""),
        TokenKind::Path(p) => format!("`{}{}`", p.prefix.as_str(), p.rest),
        TokenKind::CommandLine(_) => "`$` command".to_owned(),
        TokenKind::CommandBlock(_) => "`$:` block".to_owned(),
        TokenKind::Dollar => "`$`".to_owned(),
        TokenKind::Colon => "`:`".to_owned(),
        TokenKind::Eq => "`=`".to_owned(),
        TokenKind::Comma => "`,`".to_owned(),
        TokenKind::At => "`@`".to_owned(),
        TokenKind::Plus => "`+`".to_owned(),
        TokenKind::LBracket => "`[`".to_owned(),
        TokenKind::RBracket => "`]`".to_owned(),
        TokenKind::LBrace => "`{`".to_owned(),
        TokenKind::RBrace => "`}`".to_owned(),
        TokenKind::LParen => "`(`".to_owned(),
        TokenKind::RParen => "`)`".to_owned(),
        TokenKind::LtLParen => "`<(`".to_owned(),
        TokenKind::RParenGt => "`)>`".to_owned(),
    }
}

pub(crate) fn is_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub(crate) fn is_label(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

pub(crate) fn is_record_field(s: &str) -> bool {
    let mut bytes = s.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9'))
}

pub(crate) fn is_bare_map_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn is_uint(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_duration(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut saw_any = false;
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return false;
        }
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        if !matches!(unit, "d" | "h" | "m" | "s" | "ms" | "us" | "ns") {
            return false;
        }
        saw_any = true;
    }
    saw_any
}

pub(crate) fn is_ref(s: &str) -> bool {
    if !s.contains("{{") {
        return is_name(s);
    }
    let mut i = 0usize;
    while i < s.len() {
        if s[i..].starts_with("{{") {
            let Some(end) = s[i + 2..].find("}}") else {
                return false;
            };
            let inner = &s[i + 2..i + 2 + end];
            if !is_name(inner) {
                return false;
            }
            i += 2 + end + 2;
        } else {
            let b = s.as_bytes()[i];
            if !matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-') {
                return false;
            }
            i += 1;
        }
    }
    !s.is_empty()
}
