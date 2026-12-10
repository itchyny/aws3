//! The include and exclude filters of the files and the objects, matched in
//! the same way as `fnmatch` of Python.

use crate::cli::Filter;

/// The include and exclude filters, evaluated against the full paths like the
/// AWS CLI. Each pattern is joined to the root of the paths, and later
/// patterns take precedence over earlier ones. The AWS CLI matches the paths
/// against the patterns joined to both the source and the destination roots,
/// which excludes the source objects under the nested destination prefix by
/// the patterns of the destination.
pub struct Filters {
    local: Vec<Pattern>,
    s3: Vec<Pattern>,
}

/// The pattern with the literals that the matching paths contain, which
/// reject most of the paths without matching the whole pattern.
struct Pattern {
    include: bool,
    chars: Vec<char>,
    /// The literal prefix before the first wildcard, the literal suffix after
    /// the last wildcard, and the longest literal between the wildcards,
    /// where the closed classes are wildcards.
    prefix: String,
    suffix: String,
    middle: String,
}

impl Pattern {
    fn new(include: bool, pattern: String) -> Self {
        let chars: Vec<char> = pattern.chars().collect();
        let mut literals = vec![String::new()];
        let mut i = 0;
        while i < chars.len() {
            let end = match chars[i] {
                '*' | '?' => Some(i + 1),
                '[' => match_class(&chars, i, '\0').map(|(_, end)| end),
                _ => None,
            };
            if let Some(end) = end {
                literals.push(String::new());
                i = end;
            } else {
                literals.last_mut().expect("a literal").push(chars[i]);
                i += 1;
            }
        }
        let prefix = literals.remove(0);
        let suffix = literals.pop().unwrap_or_default();
        let middle = literals
            .into_iter()
            .max_by_key(String::len)
            .unwrap_or_default();
        Self {
            include,
            chars,
            prefix,
            suffix,
            middle,
        }
    }
}

impl Filters {
    /// Creates the filters, where the root is the local directory or the
    /// `bucket/prefix` of S3, with the separator of the paths.
    pub fn new(filters: &[Filter], root: &str) -> Self {
        let patterns: Vec<(bool, String)> = filters
            .iter()
            .rev()
            .map(|filter| match filter {
                Filter::Include(pattern) => (true, join(root, pattern)),
                Filter::Exclude(pattern) => (false, join(root, pattern)),
            })
            .collect();
        let convert = |from: char, to: char| {
            patterns
                .iter()
                .map(|(include, pattern)| {
                    Pattern::new(*include, pattern.replace(from, &to.to_string()))
                })
                .collect()
        };
        Self {
            local: convert('/', std::path::MAIN_SEPARATOR),
            s3: convert(std::path::MAIN_SEPARATOR, '/'),
        }
    }

    /// Returns whether the path under the root is included, where the path is
    /// local or `bucket/key` of S3.
    pub fn is_included(&self, path: &str, is_local: bool) -> bool {
        let patterns = if is_local { &self.local } else { &self.s3 };
        let mut name: Option<Vec<char>> = None;
        for pattern in patterns {
            // The literals reject most of the paths without matching.
            if !path.starts_with(&pattern.prefix)
                || !path.ends_with(&pattern.suffix)
                || !path.contains(&pattern.middle)
            {
                continue;
            }
            let name = name.get_or_insert_with(|| path.chars().collect());
            // The literal prefix is already matched.
            let skip = pattern.prefix.chars().count();
            if fnmatch(&name[skip..], &pattern.chars[skip..]) {
                return pattern.include;
            }
        }
        true
    }
}

/// Joins the pattern to the root in the same way as `os.path.join` of Python,
/// where `*`, `?` and `[` of the root are escaped like `glob.escape`, so that
/// the root matches itself (the AWS CLI does not escape them, so the filters
/// under a directory like `[b]` do not match its files).
fn join(root: &str, pattern: &str) -> String {
    if pattern.starts_with('/') || root.is_empty() {
        return pattern.to_owned();
    }
    let mut joined = String::with_capacity(root.len() + pattern.len() + 1);
    for ch in root.chars() {
        if matches!(ch, '*' | '?' | '[') {
            joined.extend(['[', ch, ']']);
        } else {
            joined.push(ch);
        }
    }
    if !root.ends_with(['/', std::path::MAIN_SEPARATOR]) {
        joined.push(std::path::MAIN_SEPARATOR);
    }
    joined.push_str(pattern);
    joined
}

/// Matches the name against the shell-style pattern in the same way as
/// `fnmatch.fnmatchcase` of Python, where `*` also matches `/`.
fn fnmatch(name: &[char], pattern: &[char]) -> bool {
    let (mut n, mut p) = (0, 0);
    // The positions to retry from when the last `*` matches one more char.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
                continue;
            }
            Some('?') => {
                n += 1;
                p += 1;
                continue;
            }
            Some('[') => {
                if let Some((matched, end)) = match_class(pattern, p, name[n]) {
                    if matched {
                        n += 1;
                        p = end;
                        continue;
                    }
                } else if name[n] == '[' {
                    n += 1;
                    p += 1;
                    continue;
                }
            }
            Some(&c) if c == name[n] => {
                n += 1;
                p += 1;
                continue;
            }
            _ => {}
        }
        match &mut star {
            Some((star_p, star_n)) => {
                *star_n += 1;
                n = *star_n;
                p = *star_p + 1;
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Matches the char against the class starting at `[`, and returns whether it
/// matched and the index after the class, or `None` if the class is not closed.
fn match_class(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(pattern.get(i), Some('!'));
    if negate {
        i += 1;
    }
    // A `]` right after `[` or `[!` is a literal.
    let first = i;
    let mut matched = false;
    loop {
        let &current = pattern.get(i)?;
        if current == ']' && i > first {
            return Some((matched != negate, i + 1));
        }
        if pattern.get(i + 1) == Some(&'-') && pattern.get(i + 2).is_some_and(|&end| end != ']') {
            let end = pattern[i + 2];
            matched |= current <= c && c <= end;
            i += 3;
        } else {
            matched |= current == c;
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnmatch(name: &str, pattern: &str) -> bool {
        let chars = |text: &str| text.chars().collect::<Vec<_>>();
        super::fnmatch(&chars(name), &chars(pattern))
    }

    #[test]
    fn fnmatch_patterns() {
        assert!(fnmatch("/a/b.txt", "/a/*"));
        assert!(fnmatch("/a/b/c.txt", "/a/*.txt"));
        assert!(!fnmatch("/a/b/c.txt", "/a/*.log"));
        assert!(fnmatch("abc", "a?c"));
        assert!(!fnmatch("ac", "a?c"));
        assert!(fnmatch("a1", "a[0-9]"));
        assert!(!fnmatch("ab", "a[0-9]"));
        assert!(fnmatch("ab", "a[!0-9]"));
        assert!(fnmatch("a]", "a[]]"));
        assert!(fnmatch("a[", "a["));
        assert!(fnmatch("a-", "a[a-]"));
        assert!(fnmatch("", "*"));
        assert!(fnmatch("abc", "*b*"));
        assert!(!fnmatch("abc", "*d*"));
        assert!(fnmatch("aXbXc", "a*b*c"));
        assert!(!fnmatch("ABC", "abc"));
    }

    // The roots of the local paths assume Unix.
    #[cfg(unix)]
    #[test]
    fn filters_later_wins() {
        let filters = Filters::new(
            &[
                Filter::Exclude("*".into()),
                Filter::Include("*.json".into()),
            ],
            "/src",
        );
        assert!(filters.is_included("/src/sub/b.json", true));
        assert!(!filters.is_included("/src/a.txt", true));
        let filters = Filters::new(&[Filter::Exclude("sub/*".into())], "bucket/rec");
        assert!(filters.is_included("bucket/rec/a.txt", false));
        assert!(!filters.is_included("bucket/rec/sub/b.json", false));
    }

    #[test]
    fn filters_literals() {
        let excluded = |pattern: &str, root: &str, path: &str| {
            !Filters::new(&[Filter::Exclude(pattern.into())], root).is_included(path, false)
        };
        // The prefix, the middle and the suffix.
        assert!(excluded(
            "*/tmp/*.log",
            "bucket/rec",
            "bucket/rec/a/tmp/b.log"
        ));
        assert!(!excluded(
            "*/tmp/*.log",
            "bucket/rec",
            "bucket/rec/a/tmp/b.txt"
        ));
        assert!(!excluded("*/tmp/*.log", "bucket/rec", "bucket/rec/a/b.log"));
        // The closed classes are wildcards, and the unclosed one is literal.
        assert!(excluded("[ab]*.log", "bucket/rec", "bucket/rec/a1.log"));
        assert!(!excluded("[ab]*.log", "bucket/rec", "bucket/rec/c1.log"));
        assert!(!excluded("[ab]*.log", "bucket/rec", "bucket/rec/a1.txt"));
        assert!(excluded("*.[ch]", "bucket/rec", "bucket/rec/a.c"));
        assert!(!excluded("*.[ch]", "bucket/rec", "bucket/rec/a.x"));
        assert!(excluded("*/[!0-9]x/*", "bucket/rec", "bucket/rec/a/bx/c"));
        assert!(!excluded("*/[!0-9]x/*", "bucket/rec", "bucket/rec/a/1x/c"));
        assert!(excluded("*[]]x", "bucket/rec", "bucket/rec/a]x"));
        assert!(excluded("a[*.txt", "bucket/rec", "bucket/rec/a[b.txt"));
        assert!(!excluded("a[*.txt", "bucket/rec", "bucket/rec/ab.txt"));
        // The middle and the suffix separated by `?`.
        assert!(excluded(
            "*/a?c/*.log",
            "bucket/rec",
            "bucket/rec/x/abc/y.log"
        ));
        assert!(!excluded(
            "*/a?c/*.log",
            "bucket/rec",
            "bucket/rec/x/abd/y.log"
        ));
        assert!(!excluded(
            "*/a?c/*.log",
            "bucket/rec",
            "bucket/rec/x/ac/y.log"
        ));
        // The prefix and the suffix overlapping in the path.
        assert!(excluded("ab*b", "bucket/rec", "bucket/rec/abb"));
        assert!(!excluded("ab*b", "bucket/rec", "bucket/rec/ab"));
        // The non-ASCII prefix skipped by the chars.
        assert!(excluded("x?", "bucket/日本", "bucket/日本/x語"));
        assert!(!excluded("x?", "bucket/日本", "bucket/日本/y語"));
        assert!(excluded("*語.txt", "bucket/日本", "bucket/日本/a/語.txt"));
    }

    // The roots of the local paths assume Unix.
    #[cfg(unix)]
    #[test]
    fn filters_escaped_roots() {
        let filters = Filters::new(&[Filter::Exclude("x".into())], "/src/[b]");
        assert!(!filters.is_included("/src/[b]/x", true));
        assert!(filters.is_included("/src/b/x", true));
        let filters = Filters::new(&[Filter::Exclude("x".into())], "bucket/a*?/");
        assert!(!filters.is_included("bucket/a*?/x", false));
        assert!(filters.is_included("bucket/abc/x", false));
    }
}
