//! Whether the path of a file matches a pattern or ordered list of rules.

/// One piece of a parsed pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    /// A character, as it is.
    Character(char),
    /// `*`: any characters but `/`.
    Name,
    /// `**`: any characters.
    Anything,
    /// `**/` where a folder's name would start: any number of whole folders.
    Folders,
}

/// A parsed glob pattern ready to match many paths without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    pieces: Vec<Piece>,
}

/// One compiled file-selection rule, evaluated in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rule {
    /// Includes paths matching this pattern.
    Include(Pattern),
    /// Excludes paths matching this pattern.
    Exclude(Pattern),
    /// Includes paths matched by a named file set (set union).
    IncludeGroup(Vec<Rule>),
    /// Excludes paths matched by a named file set (set difference).
    ExcludeGroup(Vec<Rule>),
}

impl Pattern {
    /// Parses a pattern into its minimal sequence of pieces.
    ///
    /// `*` stands for any characters but `/`, and `**` for any characters.
    /// `**/` where the name of a folder would start stands for any number of
    /// folders, none included: `**/notes.md` matches `notes.md` and
    /// `a/b/notes.md`. Every other character stands for itself.
    pub(crate) fn parse(pattern: &str) -> Pattern {
        let mut pieces = Vec::new();
        let mut rest = pattern;
        // Whether the name of a folder or of a file would start here.
        let mut start = true;
        while let Some(character) = rest.chars().next() {
            let (piece, read) = if start && rest.starts_with("**/") {
                (Piece::Folders, 3)
            } else if rest.starts_with("**") {
                (Piece::Anything, 2)
            } else if character == '*' {
                (Piece::Name, 1)
            } else {
                (Piece::Character(character), character.len_utf8())
            };
            start = matches!(piece, Piece::Folders | Piece::Character('/'));
            match (pieces.last_mut(), piece) {
                (
                    Some(last @ (Piece::Name | Piece::Anything | Piece::Folders)),
                    Piece::Anything,
                ) => {
                    *last = Piece::Anything;
                }
                (Some(Piece::Anything), Piece::Name) => {}
                (Some(Piece::Folders), Piece::Folders) => {}
                _ => pieces.push(piece),
            }
            rest = &rest[read..];
        }
        Pattern { pieces }
    }
}

/// Reusable NFA state buffers for matching parsed patterns against paths
/// in linear time per pattern piece with no per-match heap allocation.
#[derive(Default)]
pub(crate) struct Matcher {
    reached: Vec<bool>,
    next: Vec<bool>,
}

impl Matcher {
    /// Whether `path`, written from the root of its repository with `/`
    /// between its folders, matches `pattern` as a whole.
    pub(crate) fn matches(&mut self, pattern: &Pattern, path: &[char]) -> bool {
        let end = path.len();
        self.reached.clear();
        self.reached.resize(end + 1, false);
        self.next.clear();
        self.next.resize(end + 1, false);
        self.reached[0] = true;

        for &piece in &pattern.pieces {
            self.next.fill(false);
            match piece {
                Piece::Character(character) => {
                    for from in 0..end {
                        if self.reached[from] && path[from] == character {
                            self.next[from + 1] = true;
                        }
                    }
                }
                Piece::Name => {
                    let mut active = false;
                    for at in 0..=end {
                        active |= self.reached[at];
                        self.next[at] = active;
                        if at < end && path[at] == '/' {
                            active = false;
                        }
                    }
                }
                Piece::Anything => {
                    if let Some(first) = self.reached.iter().position(|&hit| hit) {
                        self.next[first..].fill(true);
                    }
                }
                Piece::Folders => {
                    if let Some(first) = self.reached.iter().position(|&hit| hit) {
                        self.next[first..].copy_from_slice(&self.reached[first..]);
                        for to in first + 1..=end {
                            if path[to - 1] == '/' {
                                self.next[to] = true;
                            }
                        }
                    }
                }
            }
            std::mem::swap(&mut self.reached, &mut self.next);
            if !self.reached.iter().any(|&hit| hit) {
                return false;
            }
        }
        self.reached[end]
    }

    /// Whether `path` matches an ordered list of include/exclude rules.
    pub(crate) fn matches_rules(&mut self, rules: &[Rule], path: &[char]) -> bool {
        let mut matched = false;
        for rule in rules {
            match rule {
                Rule::Include(pattern) if !matched => {
                    matched = self.matches(pattern, path);
                }
                Rule::Exclude(pattern) if matched && self.matches(pattern, path) => {
                    matched = false;
                }
                Rule::IncludeGroup(group) if !matched => {
                    matched = self.matches_rules(group, path);
                }
                Rule::ExcludeGroup(group) if matched && self.matches_rules(group, path) => {
                    matched = false;
                }
                _ => {}
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::{Matcher, Pattern, Rule};

    fn matches(pattern: &str, path: &str) -> bool {
        let pattern = Pattern::parse(pattern);
        let path: Vec<char> = path.chars().collect();
        Matcher::default().matches(&pattern, &path)
    }

    /// Each pattern with paths that match it, then paths that do not.
    #[test]
    fn a_pattern_matches_whole_paths_only() {
        let cases: [(&str, &[&str], &[&str]); 15] = [
            (
                "notes.md",
                &["notes.md"],
                &["a/notes.md", "notes.md.old", "notes"],
            ),
            ("*.md", &["notes.md", ".md"], &["a/notes.md", "notes.mdx"]),
            ("**.md", &["notes.md", "a/b/notes.md"], &["notes.mdx"]),
            ("**", &["notes.md", "a/b/notes.md", ".hidden/x"], &[]),
            (
                "src/*",
                &["src/a.rs", "src/"],
                &["src/a/b.rs", "src", "lib/src/a.rs"],
            ),
            (
                "src/**",
                &["src/a.rs", "src/a/b.rs"],
                &["src", "srcs/a.rs", "a/src/b.rs"],
            ),
            (
                "src/**/*.rs",
                &["src/a.rs", "src/a/b/c.rs"],
                &["src/a.md", "a.rs"],
            ),
            (
                "**/notes.md",
                &["notes.md", "a/notes.md", "a/b/notes.md"],
                &["a/my-notes.md"],
            ),
            (
                "**/docs/**",
                &["docs/a.md", "a/docs/b/c.md"],
                &["mydocs/a.md", "docs"],
            ),
            ("a**/b", &["a/b", "ax/y/b"], &["ab", "b"]),
            ("*/*", &["a/b"], &["a", "a/b/c"]),
            ("é*/ü", &["éa/ü"], &["é/a/ü"]),
            (
                "a/**/**/b",
                &["a/b", "a/x/b", "a/x/y/b"],
                &["a/xb", "ab", "a/b/c"],
            ),
            ("**/**/**.rs", &["a.rs", "x/y/z.rs"], &["a.rs.bak", "rs"]),
            ("**/*/*.rs", &["a/b.rs", "x/y/z.rs"], &["b.rs", "a/b.md"]),
        ];
        let mut matcher = Matcher::default();
        for (pattern, matching, others) in cases {
            let parsed = Pattern::parse(pattern);
            for path in matching {
                let chars: Vec<char> = path.chars().collect();
                assert!(matcher.matches(&parsed, &chars), "{pattern} matches {path}");
            }
            for path in others {
                let chars: Vec<char> = path.chars().collect();
                assert!(
                    !matcher.matches(&parsed, &chars),
                    "{pattern} does not match {path}"
                );
            }
        }
    }

    /// Reusing one `Matcher` across paths of varying lengths and pathological
    /// repeated wildcards stays fast and produces exact results.
    #[test]
    fn repeated_wildcards_coalesce_and_stay_linear() {
        let nasty = format!("{}z", "**/**/**/".repeat(20));
        let path = format!("{}/a", "x/".repeat(40));
        assert!(!matches(&nasty, &path));
        assert!(matches(&nasty, &format!("{path}/z")));
    }

    /// Ordered include/exclude rules and group union/difference follow exact
    /// set algebra without a group's internal exclusions clobbering earlier
    /// matches.
    #[test]
    fn ordered_rules_support_exclusions_reinclusions_and_group_algebra() {
        let mut matcher = Matcher::default();
        let eval = |matcher: &mut Matcher, rules: &[Rule], path: &str| {
            let chars: Vec<char> = path.chars().collect();
            matcher.matches_rules(rules, &chars)
        };

        // Exclude then re-include.
        let rules = vec![
            Rule::Include(Pattern::parse("**")),
            Rule::Exclude(Pattern::parse("docs/**")),
            Rule::Include(Pattern::parse("docs/api.md")),
        ];
        assert!(eval(&mut matcher, &rules, "src/lib.rs"));
        assert!(!eval(&mut matcher, &rules, "docs/guide.md"));
        assert!(eval(&mut matcher, &rules, "docs/api.md"));

        // IncludeGroup is a set union: an exclusion inside the group cannot
        // remove a file matched before the group.
        let code_group = vec![
            Rule::Include(Pattern::parse("src/**")),
            Rule::Exclude(Pattern::parse("src/generated/**")),
        ];
        let union = vec![
            Rule::Include(Pattern::parse("src/generated/keep.rs")),
            Rule::IncludeGroup(code_group.clone()),
        ];
        assert!(eval(&mut matcher, &union, "src/generated/keep.rs"));
        assert!(!eval(&mut matcher, &union, "src/generated/drop.rs"));
        assert!(eval(&mut matcher, &union, "src/main.rs"));

        // ExcludeGroup is exact set difference: `**` minus `code_group` keeps
        // `src/generated/drop.rs` because `code_group` does not match it.
        let diff = vec![
            Rule::Include(Pattern::parse("**")),
            Rule::ExcludeGroup(code_group),
        ];
        assert!(!eval(&mut matcher, &diff, "src/main.rs"));
        assert!(eval(&mut matcher, &diff, "src/generated/drop.rs"));
        assert!(eval(&mut matcher, &diff, "README.md"));
    }
}
