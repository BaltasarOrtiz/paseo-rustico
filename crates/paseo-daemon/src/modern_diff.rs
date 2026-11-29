//! The modern diff protocol: what a comparison is, and the binary frames that carry it.
//!
//! A subscription names two endpoints. They are resolved to commit ids first, so a ref that does not
//! exist is refused before git is asked for a patch, and a ref that starts with a dash never reaches
//! git as an argument. The patch is then read with the same read-only adapter the legacy stream uses,
//! parsed by the same parser, and written as frames: one whole revision at a time, because delta
//! revisions and highlight runs are not produced.

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{DiffFileStatus, DiffLineKind, ParsedDiffFile};
use paseo_proto::diff::{DiffEndpoint, DiffError};
use paseo_proto::diff_frame::{
    encode, Body, Change, Content, DiffErrorCode, DiffFrame, EndError, Entry, Hunk, Line, LineKind,
};

use crate::checkout;
use crate::git::{anchor, Git, GitError};
use crate::patch;
use crate::state::DaemonState;

/// A Bodies frame is cut once its hunks hold about this many bytes of text, so no frame comes near the
/// transport's message limit however large the comparison is.
const BODIES_FRAME_BYTES: usize = 256 * 1024;

/// What a subscription compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// The old side.
    pub base: DiffEndpoint,
    /// The new side.
    pub head: DiffEndpoint,
    /// Compare from the merge base of the two sides.
    pub merge_base: bool,
    /// Ignore whitespace changes.
    pub ignore_whitespace: bool,
}

/// One comparison, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Computed {
    /// The base commit, empty when the endpoint is not a revision.
    pub base_sha: String,
    /// The head commit, empty when the endpoint is not a revision.
    pub head_sha: String,
    /// The merge base, empty when none was asked for.
    pub merge_base_sha: String,
    /// The files, parsed.
    pub files: Vec<ParsedDiffFile>,
    /// Whether a cap cut the comparison short.
    pub too_large: bool,
}

fn failure(code: DiffErrorCode, message: impl Into<String>) -> DiffError {
    DiffError {
        code,
        message: message.into(),
    }
}

fn unknown(error: impl std::fmt::Display) -> DiffError {
    failure(DiffErrorCode::Unknown, error.to_string())
}

/// An endpoint once its ref is a commit id.
enum Side {
    Rev(String),
    Index,
    Worktree,
    Empty,
}

impl Side {
    fn name(&self) -> &'static str {
        match self {
            Self::Rev(_) => "a revision",
            Self::Index => "the index",
            Self::Worktree => "the working tree",
            Self::Empty => "the empty tree",
        }
    }
}

/// Reads one comparison.
pub async fn compute(state: &DaemonState, cwd: &str, spec: &Spec) -> Result<Computed, DiffError> {
    // The runner keeps the whole patch at the total cap, so a generated directory cannot make the
    // daemon buffer whatever it holds.
    let git = Git::default().with_stdout_limit(patch::TOTAL_CAP);
    let workspaces = state.workspaces.read().await.clone();
    read(&git, &workspaces, cwd, spec).await
}

async fn read(
    git: &Git,
    workspaces: &[Workspace],
    cwd: &str,
    spec: &Spec,
) -> Result<Computed, DiffError> {
    let anchored = anchor(workspaces, cwd).map_err(unknown)?;
    let root = anchored.cwd.as_path();
    match git.rev_parse_toplevel(root).await {
        Ok(_) => {}
        Err(GitError::Failed { .. }) => {
            return Err(failure(
                DiffErrorCode::NotGitRepo,
                "the directory is not a git repository",
            ))
        }
        Err(error) => return Err(unknown(error)),
    }

    let base = resolve(git, root, &spec.base).await?;
    let head = resolve(git, root, &spec.head).await?;
    let base_sha = sha_of(&base);
    let head_sha = sha_of(&head);

    let mut compared = base;
    let mut merge_base_sha = String::new();
    if spec.merge_base {
        let Side::Rev(base_commit) = &compared else {
            return Err(failure(
                DiffErrorCode::InvalidCompare,
                "a merge base needs a revision as the base",
            ));
        };
        // A head that is not a revision stands for the commit it is built on.
        let head_commit = match &head {
            Side::Rev(commit) => commit.clone(),
            Side::Index | Side::Worktree => head_commit_of_checkout(git, root).await?,
            Side::Empty => {
                return Err(failure(
                    DiffErrorCode::InvalidCompare,
                    "a merge base needs a head that has history",
                ))
            }
        };
        let merged = git
            .merge_base(root, base_commit, &head_commit)
            .await
            .map_err(unknown)?
            .ok_or_else(|| {
                failure(
                    DiffErrorCode::InvalidCompare,
                    "the two sides have no common ancestor",
                )
            })?;
        merge_base_sha.clone_from(&merged);
        compared = Side::Rev(merged);
    }

    let extra = arguments(git, root, &compared, &head).await?;
    let extra: Vec<&str> = extra.iter().map(String::as_str).collect();
    let patch = git
        .diff_args(root, &extra, spec.ignore_whitespace)
        .await
        .map_err(unknown)?;
    let parsed = patch::parse(&patch.text, patch.truncated);
    let mut files = parsed.files;
    // Upstream adds untracked files only when the new side is the working tree: a revision or the
    // index compares what git already tracks. The snapshot is ordered by path, so the untracked
    // files join it in that order instead of merely following the patch.
    if matches!(head, Side::Worktree) {
        files.extend(checkout::untracked_files(git, root).await);
        files.sort_by(|left, right| left.path.cmp(&right.path));
    }
    Ok(Computed {
        base_sha,
        head_sha,
        merge_base_sha,
        files,
        too_large: parsed.too_large,
    })
}

fn sha_of(side: &Side) -> String {
    match side {
        Side::Rev(sha) => sha.clone(),
        _ => String::new(),
    }
}

async fn head_commit_of_checkout(git: &Git, root: &std::path::Path) -> Result<String, DiffError> {
    git.rev_sha(root, "HEAD")
        .await
        .map_err(unknown)?
        .ok_or_else(|| failure(DiffErrorCode::RefNotFound, "HEAD names no commit"))
}

/// Turns an endpoint into a commit id, or refuses it.
async fn resolve(
    git: &Git,
    root: &std::path::Path,
    endpoint: &DiffEndpoint,
) -> Result<Side, DiffError> {
    Ok(match endpoint {
        DiffEndpoint::Rev { rev } => {
            // A ref is never an option, and git would read a leading dash as one.
            if rev.trim().is_empty() || rev.starts_with('-') {
                return Err(failure(
                    DiffErrorCode::RefNotFound,
                    format!("`{rev}` is not a ref"),
                ));
            }
            let sha = git.rev_sha(root, rev).await.map_err(unknown)?;
            Side::Rev(sha.ok_or_else(|| {
                failure(
                    DiffErrorCode::RefNotFound,
                    format!("`{rev}` does not name a commit"),
                )
            })?)
        }
        DiffEndpoint::Index => Side::Index,
        DiffEndpoint::Worktree => Side::Worktree,
        DiffEndpoint::Empty => Side::Empty,
    })
}

/// The `git diff` arguments for a pair of sides, or why the pair cannot be compared.
async fn arguments(
    git: &Git,
    root: &std::path::Path,
    base: &Side,
    head: &Side,
) -> Result<Vec<String>, DiffError> {
    // The empty tree is a tree like any other once it has an id.
    let base_id = match base {
        Side::Rev(sha) => Some(sha.clone()),
        Side::Empty => Some(git.empty_tree(root).await.map_err(unknown)?),
        Side::Index | Side::Worktree => None,
    };
    let mut args = match (base_id, base, head) {
        (Some(id), _, Side::Worktree) => vec![id],
        (Some(id), _, Side::Index) => vec!["--cached".to_string(), id],
        (Some(id), _, Side::Rev(other)) => vec![id, other.clone()],
        (None, Side::Index, Side::Worktree) => Vec::new(),
        _ => {
            return Err(failure(
                DiffErrorCode::InvalidCompare,
                format!(
                    "comparing {} with {} is not supported",
                    base.name(),
                    head.name()
                ),
            ))
        }
    };
    // Whatever follows is a path, never a ref.
    args.push("--".to_string());
    Ok(args)
}

/// The frames of one revision: Begin, as many Bodies as the size needs, End.
#[must_use]
pub fn revision_frames(
    slot: u8,
    revision: u64,
    result: &Result<Computed, DiffError>,
) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    match result {
        Ok(computed) => {
            let (entries, omitted) = summarise(&computed.files);
            frames.push(encode(&DiffFrame::Begin {
                slot,
                revision,
                base_revision: 0,
                base_sha: computed.base_sha.clone(),
                head_sha: computed.head_sha.clone(),
                merge_base_sha: computed.merge_base_sha.clone(),
                entries,
            }));
            for files in bodies(&computed.files) {
                frames.push(encode(&DiffFrame::Bodies {
                    slot,
                    revision,
                    files,
                }));
            }
            frames.push(encode(&DiffFrame::End {
                slot,
                revision,
                diff_too_large: computed.too_large,
                omitted,
                error: None,
            }));
        }
        Err(error) => {
            // A revision needs its Begin before its End, even when it is only an error.
            frames.push(encode(&DiffFrame::Begin {
                slot,
                revision,
                base_revision: 0,
                base_sha: String::new(),
                head_sha: String::new(),
                merge_base_sha: String::new(),
                entries: Vec::new(),
            }));
            frames.push(encode(&DiffFrame::End {
                slot,
                revision,
                diff_too_large: false,
                omitted: Vec::new(),
                error: Some(EndError {
                    code: error.code,
                    message: error.message.clone(),
                }),
            }));
        }
    }
    frames
}

/// The summary entries, and the paths whose patch was left out.
fn summarise(files: &[ParsedDiffFile]) -> (Vec<Entry>, Vec<String>) {
    let mut omitted = Vec::new();
    let entries = files
        .iter()
        .map(|file| {
            if file.status == DiffFileStatus::TooLarge {
                omitted.push(file.path.clone());
            }
            Entry {
                path: file.path.clone(),
                old_path: file.old_path.clone(),
                change: if file.is_new {
                    Change::Added
                } else if file.is_deleted {
                    Change::Deleted
                } else if file.old_path.is_some() {
                    Change::Renamed
                } else {
                    Change::Modified
                },
                content: if file.status == DiffFileStatus::Binary {
                    Content::Binary
                } else {
                    Content::Text
                },
                additions: file.additions,
                deletions: file.deletions,
                body: file.status == DiffFileStatus::Ok,
            }
        })
        .collect();
    (entries, omitted)
}

/// The hunks of every file that has a body, grouped so no group is much larger than
/// [`BODIES_FRAME_BYTES`].
fn bodies(files: &[ParsedDiffFile]) -> Vec<Vec<Body>> {
    let mut groups = Vec::new();
    let mut group = Vec::new();
    let mut size = 0;
    for file in files
        .iter()
        .filter(|file| file.status == DiffFileStatus::Ok)
    {
        let hunks: Vec<Hunk> = file
            .hunks
            .iter()
            .map(|hunk| Hunk {
                old_start: hunk.old_start,
                old_count: hunk.old_count,
                new_start: hunk.new_start,
                new_count: hunk.new_count,
                lines: hunk
                    .lines
                    .iter()
                    .map(|line| Line {
                        kind: match line.kind {
                            DiffLineKind::Add => LineKind::Add,
                            DiffLineKind::Remove => LineKind::Remove,
                            DiffLineKind::Context => LineKind::Context,
                            DiffLineKind::Header => LineKind::Header,
                        },
                        content: line.content.clone(),
                    })
                    .collect(),
            })
            .collect();
        size += hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.content.len() + 2)
            .sum::<usize>();
        group.push(Body {
            path: file.path.clone(),
            hunks,
        });
        if size >= BODIES_FRAME_BYTES {
            groups.push(std::mem::take(&mut group));
            size = 0;
        }
    }
    if !group.is_empty() {
        groups.push(group);
    }
    groups
}

/// The lowest slot no live stream holds, `None` when all 256 are taken.
#[must_use]
pub fn free_slot(taken: impl Iterator<Item = u8>) -> Option<u8> {
    let mut used = [false; 256];
    for slot in taken {
        used[usize::from(slot)] = true;
    }
    used.iter()
        .position(|taken| !taken)
        .and_then(|slot| u8::try_from(slot).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_free_slot_is_reused() {
        assert_eq!(free_slot([].into_iter()), Some(0));
        assert_eq!(free_slot([0, 1, 3].into_iter()), Some(2));
        assert_eq!(free_slot([1, 2].into_iter()), Some(0));
    }

    #[test]
    fn a_full_table_has_no_slot() {
        assert_eq!(free_slot(0..=255), None);
    }

    #[test]
    fn an_error_revision_is_a_begin_and_an_end() {
        let frames = revision_frames(
            4,
            2,
            &Err(failure(DiffErrorCode::NotGitRepo, "not a repository")),
        );
        assert_eq!(frames.len(), 2);
        let end = paseo_proto::diff_frame::decode(&frames[1]).unwrap();
        assert!(matches!(
            end,
            DiffFrame::End {
                slot: 4,
                revision: 2,
                error: Some(_),
                ..
            }
        ));
    }
}
