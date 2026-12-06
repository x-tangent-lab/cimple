//! Whether the path of a file matches a pattern.

/// One piece of a pattern.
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

/// Whether `path`, written from the root of its repository with `/` between
/// its folders, matches `pattern` as a whole.
///
/// `*` stands for any characters but `/`, and `**` for any characters. `**/`
/// where the name of a folder would start stands for any number of folders,
/// none included: `**/notes.md` matches `notes.md` and `a/b/notes.md`. Every
/// other character stands for itself.
pub(crate) fn matches(pattern: &str, path: &str) -> bool {
    let path: Vec<char> = path.chars().collect();
    let end = path.len();
    // The places of the path that the pieces read so far can lead to.
    let mut reached = vec![false; end + 1];
    reached[0] = true;
    for piece in pieces(pattern) {
        let mut next = vec![false; end + 1];
        for from in (0..=end).filter(|&from| reached[from]) {
            match piece {
                Piece::Character(character) => {
                    if path.get(from) == Some(&character) {
                        next[from + 1] = true;
                    }
                }
                Piece::Name => {
                    let name = path[from..].iter().take_while(|&&one| one != '/').count();
                    next[from..=from + name].fill(true);
                }
                Piece::Anything => next[from..].fill(true),
                Piece::Folders => {
                    next[from] = true;
                    for to in from + 1..=end {
                        next[to] |= path[to - 1] == '/';
                    }
                }
            }
        }
        reached = next;
    }
    reached[end]
}

/// The pieces of a pattern, in its order.
fn pieces(pattern: &str) -> Vec<Piece> {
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
        pieces.push(piece);
        rest = &rest[read..];
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::matches;

    /// Each pattern with paths that match it, then paths that do not.
    #[test]
    fn a_pattern_matches_whole_paths_only() {
        let cases: [(&str, &[&str], &[&str]); 12] = [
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
        ];
        for (pattern, matching, others) in cases {
            for path in matching {
                assert!(matches(pattern, path), "{pattern} matches {path}");
            }
            for path in others {
                assert!(!matches(pattern, path), "{pattern} does not match {path}");
            }
        }
    }
}
