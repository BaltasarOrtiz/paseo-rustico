//! Parsing one unified patch into the shape the changes panel reads.
//!
//! Git's patch is text meant for people, so the parser is deliberately defensive: it reads the
//! paths from the `rename from`/`rename to` records first, then from the `---`/`+++` records, and
//! only then from the `diff --git` line, which is the only record a binary patch has. The diff is
//! requested with `--src-prefix`/`--dst-prefix` forced, so the `a/` and `b/` prefixes are always
//! there to strip and repository configuration cannot change the shape.
//!
//! Two caps bound the work: one file at [`PER_FILE_CAP`] and the whole patch at [`TOTAL_CAP`],
//! which the runner enforces while reading. A file over the first is reported as `too_large`
//! without its hunks; a patch that hit the second says so with `diffTooLarge`.

use paseo_proto::checkout::{DiffFileStatus, DiffHunk, DiffLine, DiffLineKind, ParsedDiffFile};

/// Bytes one file's patch may take before it is reported as `too_large`.
pub const PER_FILE_CAP: usize = 256 * 1024;

/// Bytes of patch the reader keeps in total.
pub const TOTAL_CAP: usize = 2 * 1024 * 1024;

/// One walked patch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedDiff {
    /// The files the patch described, in git's order.
    pub files: Vec<ParsedDiffFile>,
    /// Whether a cap stopped the walk, so the file list is short.
    pub too_large: bool,
}

/// Parses one patch.
///
/// `truncated` says the reader hit the total cap and stopped git mid-output, which means the last
/// file in the text is cut and is not worth reporting.
pub fn parse(text: &str, truncated: bool) -> ParsedDiff {
    let sections = sections(text);
    let last = sections.len().saturating_sub(1);
    let mut files = Vec::with_capacity(sections.len());
    let mut too_large = false;
    for (index, section) in sections.iter().enumerate() {
        if truncated && index == last {
            // What the reader kept of this file is not a patch.
            too_large = true;
            break;
        }
        files.push(parse_section(section));
    }
    ParsedDiff { files, too_large }
}

/// Parses one file's section of a patch.
fn parse_section(section: &str) -> ParsedDiffFile {
    let lines: Vec<&str> = section.lines().collect();
    let facts = header(&lines);
    let binary = is_binary(&lines);
    let status = if binary {
        DiffFileStatus::Binary
    } else if section.len() > PER_FILE_CAP {
        DiffFileStatus::TooLarge
    } else {
        DiffFileStatus::Ok
    };

    if status != DiffFileStatus::Ok {
        return ParsedDiffFile {
            path: facts.path,
            old_path: facts.old_path,
            is_new: facts.is_new,
            is_deleted: facts.is_deleted,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
            status,
        };
    }

    let (hunks, additions, deletions) = body(&lines);
    ParsedDiffFile {
        path: facts.path,
        old_path: facts.old_path,
        is_new: facts.is_new,
        is_deleted: facts.is_deleted,
        additions,
        deletions,
        hunks,
        status: DiffFileStatus::Ok,
    }
}

/// What the header records of one section say, before any hunk is read.
struct HeaderFacts {
    path: String,
    old_path: Option<String>,
    is_new: bool,
    is_deleted: bool,
}

fn header(lines: &[&str]) -> HeaderFacts {
    let is_new = lines.iter().any(|line| line.starts_with("new file mode"))
        || lines.iter().any(|line| line.starts_with("--- /dev/null"));
    let is_deleted = lines
        .iter()
        .any(|line| line.starts_with("deleted file mode"))
        || lines.iter().any(|line| line.starts_with("+++ /dev/null"));
    let (old, new) = paths(lines);

    let renamed = old
        .as_ref()
        .zip(new.as_ref())
        .filter(|(old, new)| old != new);
    let path = new
        .clone()
        .or_else(|| old.clone())
        .unwrap_or_else(|| "unknown".to_string());
    HeaderFacts {
        path,
        old_path: renamed.map(|(old, _)| old.clone()),
        is_new,
        is_deleted,
    }
}

/// The path before and after the change, from the most reliable record the section carries.
fn paths(lines: &[&str]) -> (Option<String>, Option<String>) {
    let from = value_after(lines, "rename from ").map(|value| unquote(value.trim_end()));
    let to = value_after(lines, "rename to ").map(|value| unquote(value.trim_end()));
    if let (Some(from), Some(to)) = (from, to) {
        return (Some(from), Some(to));
    }

    // A create or a delete has `/dev/null` on the side that does not exist.
    let old = value_after(lines, "--- ").and_then(|value| strip_prefix(value, "a/"));
    let new = value_after(lines, "+++ ").and_then(|value| strip_prefix(value, "b/"));
    if old.is_some() || new.is_some() {
        return (old, new);
    }

    // A binary patch has neither record, so the header line is all there is.
    header_paths(lines.first().copied().unwrap_or_default())
}

/// The value of the first record that starts with `prefix`.
///
/// Git appends a tab and a timestamp to a path it considers ambiguous, so only the first field is
/// the path.
fn value_after<'a>(lines: &[&'a str], prefix: &str) -> Option<&'a str> {
    let line = lines.iter().find(|line| line.starts_with(prefix))?;
    Some(line[prefix.len()..].split('\t').next().unwrap_or_default())
}

/// A `---`/`+++` path, with its `a/`/`b/` prefix stripped and `/dev/null` read as absent.
fn strip_prefix(value: &str, prefix: &str) -> Option<String> {
    let path = unquote(value);
    if path == "/dev/null" {
        return None;
    }
    Some(path.strip_prefix(prefix).unwrap_or(&path).to_string())
}

/// Both paths of a `diff --git` header, which a binary patch has and nothing else does.
fn header_paths(line: &str) -> (Option<String>, Option<String>) {
    let Some(rest) = line.strip_prefix("diff --git ") else {
        return (None, None);
    };

    if rest.starts_with('"') {
        let Some((old, tail)) = take_quoted(rest) else {
            return (None, None);
        };
        let Some((new, _)) = take_quoted(tail.trim_start()) else {
            return (None, None);
        };
        let old = old.strip_prefix("a/").unwrap_or(&old).to_string();
        let new = new.strip_prefix("b/").unwrap_or(&new).to_string();
        return (Some(old), Some(new));
    }

    // The last ` b/` separates the two paths, because a path may contain spaces.
    let Some((old, new)) = rest.rsplit_once(" b/") else {
        return (None, None);
    };
    let old = old.strip_prefix("a/").unwrap_or(old);
    (Some(unquote(old)), Some(unquote(new)))
}

/// Takes one quoted git path off the front of `text`, and returns the rest.
fn take_quoted(text: &str) -> Option<(String, &str)> {
    let body = text.strip_prefix('"')?;
    let mut escaped = false;
    for (index, character) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' => {
                let quoted = format!("\"{}\"", &body[..index]);
                return Some((unquote(&quoted), &body[index + 1..]));
            }
            _ => {}
        }
    }
    None
}

/// Decodes git's C-style quoting, which it uses for paths it cannot print as they are.
fn unquote(value: &str) -> String {
    let Some(body) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return value.to_string();
    };

    let raw = body.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut index = 0;
    while index < raw.len() {
        if raw[index] != b'\\' {
            out.push(raw[index]);
            index += 1;
            continue;
        }
        index += 1;
        let Some(&escape) = raw.get(index) else {
            break;
        };
        index += 1;
        let byte = match escape {
            b'a' => 7,
            b'b' => 8,
            b't' => 9,
            b'n' => 10,
            b'v' => 11,
            b'f' => 12,
            b'r' => 13,
            b'"' => 34,
            b'\\' => 92,
            digit @ b'0'..=b'7' => {
                let mut value = u32::from(digit - b'0');
                let mut taken = 1;
                while taken < 3 {
                    match raw.get(index) {
                        Some(&next @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(next - b'0');
                            index += 1;
                            taken += 1;
                        }
                        _ => break,
                    }
                }
                u8::try_from(value).unwrap_or(b'?')
            }
            other => {
                out.push(b'\\');
                other
            }
        };
        out.push(byte);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether git says the file is binary, which is a phrase rather than a hunk.
fn is_binary(lines: &[&str]) -> bool {
    lines
        .iter()
        .any(|line| line.starts_with("Binary files ") || *line == "GIT binary patch")
}

/// The hunks of one file, with the line counts read from the lines themselves.
fn body(lines: &[&str]) -> (Vec<DiffHunk>, u64, u64) {
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut additions = 0;
    let mut deletions = 0;

    for line in lines {
        if let Some((old_start, old_count, new_start, new_count)) = hunk_numbers(line) {
            hunks.push(DiffHunk {
                old_start,
                old_count,
                new_start,
                new_count,
                lines: vec![DiffLine {
                    kind: DiffLineKind::Header,
                    content: hunk_header_text(line),
                }],
            });
            continue;
        }
        let Some(hunk) = hunks.last_mut() else {
            // The header records, which are not lines of the file.
            continue;
        };
        let Some((kind, content)) = read_line(line) else {
            continue;
        };
        match kind {
            DiffLineKind::Add => additions += 1,
            DiffLineKind::Remove => deletions += 1,
            DiffLineKind::Context | DiffLineKind::Header => {}
        }
        hunk.lines.push(DiffLine { kind, content });
    }

    (hunks, additions, deletions)
}

/// Types one line of a hunk. `None` for a marker that is not a line of the file.
fn read_line(line: &str) -> Option<(DiffLineKind, String)> {
    if let Some(content) = line.strip_prefix('+') {
        return Some((DiffLineKind::Add, content.to_string()));
    }
    if let Some(content) = line.strip_prefix('-') {
        return Some((DiffLineKind::Remove, content.to_string()));
    }
    if let Some(content) = line.strip_prefix(' ') {
        return Some((DiffLineKind::Context, content.to_string()));
    }
    // `\ No newline at end of file` is a marker, not a line, and an empty line is padding.
    if line.is_empty() || line.starts_with('\\') {
        return None;
    }
    Some((DiffLineKind::Context, line.to_string()))
}

/// The four numbers of a hunk header, `None` for any other line.
fn hunk_numbers(line: &str) -> Option<(u64, u64, u64, u64)> {
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let mut ranges = rest[..end].split(' ');
    let old = ranges.next()?.strip_prefix('-')?;
    let new = ranges.next()?.strip_prefix('+')?;
    let (old_start, old_count) = range(old)?;
    let (new_start, new_count) = range(new)?;
    if ranges.next().is_some() {
        return None;
    }
    Some((old_start, old_count, new_start, new_count))
}

/// One `start[,count]` of a hunk header. An absent count means one line.
fn range(text: &str) -> Option<(u64, u64)> {
    let mut parts = text.split(',');
    let start = parts.next()?.parse().ok()?;
    let count = match parts.next() {
        Some(count) => count.parse().ok()?,
        None => 1,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((start, count))
}

/// The hunk header without the function name git appends after it.
fn hunk_header_text(line: &str) -> String {
    if let Some(rest) = line.get(3..) {
        if let Some(index) = rest.find(" @@") {
            return line[..3 + index + 3].to_string();
        }
    }
    line.to_string()
}

/// The per-file sections of a patch, split on the header git writes before each one.
fn sections(text: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    let mut sections = Vec::with_capacity(starts.len());
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(text.len());
        sections.push(&text[*start..end]);
    }
    sections
}

#[cfg(test)]
mod tests {
    use paseo_proto::checkout::DiffLineKind;

    use super::{parse, PER_FILE_CAP};

    /// The wire name of a line kind, which is what a client matches on.
    fn name(kind: DiffLineKind) -> &'static str {
        match kind {
            DiffLineKind::Add => "add",
            DiffLineKind::Remove => "remove",
            DiffLineKind::Context => "context",
            DiffLineKind::Header => "header",
        }
    }

    /// What git writes for `before\n` -> `after\n`, as `git diff --no-color -M` prints it.
    const MODIFIED: &str = "diff --git a/a.txt b/a.txt\nindex 90be1f3..294186e 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-before\n+after\n";

    /// A new binary file, a delete, a create and a rename, in git's order.
    const MIXED: &str = "diff --git a/bin.dat b/bin.dat\nnew file mode 100644\nindex 0000000..494b141\nBinary files /dev/null and b/bin.dat differ\ndiff --git a/del.txt b/del.txt\ndeleted file mode 100644\nindex 975fbec..0000000\n--- a/del.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..92d5444\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+fresh\ndiff --git a/old.txt b/renamed.txt\nsimilarity index 100%\nrename from old.txt\nrename to renamed.txt\n";

    #[test]
    fn a_modified_file_is_parsed_line_by_line() {
        let parsed = parse(MODIFIED, false);
        assert!(!parsed.too_large);
        assert_eq!(parsed.files.len(), 1);
        let file = &parsed.files[0];
        assert_eq!(file.path, "a.txt");
        assert_eq!(file.old_path, None);
        assert!(!file.is_new);
        assert!(!file.is_deleted);
        assert_eq!(file.additions, 1);
        assert_eq!(file.deletions, 1);
        assert_eq!(file.status, paseo_proto::checkout::DiffFileStatus::Ok);
        assert_eq!(file.hunks.len(), 1);
        let hunk = &file.hunks[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count
            ),
            (1, 1, 1, 1)
        );
        let lines: Vec<(&str, &str)> = hunk
            .lines
            .iter()
            .map(|line| (name(line.kind), line.content.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                ("header", "@@ -1 +1 @@"),
                ("remove", "before"),
                ("add", "after")
            ]
        );
    }

    #[test]
    fn a_mixed_patch_is_read_one_file_at_a_time() {
        let parsed = parse(MIXED, false);
        let paths: Vec<&str> = parsed.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["bin.dat", "del.txt", "new.txt", "renamed.txt"]);

        let binary = &parsed.files[0];
        assert_eq!(binary.status, paseo_proto::checkout::DiffFileStatus::Binary);
        assert!(binary.is_new);
        assert_eq!(binary.hunks, Vec::new());
        assert_eq!((binary.additions, binary.deletions), (0, 0));

        let deleted = &parsed.files[1];
        assert!(deleted.is_deleted);
        assert!(!deleted.is_new);
        assert_eq!(deleted.deletions, 1);
        assert_eq!(deleted.hunks[0].new_start, 0);
        assert_eq!(deleted.hunks[0].new_count, 0);

        let created = &parsed.files[2];
        assert!(created.is_new);
        assert_eq!(created.additions, 1);
        assert_eq!(created.hunks[0].old_start, 0);
        assert_eq!(created.hunks[0].new_start, 1);

        let renamed = &parsed.files[3];
        assert_eq!(renamed.path, "renamed.txt");
        assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));
        assert!(!renamed.is_new);
        assert!(!renamed.is_deleted);
        assert_eq!(renamed.hunks, Vec::new());
    }

    #[test]
    fn a_file_with_two_hunks_keeps_them_apart() {
        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@ first\n one\n-two\n+TWO\n@@ -9,1 +9,1 @@\n-nine\n+NINE\n";
        let parsed = parse(patch, false);
        let file = &parsed.files[0];
        assert_eq!(file.hunks.len(), 2);
        // The function name git appends is not part of the header line the client draws.
        assert_eq!(file.hunks[0].lines[0].content, "@@ -1,2 +1,2 @@");
        assert_eq!(file.hunks[1].old_start, 9);
        assert_eq!(file.additions, 2);
        assert_eq!(file.deletions, 2);
    }

    #[test]
    fn a_path_git_quoted_is_read_back() {
        let patch = "diff --git \"a/report \\\"draft\\\".txt\" \"b/report \\\"draft\\\".txt\"\n--- \"a/report \\\"draft\\\".txt\"\n+++ \"b/report \\\"draft\\\".txt\"\n@@ -1 +1 @@\n-a\n+b\n";
        let parsed = parse(patch, false);
        assert_eq!(parsed.files[0].path, "report \"draft\".txt");
    }

    #[test]
    fn a_path_with_spaces_keeps_all_of_itself() {
        let patch = "diff --git a/with space.txt b/with space.txt\n--- a/with space.txt\t\n+++ b/with space.txt\t\n@@ -1 +1 @@\n-a\n+b\n";
        let parsed = parse(patch, false);
        assert_eq!(parsed.files[0].path, "with space.txt");
    }

    #[test]
    fn a_file_over_the_cap_is_too_large_and_carries_no_hunks() {
        let mut patch =
            String::from("diff --git a/big.txt b/big.txt\n--- a/big.txt\n+++ b/big.txt\n");
        patch.push_str("@@ -0,0 +1 @@\n");
        while patch.len() <= PER_FILE_CAP + 64 {
            patch.push_str("+a line that is long enough to fill the cap quickly\n");
        }
        let parsed = parse(&patch, false);
        let file = &parsed.files[0];
        assert_eq!(file.status, paseo_proto::checkout::DiffFileStatus::TooLarge);
        assert_eq!(file.hunks, Vec::new());
        assert_eq!(file.path, "big.txt");
        assert_eq!((file.additions, file.deletions), (0, 0));
    }

    #[test]
    fn a_cut_last_file_is_dropped_and_reported_as_too_large() {
        let cut = format!(
            "{MODIFIED}diff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-x\n"
        );
        let parsed = parse(&cut, true);
        assert!(parsed.too_large);
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].path, "a.txt");
    }

    #[test]
    fn an_empty_patch_has_no_files() {
        let parsed = parse("", false);
        assert_eq!(parsed.files, Vec::new());
        assert!(!parsed.too_large);
    }
}
