//! Line- and column-tracked lexer for `.cimple` files: consistent-space
//! indentation, trivia/comment attachment, `$` / `$:` / `$ [...]` commands,
//! dedicated path literals, quoted strings, bare words, and bracket tokens.

use super::{CommentLine, DslError, PathLiteral, PathPrefix, Span, Trivia};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TokenKind {
    Indent,
    Dedent,
    Newline,
    Eof,
    Word(String),
    String(String),
    Path(PathLiteral),
    /// Single-line shell command (`$ cmd`).
    CommandLine(String),
    /// Multi-line dedented shell script (`$:\n  ...`).
    CommandBlock(String),
    /// Leading `$` starting a `$ ["prog", ...]` argv list.
    Dollar,
    Colon,
    Eq,
    Comma,
    At,
    Plus,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    LParen,
    RParen,
    /// `<(` opening a `needs` or `follows` dependency list.
    LtLParen,
    /// `)>` closing a `needs` or `pulls` dependency list.
    RParenGt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub trivia: Trivia,
    pub trailing_comment: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingComment {
    indent: usize,
    text: String,
    blank_before: bool,
}

/// Tokenizes `src` into a lossless token stream with attached comment trivia,
/// or returns every lexical error found.
pub(crate) fn lex(src: &str) -> Result<Vec<Token>, Vec<DslError>> {
    let mut lexer = Lexer::new(src);
    lexer.run();
    if lexer.errors.is_empty() {
        Ok(lexer.tokens)
    } else {
        Err(lexer.errors)
    }
}

struct Lexer<'a> {
    src: &'a str,
    lines: Vec<(usize, &'a str)>,
    line_idx: usize,
    indent_stack: Vec<usize>,
    open_brackets: Vec<(char, Span)>,
    pending_comments: Vec<PendingComment>,
    pending_blank: bool,
    tokens: Vec<Token>,
    errors: Vec<DslError>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        let mut lines = Vec::new();
        let mut offset = 0usize;
        for raw in src.split('\n') {
            lines.push((offset, raw));
            offset += raw.len() + 1;
        }
        // Drop the trailing empty slice after a final `\n` so we don't emit
        // a phantom blank line at EOF.
        if src.ends_with('\n') && !lines.is_empty() {
            lines.pop();
        }
        Self {
            src,
            lines,
            line_idx: 0,
            indent_stack: vec![0],
            open_brackets: Vec::new(),
            pending_comments: Vec::new(),
            pending_blank: false,
            tokens: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn run(&mut self) {
        while self.line_idx < self.lines.len() {
            let line_num = self.line_idx + 1;
            let (line_start, raw) = self.lines[self.line_idx];
            self.line_idx += 1;

            let line = if let Some(stripped) = raw.strip_suffix('\r') {
                self.errors.push(DslError::new(
                    line_num,
                    stripped.chars().count() + 1,
                    line_start + stripped.len(),
                    "carriage return (`\\r`) is not allowed; use Unix line endings (`\\n`)",
                ));
                stripped
            } else if let Some(pos) = raw.find('\r') {
                let col = raw[..pos].chars().count() + 1;
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    line_start + pos,
                    "carriage return (`\\r`) is not allowed; use Unix line endings (`\\n`)",
                ));
                raw
            } else {
                raw
            };

            let (indent, first_non_ws) = self.scan_leading_ws(line, line_num, line_start);
            let rest = &line[first_non_ws..];

            if rest.is_empty() {
                self.pending_blank = true;
                continue;
            }
            if rest.starts_with('#') {
                self.pending_comments.push(PendingComment {
                    indent,
                    text: rest.trim_end_matches([' ', '\t']).to_owned(),
                    blank_before: self.pending_blank,
                });
                self.pending_blank = false;
                continue;
            }

            if self.open_brackets.is_empty() {
                self.handle_indentation(indent, line_num, line_start + first_non_ws);
                if rest.starts_with('$') {
                    self.lex_dollar_line(indent, rest, line_num, line_start + first_non_ws);
                    continue;
                }
            }

            self.lex_structure_line(rest, line_num, line_start + first_non_ws, first_non_ws + 1);
        }

        // Unclosed brackets point back to their opening token.
        for &(ch, sp) in &self.open_brackets {
            self.errors.push(DslError::new(
                sp.line,
                sp.column,
                sp.start,
                format!("unclosed `{ch}`"),
            ));
        }

        let eof_line = self.lines.len().max(1);
        let eof_span = Span {
            start: self.src.len(),
            line: eof_line,
            column: 1,
        };
        while self.indent_stack.len() > 1 {
            let closed = self.indent_stack.pop().expect("len > 1");
            let inside = self.take_comments_for_closed_block(closed);
            self.tokens.push(Token {
                kind: TokenKind::Dedent,
                span: eof_span,
                trivia: Trivia {
                    leading: inside,
                    blank_before: false,
                },
                trailing_comment: None,
            });
        }

        let trailing = self.take_all_pending_trivia();
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: eof_span,
            trivia: trailing,
            trailing_comment: None,
        });
    }

    fn scan_leading_ws(
        &mut self,
        line: &str,
        line_num: usize,
        line_start: usize,
    ) -> (usize, usize) {
        let mut spaces = 0usize;
        let mut reported_tab = false;
        for (i, ch) in line.char_indices() {
            match ch {
                ' ' => {
                    spaces += 1;
                }
                '\t' => {
                    if !reported_tab {
                        self.errors.push(DslError::new(
                            line_num,
                            i + 1,
                            line_start + i,
                            "tabs are not allowed in indentation; use spaces",
                        ));
                        reported_tab = true;
                    }
                    spaces += 1;
                }
                _ => {
                    return (spaces, i);
                }
            }
        }
        (spaces, line.len())
    }

    fn handle_indentation(&mut self, indent: usize, line_num: usize, offset: usize) {
        let span = Span {
            start: offset,
            line: line_num,
            column: indent + 1,
        };
        let top = *self.indent_stack.last().expect("non-empty");
        if indent > top {
            self.indent_stack.push(indent);
            self.tokens.push(Token {
                kind: TokenKind::Indent,
                span,
                trivia: Trivia::empty(),
                trailing_comment: None,
            });
        } else if indent < top {
            while let Some(&level) = self.indent_stack.last() {
                if level > indent {
                    self.indent_stack.pop();
                    let inside = self.take_comments_for_closed_block(level);
                    self.tokens.push(Token {
                        kind: TokenKind::Dedent,
                        span,
                        trivia: Trivia {
                            leading: inside,
                            blank_before: false,
                        },
                        trailing_comment: None,
                    });
                } else {
                    break;
                }
            }
            let expected = *self.indent_stack.last().expect("non-empty");
            if expected != indent {
                self.errors.push(DslError::new(
                    line_num,
                    indent + 1,
                    offset,
                    format!("inconsistent indentation: expected {expected} spaces, found {indent}"),
                ));
            }
        }
    }

    /// Takes leading pending comments that belong inside a closing block at
    /// `closed_level` (comments at the front with `indent >= closed_level`
    /// before any comment at a shallower level).
    fn take_comments_for_closed_block(&mut self, closed_level: usize) -> Vec<CommentLine> {
        let split = self
            .pending_comments
            .iter()
            .take_while(|c| c.indent >= closed_level)
            .count();
        if split == 0 {
            return Vec::new();
        }
        self.pending_comments
            .drain(..split)
            .map(|c| CommentLine {
                text: c.text,
                blank_before: c.blank_before,
            })
            .collect()
    }

    fn take_all_pending_trivia(&mut self) -> Trivia {
        let leading = self
            .pending_comments
            .drain(..)
            .map(|c| CommentLine {
                text: c.text,
                blank_before: c.blank_before,
            })
            .collect();
        let blank_before = self.pending_blank;
        self.pending_blank = false;
        Trivia {
            leading,
            blank_before,
        }
    }

    fn lex_dollar_line(&mut self, cmd_indent: usize, rest: &str, line_num: usize, offset: usize) {
        let span = Span {
            start: offset,
            line: line_num,
            column: cmd_indent + 1,
        };
        let after = &rest[1..];

        // `$:` multi-line shell script block.
        if let Some(after_colon) = after.strip_prefix(':') {
            let trimmed = after_colon.trim_start_matches(' ');
            let trailing_comment = if trimmed.is_empty() {
                None
            } else if trimmed.starts_with('#') {
                Some(trimmed.trim_end_matches([' ', '\t']).to_owned())
            } else {
                let col = cmd_indent + 3 + (after_colon.len() - trimmed.len());
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    offset + 2 + (after_colon.len() - trimmed.len()),
                    "nothing is allowed after `$:` on the same line; put shell commands on indented lines below",
                ));
                None
            };
            let trivia = self.take_all_pending_trivia();
            let text = self.consume_verbatim_block(cmd_indent, span);
            self.tokens.push(Token {
                kind: TokenKind::CommandBlock(text),
                span,
                trivia,
                trailing_comment,
            });
            return;
        }

        // Bare `$` at end of line (retired syntax).
        if after.trim_matches([' ', '\t']).is_empty() {
            let _ = self.take_all_pending_trivia();
            self.errors.push(DslError::new(
                line_num,
                cmd_indent + 1,
                offset,
                "expected a space and command after `$`, or `$:` for a multi-line shell script",
            ));
            return;
        }

        // `$` without a following space (`$echo`).
        let Some(cmd_rest) = after.strip_prefix(' ') else {
            let _ = self.take_all_pending_trivia();
            self.errors.push(DslError::new(
                line_num,
                cmd_indent + 2,
                offset + 1,
                "expected a space after `$` (write `$ <command>` or `$:`)",
            ));
            return;
        };

        // `$  cmd` or `$\tcmd`.
        if cmd_rest.starts_with([' ', '\t']) {
            let _ = self.take_all_pending_trivia();
            self.errors.push(DslError::new(
                line_num,
                cmd_indent + 3,
                offset + 2,
                "expected a single space after `$` (use `$:` or `run = [...]` for leading whitespace)",
            ));
            return;
        }

        // `$ [...]` no-shell exec argument list.
        if cmd_rest.starts_with('[') {
            let trivia = self.take_all_pending_trivia();
            self.tokens.push(Token {
                kind: TokenKind::Dollar,
                span,
                trivia,
                trailing_comment: None,
            });
            self.lex_structure_line(cmd_rest, line_num, offset + 2, cmd_indent + 3);
            return;
        }

        // Single-line `$ cmd` shell text.
        if cmd_rest.ends_with([' ', '\t']) {
            self.errors.push(DslError::new(
                line_num,
                cmd_indent + 2 + cmd_rest.chars().count(),
                offset + 2 + cmd_rest.len().saturating_sub(1),
                "trailing whitespace at end of `$` command; remove it or use `run = [...]` if intentional",
            ));
        }
        if let Some((i, ch)) = cmd_rest
            .char_indices()
            .find(|&(_, c)| c.is_control() && c != '\t')
        {
            self.errors.push(DslError::new(
                line_num,
                cmd_indent + 3 + cmd_rest[..i].chars().count(),
                offset + 2 + i,
                format!(
                    "control character `U+{:04X}` in `$` command; use `run = [...]`",
                    ch as u32
                ),
            ));
        }
        let trivia = self.take_all_pending_trivia();
        self.tokens.push(Token {
            kind: TokenKind::CommandLine(cmd_rest.to_owned()),
            span,
            trivia,
            trailing_comment: None,
        });
    }

    fn consume_verbatim_block(&mut self, cmd_indent: usize, header_span: Span) -> String {
        let mut block_indent: Option<usize> = None;
        let mut collected: Vec<String> = Vec::new();
        let mut pending_blanks = 0usize;

        while self.line_idx < self.lines.len() {
            let line_num = self.line_idx + 1;
            let (line_start, raw) = self.lines[self.line_idx];
            let line = if let Some(stripped) = raw.strip_suffix('\r') {
                self.errors.push(DslError::new(
                    line_num,
                    stripped.chars().count() + 1,
                    line_start + stripped.len(),
                    "carriage return (`\\r`) is not allowed; use Unix line endings (`\\n`)",
                ));
                stripped
            } else {
                raw
            };

            // Blank line (empty or spaces only).
            if line.bytes().all(|b| b == b' ') {
                if let Some(bi) = block_indent {
                    if !line.is_empty() && line.len() > bi {
                        self.errors.push(DslError::new(
                            line_num,
                            line.len(),
                            line_start + line.len() - 1,
                            "whitespace-only line inside `$:` block; remove trailing spaces or use `run = [...]`",
                        ));
                    }
                    pending_blanks += 1;
                    self.line_idx += 1;
                    continue;
                } else {
                    // Blank lines immediately after `$:` before first non-blank line.
                    self.line_idx += 1;
                    continue;
                }
            }

            // Count leading spaces up to block_indent (or until first non-space).
            let mut spaces = 0usize;
            let mut hit_tab_at: Option<usize> = None;
            for (i, ch) in line.char_indices() {
                if ch == ' ' {
                    spaces += 1;
                    if block_indent.is_some_and(|bi| spaces == bi) {
                        break;
                    }
                } else {
                    if ch == '\t' {
                        hit_tab_at = Some(i);
                    }
                    break;
                }
            }

            if let Some(bi) = block_indent {
                if spaces < bi {
                    if let Some(tab_i) = hit_tab_at
                        && tab_i >= cmd_indent
                    {
                        self.errors.push(DslError::new(
                            line_num,
                            tab_i + 1,
                            line_start + tab_i,
                            "tabs are not allowed in indentation of `$:` block; use spaces",
                        ));
                    }
                    if spaces <= cmd_indent && hit_tab_at.is_none() {
                        // Block ended cleanly; put trailing blank lines back as blank trivia.
                        if pending_blanks > 0 {
                            self.pending_blank = true;
                        }
                        break;
                    }
                    self.errors.push(DslError::new(
                        line_num,
                        spaces + 1,
                        line_start + spaces,
                        format!(
                            "line is less indented than the first line of this `$:` block \
                             (expected at least {bi} spaces, found {spaces})"
                        ),
                    ));
                    break;
                }
            } else {
                if let Some(tab_i) = hit_tab_at {
                    self.errors.push(DslError::new(
                        line_num,
                        tab_i + 1,
                        line_start + tab_i,
                        "tabs are not allowed in indentation of `$:` block; use spaces",
                    ));
                    self.line_idx += 1;
                    continue;
                }
                if spaces <= cmd_indent {
                    // No indented line followed `$:`!
                    break;
                }
                block_indent = Some(spaces);
            }

            let bi = block_indent.expect("set above");
            self.line_idx += 1;
            for _ in 0..pending_blanks {
                collected.push(String::new());
            }
            pending_blanks = 0;

            let text = &line[bi..];
            if text.ends_with([' ', '\t']) {
                self.errors.push(DslError::new(
                    line_num,
                    bi + text.chars().count(),
                    line_start + bi + text.len().saturating_sub(1),
                    "trailing whitespace inside `$:` block; remove it or use `run = [...]` if intentional",
                ));
            }
            if let Some((i, ch)) = text
                .char_indices()
                .find(|&(_, c)| c.is_control() && c != '\t')
            {
                self.errors.push(DslError::new(
                    line_num,
                    bi + 1 + text[..i].chars().count(),
                    line_start + bi + i,
                    format!(
                        "control character `U+{:04X}` inside `$:` block; use `run = [...]`",
                        ch as u32
                    ),
                ));
            }
            collected.push(text.to_owned());
        }

        if collected.is_empty() {
            self.errors.push(DslError::new(
                header_span.line,
                header_span.column,
                header_span.start,
                "expected at least one indented command line after `$:`",
            ));
        }
        collected.join("\n")
    }

    fn lex_structure_line(
        &mut self,
        rest: &str,
        line_num: usize,
        base_offset: usize,
        base_col: usize,
    ) {
        let bytes = rest.as_bytes();
        let mut i = 0usize;
        let mut col = base_col;
        let mut emitted_on_line = false;
        let mut line_comment: Option<String> = None;

        while i < bytes.len() {
            let b = bytes[i];
            if b == b' ' {
                i += 1;
                col += 1;
                continue;
            }
            if b == b'\t' {
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    base_offset + i,
                    "tabs are not allowed; use spaces",
                ));
                i += 1;
                col += 1;
                continue;
            }
            if b == b'#' {
                line_comment = Some(rest[i..].trim_end_matches([' ', '\t']).to_owned());
                break;
            }

            let span = Span {
                start: base_offset + i,
                line: line_num,
                column: col,
            };

            // Dedicated path literals: `./...`, `../...`, `/...`.
            if let Some((prefix, plen)) = match_path_prefix(&rest[i..]) {
                let (path, consumed, cols) = self.scan_path(&rest[i + plen..], prefix, plen, span);
                self.emit_token(TokenKind::Path(path), span);
                emitted_on_line = true;
                i += consumed;
                col += cols;
                continue;
            }

            // Quoted string literal.
            if b == b'"' {
                let (text, consumed, cols) = self.scan_quoted_string(&rest[i..], span);
                self.emit_token(TokenKind::String(text), span);
                emitted_on_line = true;
                i += consumed;
                col += cols;
                continue;
            }

            // `<(` opening `needs` / `follows`.
            if b == b'<' {
                if bytes.get(i + 1) == Some(&b'(') {
                    self.open_brackets.push(('(', span));
                    self.emit_token(TokenKind::LtLParen, span);
                    emitted_on_line = true;
                    i += 2;
                    col += 2;
                } else {
                    self.errors.push(DslError::new(
                        line_num,
                        col,
                        span.start,
                        "expected `(` immediately after `<` (write `<(...)` or `<(...)>`)",
                    ));
                    i += 1;
                    col += 1;
                }
                continue;
            }

            // `)` or `)>`.
            if b == b')' {
                self.pop_bracket('(', ')', span);
                if bytes.get(i + 1) == Some(&b'>') {
                    self.emit_token(TokenKind::RParenGt, span);
                    i += 2;
                    col += 2;
                } else {
                    self.emit_token(TokenKind::RParen, span);
                    i += 1;
                    col += 1;
                }
                emitted_on_line = true;
                continue;
            }

            if b == b'>' {
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    span.start,
                    "unexpected `>`; write `(...)>` or `<(...)>` with no space before `>`",
                ));
                i += 1;
                col += 1;
                continue;
            }

            if b == b'~' {
                let msg = if bytes.get(i + 1) == Some(&b'(') {
                    "`~(...)` is not used; write `(...)` for a wait-only dependency"
                } else {
                    "unexpected `~`; wait-only dependencies are written `(...)`"
                };
                self.errors
                    .push(DslError::new(line_num, col, span.start, msg));
                i += 1;
                col += 1;
                continue;
            }

            if b == b'!' {
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    span.start,
                    "`!` is not a `.cimple` operator; use `not` for file exclusions (e.g. `not ./docs/**`)",
                ));
                i += 1;
                col += 1;
                continue;
            }

            if b == b'.' {
                self.errors.push(DslError::new(
                    line_num,
                    col,
                    span.start,
                    "paths start with `./`, `../`, or `/` (for the repository root, write `./`)",
                ));
                i += 1;
                col += 1;
                continue;
            }

            // Single-character structure tokens (checking `{{` before `{`).
            if b == b'{' && bytes.get(i + 1) != Some(&b'{') {
                self.open_brackets.push(('{', span));
                self.emit_token(TokenKind::LBrace, span);
                emitted_on_line = true;
                i += 1;
                col += 1;
                continue;
            }
            match b {
                b'[' => {
                    self.open_brackets.push(('[', span));
                    self.emit_token(TokenKind::LBracket, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b']' => {
                    self.pop_bracket('[', ']', span);
                    self.emit_token(TokenKind::RBracket, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b'}' => {
                    self.pop_bracket('{', '}', span);
                    self.emit_token(TokenKind::RBrace, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b'(' => {
                    self.open_brackets.push(('(', span));
                    self.emit_token(TokenKind::LParen, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b':' => {
                    self.emit_token(TokenKind::Colon, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b'=' => {
                    self.emit_token(TokenKind::Eq, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b',' => {
                    self.emit_token(TokenKind::Comma, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b'@' => {
                    self.emit_token(TokenKind::At, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                b'+' => {
                    self.emit_token(TokenKind::Plus, span);
                    emitted_on_line = true;
                    i += 1;
                    col += 1;
                    continue;
                }
                _ => {}
            }

            // Bare word (letters, digits, `_`, `-`, `{{...}}`).
            if is_word_start(&rest[i..]) {
                let (word, consumed, cols) = self.scan_word(&rest[i..], span);
                // Catch forgotten `./` on paths like `src/**` or `README.md`.
                if matches!(bytes.get(i + consumed), Some(b'/' | b'.')) {
                    let mut end = i + consumed;
                    while end < bytes.len()
                        && !matches!(
                            bytes[end],
                            b' ' | b'\t' | b',' | b']' | b'}' | b')' | b'#' | b':'
                        )
                    {
                        end += 1;
                    }
                    let full = &rest[i..end];
                    self.errors.push(DslError::new(
                        line_num,
                        col,
                        span.start,
                        format!("paths must start with `./`, `../`, or `/` (write `./{full}`)"),
                    ));
                    col += rest[i..end].chars().count();
                    i = end;
                    continue;
                }
                self.emit_token(TokenKind::Word(word), span);
                emitted_on_line = true;
                i += consumed;
                col += cols;
                continue;
            }

            // Unexpected character.
            let ch = rest[i..].chars().next().expect("non-empty");
            self.errors.push(DslError::new(
                line_num,
                col,
                span.start,
                format!("unexpected character `{ch}`"),
            ));
            i += ch.len_utf8();
            col += 1;
        }

        if self.open_brackets.is_empty() {
            if emitted_on_line {
                let nl_span = Span {
                    start: base_offset + rest.len(),
                    line: line_num,
                    column: col,
                };
                self.tokens.push(Token {
                    kind: TokenKind::Newline,
                    span: nl_span,
                    trivia: Trivia::empty(),
                    trailing_comment: line_comment,
                });
            }
        } else if let Some(comment) = line_comment {
            if emitted_on_line
                && let Some(last) = self.tokens.last_mut()
                && last.trailing_comment.is_none()
            {
                last.trailing_comment = Some(comment);
            } else {
                self.pending_comments.push(PendingComment {
                    indent: 0,
                    text: comment,
                    blank_before: false,
                });
            }
        }
    }

    fn emit_token(&mut self, kind: TokenKind, span: Span) {
        let trivia = self.take_all_pending_trivia();
        self.tokens.push(Token {
            kind,
            span,
            trivia,
            trailing_comment: None,
        });
    }

    fn pop_bracket(&mut self, expected_open: char, close: char, span: Span) {
        match self.open_brackets.last().copied() {
            Some((open, _)) if open == expected_open => {
                self.open_brackets.pop();
            }
            Some((open, open_span)) => {
                self.errors.push(DslError::new(
                    span.line,
                    span.column,
                    span.start,
                    format!(
                        "mismatched `{close}` (expected closing bracket for `{open}` opened at {}:{})",
                        open_span.line, open_span.column
                    ),
                ));
            }
            None => {
                self.errors.push(DslError::new(
                    span.line,
                    span.column,
                    span.start,
                    format!("unexpected `{close}` with no matching `{expected_open}`"),
                ));
            }
        }
    }

    fn scan_path(
        &mut self,
        after_prefix: &str,
        prefix: PathPrefix,
        prefix_len: usize,
        span: Span,
    ) -> (PathLiteral, usize, usize) {
        if after_prefix.starts_with('"') {
            let quote_span = Span {
                start: span.start + prefix_len,
                line: span.line,
                column: span.column + prefix_len,
            };
            let (rest, q_bytes, q_cols) = self.scan_quoted_string(after_prefix, quote_span);
            return (
                PathLiteral {
                    prefix,
                    rest,
                    quoted: true,
                    span,
                },
                prefix_len + q_bytes,
                prefix_len + q_cols,
            );
        }

        let bytes = after_prefix.as_bytes();
        let mut i = 0usize;
        let mut cols = 0usize;
        while i < bytes.len() {
            if after_prefix[i..].starts_with("{{{{") {
                i += 4;
                cols += 4;
                continue;
            }
            if after_prefix[i..].starts_with("{{") {
                if let Some(rel_end) = after_prefix[i + 2..].find("}}") {
                    let seg = &after_prefix[i..i + 2 + rel_end + 2];
                    cols += seg.chars().count();
                    i += seg.len();
                    continue;
                } else {
                    self.errors.push(DslError::new(
                        span.line,
                        span.column + prefix_len + cols,
                        span.start + prefix_len + i,
                        "unclosed placeholder `{{` in path",
                    ));
                    cols += after_prefix[i..].chars().count();
                    i = bytes.len();
                    break;
                }
            }
            let ch = after_prefix[i..].chars().next().expect("non-empty");
            if ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, ',' | ']' | '}' | ')' | '#' | '"' | ':')
            {
                break;
            }
            i += ch.len_utf8();
            cols += 1;
        }
        let rest = after_prefix[..i].to_owned();
        (
            PathLiteral {
                prefix,
                rest,
                quoted: false,
                span,
            },
            prefix_len + i,
            prefix_len + cols,
        )
    }

    fn scan_quoted_string(&mut self, s: &str, span: Span) -> (String, usize, usize) {
        debug_assert!(s.starts_with('"'));
        let mut out = String::new();
        let mut chars = s[1..].char_indices().peekable();
        let mut col = span.column + 1;

        while let Some((rel, ch)) = chars.next() {
            let offset = span.start + 1 + rel;
            match ch {
                '"' => {
                    return (out, 1 + rel + 1, col - span.column + 1);
                }
                '\\' => {
                    col += 1;
                    let Some((esc_rel, esc)) = chars.next() else {
                        self.errors.push(DslError::new(
                            span.line,
                            col,
                            span.start + s.len(),
                            "unterminated escape sequence in string",
                        ));
                        return (out, s.len(), s.chars().count());
                    };
                    let esc_off = span.start + 1 + esc_rel;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut hex = String::with_capacity(4);
                            for _ in 0..4 {
                                if let Some((_, h)) = chars.next() {
                                    hex.push(h);
                                    col += 1;
                                }
                            }
                            if hex.len() != 4 {
                                self.errors.push(DslError::new(
                                    span.line,
                                    col,
                                    esc_off,
                                    "expected four hex digits after `\\u`",
                                ));
                                continue;
                            }
                            let Ok(code) = u32::from_str_radix(&hex, 16) else {
                                self.errors.push(DslError::new(
                                    span.line,
                                    col,
                                    esc_off,
                                    format!("invalid hex escape `\\u{hex}`"),
                                ));
                                continue;
                            };
                            if (0xD800..=0xDBFF).contains(&code) {
                                // UTF-16 high surrogate: expect `\uXXXX` low surrogate.
                                let low_ok = matches!(chars.next(), Some((_, '\\')))
                                    && matches!(chars.next(), Some((_, 'u')));
                                let mut low_hex = String::with_capacity(4);
                                if low_ok {
                                    col += 2;
                                    for _ in 0..4 {
                                        if let Some((_, h)) = chars.next() {
                                            low_hex.push(h);
                                            col += 1;
                                        }
                                    }
                                }
                                let low = u32::from_str_radix(&low_hex, 16).ok();
                                if let Some(lo) = low.filter(|&l| (0xDC00..=0xDFFF).contains(&l)) {
                                    let combined =
                                        0x10000 + (((code - 0xD800) << 10) | (lo - 0xDC00));
                                    if let Some(decoded) = char::from_u32(combined) {
                                        out.push(decoded);
                                        continue;
                                    }
                                }
                                self.errors.push(DslError::new(
                                    span.line,
                                    col,
                                    esc_off,
                                    format!("invalid Unicode surrogate escape `\\u{hex}`"),
                                ));
                            } else if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                            } else {
                                self.errors.push(DslError::new(
                                    span.line,
                                    col,
                                    esc_off,
                                    format!("invalid Unicode scalar value `\\u{hex}`"),
                                ));
                            }
                        }
                        other => {
                            self.errors.push(DslError::new(
                                span.line,
                                col,
                                esc_off,
                                format!("unknown escape sequence `\\{other}`"),
                            ));
                        }
                    }
                    col += 1;
                }
                c if c.is_control() => {
                    self.errors.push(DslError::new(
                        span.line,
                        col,
                        offset,
                        format!("unescaped control character `U+{:04X}` in string", c as u32),
                    ));
                    col += 1;
                }
                other => {
                    out.push(other);
                    col += 1;
                }
            }
        }

        self.errors.push(DslError::new(
            span.line,
            span.column,
            span.start,
            "unterminated string literal",
        ));
        (out, s.len(), s.chars().count())
    }

    fn scan_word(&mut self, s: &str, span: Span) -> (String, usize, usize) {
        let mut i = 0usize;
        let mut cols = 0usize;
        while i < s.len() {
            if s[i..].starts_with("{{{{") {
                i += 4;
                cols += 4;
                continue;
            }
            if s[i..].starts_with("{{") {
                if let Some(rel_end) = s[i + 2..].find("}}") {
                    let seg = &s[i..i + 2 + rel_end + 2];
                    cols += seg.chars().count();
                    i += seg.len();
                    continue;
                } else {
                    self.errors.push(DslError::new(
                        span.line,
                        span.column + cols,
                        span.start + i,
                        "unclosed placeholder `{{`",
                    ));
                    cols += s[i..].chars().count();
                    i = s.len();
                    break;
                }
            }
            let ch = s[i..].chars().next().expect("non-empty");
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                i += 1;
                cols += 1;
            } else {
                break;
            }
        }
        (s[..i].to_owned(), i, cols)
    }
}

fn match_path_prefix(s: &str) -> Option<(PathPrefix, usize)> {
    if s.starts_with("./") {
        Some((PathPrefix::DotSlash, 2))
    } else if s.starts_with("../") {
        Some((PathPrefix::DotDotSlash, 3))
    } else if s.starts_with('/') {
        Some((PathPrefix::Slash, 1))
    } else {
        None
    }
}

fn is_word_start(s: &str) -> bool {
    s.starts_with("{{")
        || s.as_bytes()
            .first()
            .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
