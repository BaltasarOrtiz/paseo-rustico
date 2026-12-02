//! Rebuilds the unified patch `rune_kit` reads from the daemon's structured hunks.
//!
//! The frames carry hunks, not patch text (`crates/paseo-daemon/src/modern_diff.rs:250-345`), and
//! `rune_kit::diff::FileDiff` cannot be built outside its crate (`rune-kit/src/diff/model.rs:137-152`),
//! so the client writes the patch `git diff` would have written and parses it
//! (`rune-kit/src/diff/mod.rs:19`).

use std::collections::HashMap;
use std::fmt::Write as _;

use paseo_proto::diff_frame::{Body, Change, Content, Entry, LineKind};

/// One unified patch for every entry, with the hunks of the bodies that carried them.
#[must_use]
pub fn unified_patch(entries: &[Entry], bodies: &[Body]) -> String {
    let by_path: HashMap<&str, &Body> = bodies
        .iter()
        .map(|body| (body.path.as_str(), body))
        .collect();
    let mut out = String::new();
    for entry in entries {
        let old = entry.old_path.clone().unwrap_or_else(|| entry.path.clone());
        let new = entry.path.clone();
        let _ = writeln!(out, "diff --git a/{old} b/{new}");
        match entry.change {
            Change::Added => {
                let _ = writeln!(out, "new file mode 100644");
            }
            Change::Deleted => {
                let _ = writeln!(out, "deleted file mode 100644");
            }
            Change::Renamed => {
                let _ = writeln!(out, "rename from {old}");
                let _ = writeln!(out, "rename to {new}");
            }
            Change::Modified => {}
        }
        if entry.content == Content::Binary {
            let _ = writeln!(out, "Binary files a/{old} and b/{new} differ");
            continue;
        }
        let old_side = if entry.change == Change::Added {
            "/dev/null".to_string()
        } else {
            format!("a/{old}")
        };
        let new_side = if entry.change == Change::Deleted {
            "/dev/null".to_string()
        } else {
            format!("b/{new}")
        };
        let _ = writeln!(out, "--- {old_side}");
        let _ = writeln!(out, "+++ {new_side}");
        let Some(body) = by_path.get(entry.path.as_str()) else {
            continue;
        };
        for hunk in &body.hunks {
            let header = hunk
                .lines
                .iter()
                .find(|line| line.kind == LineKind::Header)
                .map_or_else(
                    || {
                        format!(
                            "@@ -{},{} +{},{} @@",
                            hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
                        )
                    },
                    |line| line.content.clone(),
                );
            let _ = writeln!(out, "{header}");
            for line in &hunk.lines {
                let prefix = match line.kind {
                    LineKind::Add => '+',
                    LineKind::Remove => '-',
                    LineKind::Context => ' ',
                    LineKind::Header => continue,
                };
                let _ = writeln!(out, "{prefix}{}", line.content);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
