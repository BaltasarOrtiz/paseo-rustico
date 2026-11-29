//! A `git` that reads through one whitelist and writes through a second, narrower one.
//!
//! The changes panel is the first surface that runs `git`, so the shape of the safety rule matters
//! more than the coverage. Three things are true by construction here:
//!
//! * git is never run through a shell: the binary is executed with an argument vector, and every
//!   invocation starts with `-C <root>`.
//! * the reads are reachable only through [`argv`], a closed whitelist of read verbs, and the writes
//!   only through [`argv_write`], which accepts a short list of exact argument shapes. Nothing that
//!   is not one of those shapes can be spelled, and no `-c` override can reconfigure one invocation.
//! * the two surfaces never share a process setting. A read sets `GIT_OPTIONAL_LOCKS=0` so it cannot
//!   take the index lock a running agent might need; a write keeps its mandatory locks and only turns
//!   prompting off. Both are bounded, and a timeout is an error rather than an empty answer.
//!
//! The other half of the rule is the anchor: a request names a `cwd`, and a `cwd` that is not a
//! registered workspace directory is refused before git runs at all. An unanchored
//! `git -C <anything>` would turn the daemon into a reader of every repository on the machine,
//! which upstream allows and this daemon deliberately does not. See
//! `guidelines/33-client-parity-findings.md`.

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::AheadBehind;
use tokio::io::AsyncReadExt;

/// How long one read may take before it is killed.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Bytes of stdout a read keeps when the caller wants the whole answer.
const DEFAULT_STDOUT_LIMIT: usize = 1024 * 1024;

/// Bytes of stderr kept for the error message.
const STDERR_LIMIT: usize = 8 * 1024;

/// The subcommands the read surface runs. Anything else is either a write, which has its own
/// whitelist in [`argv_write`], or a question this adapter has no business asking.
const ALLOWED: [&str; 9] = [
    "rev-parse",
    "status",
    "diff",
    "rev-list",
    "remote",
    "merge-base",
    "log",
    "for-each-ref",
    "worktree",
];

/// Variables cleared from the inherited environment before git runs.
///
/// Nothing inherited may re-enable a prompt: a daemon has no terminal to answer one.
pub const CLEARED_ENV: [&str; 3] = ["GIT_TERMINAL_PROMPT", "GIT_ASKPASS", "SSH_ASKPASS"];

/// Variables the daemon sets on every read invocation.
///
/// `GIT_OPTIONAL_LOCKS=0` is the important one: without it `git status` refreshes the index and
/// takes `.git/index.lock`, which a running agent may be holding.
pub const SET_ENV: [(&str, &str); 2] = [("GIT_OPTIONAL_LOCKS", "0"), ("GIT_TERMINAL_PROMPT", "0")];

/// How long one write may take before it is killed.
///
/// A write is slower than a read because it may fetch, resolve and apply a merge or wait on a local
/// remote, so it gets its own, longer bound.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(120);

/// Variables the daemon sets on every write invocation.
///
/// Deliberately **not** `SET_ENV`: a mutating command needs its mandatory locks, and
/// `GIT_OPTIONAL_LOCKS=0` must not be inherited into one. Prompting is still disabled, because a
/// daemon has no terminal to answer on.
pub const WRITE_ENV: [(&str, &str); 1] = [("GIT_TERMINAL_PROMPT", "0")];

/// The prefix every path-scoped write shares.
const PATHSPECS: &str = "--literal-pathspecs";

/// The name of the metadata directory no client path may name.
const GIT_DIR_NAME: &str = ".git";

/// Why a git invocation produced no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitError {
    /// git is not installed, or not on `PATH`.
    #[error("git is not available")]
    Missing,
    /// The invocation outlived the timeout and was killed.
    #[error("git did not answer within {seconds} seconds")]
    Timeout {
        /// The timeout that elapsed.
        seconds: u64,
    },
    /// git ran and exited non-zero.
    #[error("git {subcommand} failed: {stderr}")]
    Failed {
        /// The subcommand that failed.
        subcommand: String,
        /// Its exit code, when it had one.
        status: Option<i32>,
        /// What it wrote to stderr, trimmed.
        stderr: String,
    },
    /// The subcommand is not one of the reads or writes this adapter pins.
    #[error("{subcommand} is not a git command this daemon runs")]
    Forbidden {
        /// What the caller asked for.
        subcommand: String,
    },
    /// The invocation could not be started or read.
    #[error("git {subcommand} could not run: {message}")]
    Io {
        /// The subcommand that could not run.
        subcommand: String,
        /// What the operating system said.
        message: String,
    },
}

/// The patch one `diff` produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    /// The patch as git wrote it, possibly cut at the cap.
    pub text: String,
    /// Whether the cap stopped the read before git finished.
    pub truncated: bool,
}

/// A git executed with an argument vector, as a reader or behind the write whitelist.
#[derive(Debug, Clone)]
pub struct Git {
    program: PathBuf,
    timeout: Duration,
    stdout_limit: usize,
}

impl Default for Git {
    fn default() -> Self {
        Self {
            program: PathBuf::from("git"),
            timeout: DEFAULT_TIMEOUT,
            stdout_limit: DEFAULT_STDOUT_LIMIT,
        }
    }
}

impl Git {
    /// A runner for the `git` on `PATH`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A runner for another binary, which the tests use to prove the missing-binary error.
    #[must_use]
    pub fn with_program(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    /// The same runner with a different timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The same runner with a different stdout cap.
    #[must_use]
    pub fn with_stdout_limit(mut self, limit: usize) -> Self {
        self.stdout_limit = limit;
        self
    }

    /// `git rev-parse --show-toplevel`: the repository's root.
    pub async fn rev_parse_toplevel(&self, root: &Path) -> Result<String, GitError> {
        let text = self.run(root, &["rev-parse", "--show-toplevel"]).await?;
        Ok(text.trim().to_string())
    }

    /// `git rev-parse --git-dir`: the directory git keeps this checkout's state in.
    ///
    /// git answers `.git` at the top of a normal checkout and an absolute path in a linked
    /// worktree, so a relative answer is joined to `root` and an absolute one is kept as it is.
    pub async fn rev_parse_git_dir(&self, root: &Path) -> Result<PathBuf, GitError> {
        let text = self.run(root, &["rev-parse", "--git-dir"]).await?;
        let printed = PathBuf::from(text.trim());
        Ok(if printed.is_absolute() {
            printed
        } else {
            root.join(printed)
        })
    }

    /// `git rev-parse --abbrev-ref HEAD`: the branch, `None` on a detached head.
    pub async fn current_branch(&self, root: &Path) -> Result<Option<String>, GitError> {
        let text = self
            .run(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await?;
        let branch = text.trim();
        if branch.is_empty() || branch == "HEAD" {
            return Ok(None);
        }
        Ok(Some(branch.to_string()))
    }

    /// Whether `reference` names a commit that exists.
    pub async fn ref_resolves(&self, root: &Path, reference: &str) -> Result<bool, GitError> {
        let spec = format!("{reference}^{{commit}}");
        match self
            .run(root, &["rev-parse", "--verify", "--quiet", &spec])
            .await
        {
            Ok(_) => Ok(true),
            Err(GitError::Failed { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The commit id `reference` names, `None` when it names no commit.
    ///
    /// The caller has already refused a reference that starts with a dash.
    pub async fn rev_sha(&self, root: &Path, reference: &str) -> Result<Option<String>, GitError> {
        let spec = format!("{reference}^{{commit}}");
        match self
            .run(root, &["rev-parse", "--verify", "--quiet", &spec])
            .await
        {
            Ok(text) => Ok(Some(text.trim().to_string())),
            Err(GitError::Failed { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The best common ancestor of two commits, `None` when their histories are unrelated.
    pub async fn merge_base(
        &self,
        root: &Path,
        left: &str,
        right: &str,
    ) -> Result<Option<String>, GitError> {
        match self.run(root, &["merge-base", left, right]).await {
            Ok(text) => Ok(Some(text.trim().to_string()).filter(|sha| !sha.is_empty())),
            // Exit status 1 is git's answer for "no common ancestor".
            Err(GitError::Failed {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The id of the empty tree in this repository's hash algorithm.
    pub async fn empty_tree(&self, root: &Path) -> Result<String, GitError> {
        let format = self
            .run(root, &["rev-parse", "--show-object-format"])
            .await?;
        Ok(match format.trim() {
            "sha256" => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
            _ => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        }
        .to_string())
    }

    /// The commits of `range` (a revision or `a..b`), newest first, with the files each changed.
    ///
    /// Two passes over the same range: `--numstat` gives the line counts and `--name-status` the kind of
    /// change, and the two are joined by commit. The range is built by the caller from ids and refs
    /// it has already validated.
    pub async fn log_commits(
        &self,
        root: &Path,
        range: &str,
        max_count: Option<usize>,
    ) -> Result<Vec<LoggedCommit>, GitError> {
        let limit = max_count.map(|count| format!("--max-count={count}"));
        let pass = |detail: &'static str| {
            let mut args = vec![
                "log",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "-M",
                "--format=%x01%H%x1f%h%x1f%an%x1f%aI%x1f%s",
                detail,
            ];
            if let Some(limit) = &limit {
                args.push(limit);
            }
            args.push(range);
            args.push("--");
            args
        };
        let numstat = self.run(root, &pass("--numstat")).await?;
        let statuses = self.run(root, &pass("--name-status")).await?;
        Ok(join_log(&numstat, &statuses))
    }

    /// The ids of the commits reachable from `HEAD` that no remote-tracking ref holds.
    pub async fn unpushed(
        &self,
        root: &Path,
    ) -> Result<std::collections::HashSet<String>, GitError> {
        let text = self
            .run(root, &["rev-list", "HEAD", "--not", "--remotes"])
            .await?;
        Ok(text.lines().map(|line| line.trim().to_string()).collect())
    }

    /// `git worktree list --porcelain`: the repository's worktrees.
    pub async fn worktrees(&self, root: &Path) -> Result<Vec<ListedWorktree>, GitError> {
        let text = self.run(root, &["worktree", "list", "--porcelain"]).await?;
        Ok(parse_worktrees(&text))
    }

    /// The directory that has `branch` checked out, `None` when no checkout holds it.
    ///
    /// Read from `for-each-ref` like [`Git::tracking`], so no config file is parsed and the branch
    /// name never reaches git as an option.
    pub async fn worktree_path_for_branch(
        &self,
        root: &Path,
        branch: &str,
    ) -> Result<Option<PathBuf>, GitError> {
        if branch.is_empty() || branch.starts_with('-') || branch.chars().any(char::is_whitespace) {
            return Err(GitError::Forbidden {
                subcommand: format!("for-each-ref refs/heads/{branch}"),
            });
        }
        let reference = format!("refs/heads/{branch}");
        let format = "--format=%(refname)%00%(worktreepath)";
        let text = self
            .run(root, &["for-each-ref", format, &reference])
            .await?;
        Ok(parse_worktree_path(&text))
    }

    /// `git worktree add -b <branch> <path> <base>`: cuts a new branch in a new worktree.
    pub async fn worktree_add(
        &self,
        root: &Path,
        branch: &str,
        path: &Path,
        base: &str,
    ) -> Result<(), GitError> {
        let path = path.to_string_lossy().into_owned();
        self.run(root, &["worktree", "add", "-b", branch, &path, base])
            .await
            .map(|_| ())
    }

    /// `git worktree remove --force <path>`: unlinks a worktree and deletes its directory.
    pub async fn worktree_remove(&self, root: &Path, path: &Path) -> Result<(), GitError> {
        let path = path.to_string_lossy().into_owned();
        self.run(root, &["worktree", "remove", "--force", &path])
            .await
            .map(|_| ())
    }

    /// Every local branch and remote-tracking branch with the unix time of its tip.
    pub async fn branch_refs(&self, root: &Path) -> Result<Vec<BranchRef>, GitError> {
        let text = self
            .run(
                root,
                &[
                    "for-each-ref",
                    "--format=%(refname)%09%(committerdate:unix)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await?;
        Ok(text
            .lines()
            .filter_map(|line| {
                let (name, date) = line.split_once('\t')?;
                Some(BranchRef {
                    refname: name.to_string(),
                    committer_date: date.trim().parse().unwrap_or(0),
                })
            })
            .collect())
    }

    /// `git status --porcelain`: empty when the working tree is clean.
    pub async fn status_porcelain(&self, root: &Path) -> Result<String, GitError> {
        self.run(root, &["status", "--porcelain"]).await
    }

    /// `git status --porcelain=v1 -z --untracked-files=all`: the untracked files, sorted.
    ///
    /// Reads only, through the same timeout and `GIT_OPTIONAL_LOCKS=0` as every other read, so the
    /// listing cannot take the index lock a running agent may hold. Ignored files never appear.
    pub async fn list_untracked(&self, cwd: &Path) -> Result<Vec<String>, GitError> {
        let text = self
            .run(
                cwd,
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            )
            .await?;
        Ok(parse_untracked(&text))
    }

    /// `git diff --name-only --diff-filter=U`: the paths a merge left unmerged.
    pub async fn unmerged(&self, root: &Path) -> Result<String, GitError> {
        self.run(root, &["diff", "--name-only", "--diff-filter=U"])
            .await
    }

    /// `git rev-list --left-right --count <left>...<right>`: how many commits each side holds.
    ///
    /// The caller hands over refs it has already validated for the same reasons as
    /// [`Git::tracking`]: the range is built from them, so an empty name, an option-shaped name or
    /// one carrying whitespace is refused here instead of reaching git as a different question.
    pub async fn count_left_right(
        &self,
        root: &Path,
        left: &str,
        right: &str,
    ) -> Result<(usize, usize), GitError> {
        for value in [left, right] {
            if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_whitespace)
            {
                return Err(GitError::Forbidden {
                    subcommand: format!("rev-list --left-right --count {left}...{right}"),
                });
            }
        }
        let range = format!("{left}...{right}");
        let text = self
            .run(root, &["rev-list", "--left-right", "--count", &range])
            .await?;
        let mut counts = text.split_whitespace();
        let parsed = counts
            .next()
            .and_then(|count| count.parse().ok())
            .zip(counts.next().and_then(|count| count.parse().ok()));
        parsed.ok_or_else(|| GitError::Failed {
            subcommand: "rev-list --left-right --count".to_string(),
            status: None,
            stderr: format!("git printed no two counts: {}", text.trim()),
        })
    }

    /// `git remote get-url <remote>`, `None` when there is no such remote.
    pub async fn remote_url(&self, root: &Path, remote: &str) -> Result<Option<String>, GitError> {
        match self.run(root, &["remote", "get-url", remote]).await {
            Ok(text) => Ok(Some(text.trim().to_string())),
            // No such remote is a normal state, not a failure.
            Err(GitError::Failed { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// What `branch` tracks, read without reading the config directly.
    ///
    /// Only the upstream is read: a configured `remote.<name>.push` refspec is deliberately not
    /// resolved here, because this daemon pushes the branch under its own name to its upstream.
    /// The caller has already refused a branch git could read as an option: this repeats the rule
    /// because the output is only useful for a branch that exists and can never reach git as a flag.
    pub async fn tracking(&self, root: &Path, branch: &str) -> Result<Tracking, GitError> {
        if branch.is_empty() || branch.starts_with('-') || branch.chars().any(char::is_whitespace) {
            return Err(GitError::Forbidden {
                subcommand: format!("for-each-ref refs/heads/{branch}"),
            });
        }
        let reference = format!("refs/heads/{branch}");
        // `%00` is git's own escape for a NUL byte, so the two fields stay separable whatever a
        // remote or a branch is named.
        let format = "--format=%(upstream:remotename)%00%(upstream:short)";
        let text = self
            .run(root, &["for-each-ref", format, &reference])
            .await?;
        Ok(parse_tracking(&text))
    }

    /// How the checked-out branch relates to `@{upstream}`, `None` when it tracks nothing.
    pub async fn ahead_behind(&self, root: &Path) -> Result<Option<AheadBehind>, GitError> {
        let text = match self
            .run(
                root,
                &["rev-list", "--count", "--left-right", "@{upstream}...HEAD"],
            )
            .await
        {
            Ok(text) => text,
            // A branch with no upstream is a normal state, not a failure.
            Err(GitError::Failed { .. }) => return Ok(None),
            Err(error) => return Err(error),
        };
        // `<behind>\t<ahead>`, because the left side of the range is the upstream.
        let mut counts = text.split_whitespace();
        let (Some(behind), Some(ahead)) = (counts.next(), counts.next()) else {
            return Ok(None);
        };
        let (Ok(behind), Ok(ahead)) = (behind.parse(), ahead.parse()) else {
            return Ok(None);
        };
        Ok(Some(AheadBehind { ahead, behind }))
    }

    /// The patch of one comparison, capped at this runner's stdout limit.
    ///
    /// `target` is what to compare against; `None` means the index and the working tree. Renames
    /// are detected, colour is off, and an external diff or textconv driver is refused, so the
    /// patch is git's own text and no program of the repository's choosing runs.
    pub async fn diff(
        &self,
        root: &Path,
        target: Option<&str>,
        ignore_whitespace: bool,
    ) -> Result<Patch, GitError> {
        // The prefixes are forced so repository configuration cannot change the shape of the
        // patch the parser reads, and `--no-relative` keeps the paths repository-relative.
        let target: Vec<&str> = target.into_iter().collect();
        self.diff_args(root, &target, ignore_whitespace).await
    }

    /// The patch of whatever `extra` selects (`--cached`, revisions), with the same fixed options as
    /// [`Git::diff`]. The caller has already refused anything that starts with a dash.
    pub async fn diff_args(
        &self,
        root: &Path,
        extra: &[&str],
        ignore_whitespace: bool,
    ) -> Result<Patch, GitError> {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-M",
        ];
        if ignore_whitespace {
            args.push("-w");
        }
        args.extend_from_slice(extra);
        let output = self.run_raw(root, &args, self.stdout_limit).await?;
        Ok(Patch {
            text: String::from_utf8_lossy(&output.stdout).into_owned(),
            truncated: output.truncated,
        })
    }

    // ------------------------------------------------------------------ writes

    /// `git add -A`: stage every change, deletions and untracked files included.
    pub async fn add_all(&self, root: &Path) -> Result<(), GitError> {
        self.run_write(root, &["add", "-A"]).await.map(|_| ())
    }

    /// `git commit -m <message>`: commit what is staged.
    pub async fn commit(&self, root: &Path, message: &str) -> Result<(), GitError> {
        self.run_write(root, &["commit", "-m", message])
            .await
            .map(|_| ())
    }

    /// `git checkout <ref>`: move the working tree to a branch or commit.
    pub async fn checkout(&self, root: &Path, reference: &str) -> Result<(), GitError> {
        self.run_write(root, &["checkout", reference])
            .await
            .map(|_| ())
    }

    /// `git checkout -b <branch> --track <remote-ref>`: create a branch from a remote-tracking ref.
    pub async fn checkout_new_tracking(
        &self,
        root: &Path,
        branch: &str,
        remote_ref: &str,
    ) -> Result<(), GitError> {
        self.run_write(root, &["checkout", "-b", branch, "--track", remote_ref])
            .await
            .map(|_| ())
    }

    /// `git merge <ref>`.
    pub async fn merge(&self, root: &Path, reference: &str) -> Result<(), GitError> {
        self.run_write(root, &["merge", reference])
            .await
            .map(|_| ())
    }

    /// `git merge --squash <ref>`: apply the changes without recording a merge commit.
    pub async fn merge_squash(&self, root: &Path, reference: &str) -> Result<(), GitError> {
        self.run_write(root, &["merge", "--squash", reference])
            .await
            .map(|_| ())
    }

    /// `git merge --abort`: put a conflicted merge back the way it was.
    pub async fn merge_abort(&self, root: &Path) -> Result<(), GitError> {
        self.run_write(root, &["merge", "--abort"])
            .await
            .map(|_| ())
    }

    /// `git rebase --abort`: put a conflicted rebase back the way it was.
    pub async fn rebase_abort(&self, root: &Path) -> Result<(), GitError> {
        self.run_write(root, &["rebase", "--abort"])
            .await
            .map(|_| ())
    }

    /// `git reset --merge`: clear an unmerged index that has no `MERGE_HEAD` to abort.
    ///
    /// A squash merge leaves conflicts behind without recording a merge, so `merge --abort` refuses
    /// it. `reset --merge` keeps HEAD and the rest of the tree and only settles the conflicting
    /// paths, which is what makes restoring the original branch possible.
    pub async fn reset_merge(&self, root: &Path) -> Result<(), GitError> {
        self.run_write(root, &["reset", "--merge"])
            .await
            .map(|_| ())
    }

    /// `git worktree prune`: drop the records of worktrees whose directory is gone.
    ///
    /// A write, not a read: it rewrites `worktrees/` metadata, so it goes through the write surface
    /// with the write timeout and its own environment. The caller treats a failure as best effort.
    pub async fn worktree_prune(&self, cwd: &Path) -> Result<(), GitError> {
        self.run_write(cwd, &["worktree", "prune"])
            .await
            .map(|_| ())
    }

    /// `git pull`: fetch and integrate the current branch's upstream.
    pub async fn pull(&self, root: &Path) -> Result<(), GitError> {
        self.run_write(root, &["pull"]).await.map(|_| ())
    }

    /// `git push <tail>`, where `tail` is the already validated part after `push`, such as
    /// `["-u", "origin", "HEAD:refs/heads/main"]`.
    pub async fn push(&self, root: &Path, args: &[&str]) -> Result<(), GitError> {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("push");
        full.extend_from_slice(args);
        self.run_write(root, &full).await.map(|_| ())
    }

    /// `git --literal-pathspecs reset -q HEAD -- <paths>`: unstage the paths.
    pub async fn reset_paths(&self, root: &Path, paths: &[&str]) -> Result<(), GitError> {
        self.run_write(root, &with_paths(&["reset", "-q", "HEAD"], paths))
            .await
            .map(|_| ())
    }

    /// `git --literal-pathspecs rm --cached -r -q --ignore-unmatch -- <paths>`: unstage on an
    /// unborn head, where there is no commit to reset to.
    pub async fn rm_cached(&self, root: &Path, paths: &[&str]) -> Result<(), GitError> {
        let head = ["rm", "--cached", "-r", "-q", "--ignore-unmatch"];
        self.run_write(root, &with_paths(&head, paths))
            .await
            .map(|_| ())
    }

    /// `git --literal-pathspecs checkout -q -- <paths>`: restore the paths from the index.
    pub async fn checkout_paths(&self, root: &Path, paths: &[&str]) -> Result<(), GitError> {
        self.run_write(root, &with_paths(&["checkout", "-q"], paths))
            .await
            .map(|_| ())
    }

    /// `git --literal-pathspecs clean -fd -q -- <paths>`: delete the untracked paths.
    pub async fn clean_paths(&self, root: &Path, paths: &[&str]) -> Result<(), GitError> {
        self.run_write(root, &with_paths(&["clean", "-fd", "-q"], paths))
            .await
            .map(|_| ())
    }

    /// `git --literal-pathspecs status --porcelain=v1 -z -- <paths>`: their status, NUL separated.
    pub async fn status_paths(&self, root: &Path, paths: &[&str]) -> Result<String, GitError> {
        let args = with_paths(&["status", "--porcelain=v1", "-z"], paths);
        let stdout = self.run_write(root, &args).await?;
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }

    /// Runs one allowed write and returns its raw stdout.
    ///
    /// The shape is checked by [`argv_write`] before a process exists, so a refused shape costs no
    /// spawn, and a write's own environment keeps the mandatory locks.
    pub async fn run_write(&self, root: &Path, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let subcommand = args.first().copied().unwrap_or_default().to_string();
        let child = self.spawn_write(root, args)?;
        let output = collect(child, subcommand, DEFAULT_STDOUT_LIMIT, WRITE_TIMEOUT).await?;
        Ok(output.stdout)
    }

    /// Runs one allowed read and returns its stdout.
    async fn run(&self, root: &Path, args: &[&str]) -> Result<String, GitError> {
        let output = self.run_raw(root, args, self.stdout_limit).await?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Runs one allowed read, keeping at most `limit` bytes of stdout.
    async fn run_raw(
        &self,
        root: &Path,
        args: &[&str],
        limit: usize,
    ) -> Result<RawOutput, GitError> {
        let subcommand = args.first().copied().unwrap_or_default().to_string();
        let child = self.spawn(root, args)?;
        collect(child, subcommand, limit, self.timeout).await
    }

    /// Builds a read process, without running it.
    fn spawn(&self, root: &Path, args: &[&str]) -> Result<tokio::process::Child, GitError> {
        let subcommand = args.first().copied().unwrap_or_default().to_string();
        self.spawn_argv(argv(root, args)?, subcommand, &SET_ENV)
    }

    /// Builds a write process, without running it.
    ///
    /// Same binary, same no-shell argv, different environment: [`WRITE_ENV`] leaves the mandatory
    /// locks alone.
    fn spawn_write(&self, root: &Path, args: &[&str]) -> Result<tokio::process::Child, GitError> {
        let subcommand = args.first().copied().unwrap_or_default().to_string();
        self.spawn_argv(argv_write(root, args)?, subcommand, &WRITE_ENV)
    }

    /// Builds the process with one argv and one environment.
    fn spawn_argv(
        &self,
        argv: Vec<OsString>,
        subcommand: String,
        env: &[(&str, &str)],
    ) -> Result<tokio::process::Child, GitError> {
        let mut command = tokio::process::Command::new(&self.program);
        command
            .args(argv)
            // No terminal to answer a prompt on, and no orphan if the daemon goes away.
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for name in CLEARED_ENV {
            command.env_remove(name);
        }
        for (name, value) in env {
            command.env(name, value);
        }
        command.spawn().map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => GitError::Missing,
            _ => GitError::Io {
                subcommand,
                message: error.to_string(),
            },
        })
    }
}

/// What one invocation wrote.
struct RawOutput {
    stdout: Vec<u8>,
    truncated: bool,
}

/// Collects one child's output under `timeout`, failing on a non-zero exit.
///
/// The cap is the answer: when stdout fills it, the child is killed rather than let run on, and
/// stderr is not read first because a child blocked on a full stdout pipe never closes it.
async fn collect(
    mut child: tokio::process::Child,
    subcommand: String,
    limit: usize,
    timeout: Duration,
) -> Result<RawOutput, GitError> {
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let read = async move {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let truncated = read_capped(&mut stdout, &mut out, limit).await?;
        if truncated {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Ok::<_, io::Error>((true, None, out, err));
        }
        read_capped(&mut stderr, &mut err, STDERR_LIMIT).await?;
        let status = child.wait().await?;
        Ok((false, Some(status), out, err))
    };

    let (truncated, status, stdout, stderr) = tokio::time::timeout(timeout, read)
        .await
        .map_err(|_| GitError::Timeout {
            seconds: timeout.as_secs(),
        })?
        .map_err(|error| GitError::Io {
            subcommand: subcommand.clone(),
            message: error.to_string(),
        })?;

    // A killed read has no meaningful status; the cap already decided the answer.
    if let Some(status) = status {
        if !status.success() {
            return Err(GitError::Failed {
                subcommand,
                status: status.code(),
                stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
            });
        }
    }
    Ok(RawOutput { stdout, truncated })
}

/// The argv git is invoked with: `-C <root>`, then one allowed read.
pub fn argv(root: &Path, args: &[&str]) -> Result<Vec<OsString>, GitError> {
    let subcommand = args.first().copied().unwrap_or_default();
    if !ALLOWED.contains(&subcommand) {
        return Err(GitError::Forbidden {
            subcommand: subcommand.to_string(),
        });
    }
    // `worktree` also moves, prunes and locks worktrees. Only the list and the two shapes this
    // daemon itself runs are allowed, so no flag can be slipped in.
    if subcommand == "worktree" && !worktree_allowed(args) {
        return Err(GitError::Forbidden {
            subcommand: format!("worktree {}", args.get(1).copied().unwrap_or_default()),
        });
    }
    let mut full = Vec::with_capacity(args.len() + 2);
    full.push(OsString::from("-C"));
    full.push(root.as_os_str().to_os_string());
    full.extend(args.iter().map(OsString::from));
    Ok(full)
}

/// The `worktree` invocations the read surface runs: `list`, `add -b <branch> <path> <base>`, and
/// `remove [--force] <path>`. `prune` is a write and is only spelled in [`write_allowed`].
fn worktree_allowed(args: &[&str]) -> bool {
    match args.get(1).copied() {
        Some("list") => args.len() == 2 || (args.len() == 3 && args[2] == "--porcelain"),
        Some("add") => {
            args.len() == 6
                && args[2] == "-b"
                && !args[3].starts_with('-')
                && !args[4].starts_with('-')
                && !args[5].starts_with('-')
        }
        Some("remove") => match args.len() {
            3 => !args[2].starts_with('-'),
            4 => args[2] == "--force" && !args[3].starts_with('-'),
            _ => false,
        },
        _ => false,
    }
}

/// The argv git is invoked with for a write: `-C <root>`, then exactly one allowed shape.
///
/// The write surface is deliberately separate from [`argv`]. A read verb cannot be spelled here and
/// a write verb cannot be spelled there, so neither list has to be trusted for the other's question.
/// Each accepted shape is the literal argument vector the daemon itself builds; every ref, remote and
/// path is also checked structurally, so nothing that looks like an option, a range, a network address
/// or an escape from the working tree can reach git.
pub fn argv_write(root: &Path, args: &[&str]) -> Result<Vec<OsString>, GitError> {
    if !write_allowed(args) {
        return Err(GitError::Forbidden {
            subcommand: write_shape(args),
        });
    }
    let mut full = Vec::with_capacity(args.len() + 2);
    full.push(OsString::from("-C"));
    full.push(root.as_os_str().to_os_string());
    full.extend(args.iter().map(OsString::from));
    Ok(full)
}

/// Whether `args` is one of the exact write shapes this daemon runs.
///
/// The or-patterns below keep every shape literal: a missing flag or an extra one matches nothing, so
/// the list cannot be widened by accident.
fn write_allowed(args: &[&str]) -> bool {
    match args {
        ["add", "-A"]
        | ["merge" | "rebase", "--abort"]
        | ["pull"]
        | ["reset", "--merge"]
        | ["worktree", "prune"] => true,
        ["commit", "-m", message] => commit_message(message),
        ["checkout" | "merge", reference] | ["merge", "--squash", reference] => ref_name(reference),
        ["checkout", "-b", branch, "--track", remote_ref] => {
            ref_name(branch) && ref_name(remote_ref)
        }
        ["push", remote, head] => remote_name(remote) && head_ref(head),
        // The upstream form publishes a bare branch, so only `origin` may name that remote.
        ["push", "-u", remote, head] => {
            remote_name(remote) && (head_ref(head) || (*remote == "origin" && ref_name(head)))
        }
        [PATHSPECS, "reset", "-q", "HEAD", "--", paths @ ..]
        | [PATHSPECS, "rm", "--cached", "-r", "-q", "--ignore-unmatch", "--", paths @ ..]
        | [PATHSPECS, "checkout", "-q", "--", paths @ ..]
        | [PATHSPECS, "clean", "-fd", "-q", "--", paths @ ..]
        | [PATHSPECS, "status", "--porcelain=v1", "-z", "--", paths @ ..] => paths_allowed(paths),
        _ => false,
    }
}

/// A ref, branch, remote-tracking ref or head branch that may be handed to git.
///
/// Never an option, never a range, never a name that addresses another repository through a colon,
/// never whitespace and never a NUL. Upstream's `assertSafeGitRef` makes the same refusal.
fn ref_name(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value.contains("..")
        && !value.contains(':')
        && !value.contains('\0')
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A remote *name*: a ref-shaped word that cannot be a URL, a host or a path.
fn remote_name(value: &str) -> bool {
    ref_name(value) && !value.contains(['/', '\\', '@'])
}

/// `HEAD:refs/heads/<branch>`, with a branch that passes [`ref_name`].
fn head_ref(value: &str) -> bool {
    value.strip_prefix("HEAD:refs/heads/").is_some_and(ref_name)
}

/// A commit message: something to say, with no NUL and not only whitespace.
///
/// A leading dash is fine: `-m` consumes its value, so it can never be read as an option.
fn commit_message(value: &str) -> bool {
    !value.is_empty() && !value.contains('\0') && !value.chars().all(char::is_whitespace)
}

/// At least one path, each of them a confined working-tree path.
fn paths_allowed(paths: &[&str]) -> bool {
    !paths.is_empty() && paths.iter().all(|path| path_name(path))
}

/// A client path that may reach git: relative, non-empty, with no `..` and no `.git` component.
fn path_name(value: &str) -> bool {
    if value.is_empty() || value.contains('\0') || value.starts_with('-') {
        return false;
    }
    let path = Path::new(value);
    !path.is_absolute()
        && path.components().all(|component| match component {
            // Git on Windows ignores the case of the metadata directory, so this does too.
            Component::Normal(name) => !name.to_string_lossy().eq_ignore_ascii_case(GIT_DIR_NAME),
            Component::CurDir => true,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => false,
        })
}

/// The argv of one path-scoped write: the literal-pathspecs prefix, the subcommand and `-- <paths>`.
fn with_paths<'a>(head: &[&'a str], paths: &'a [&'a str]) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(head.len() + paths.len() + 2);
    args.push(PATHSPECS);
    args.extend_from_slice(head);
    args.push("--");
    args.extend_from_slice(paths);
    args
}

/// The leading words of a refused shape, so the error names what was attempted without echoing a
/// message or a path.
fn write_shape(args: &[&str]) -> String {
    let words: Vec<&str> = args
        .iter()
        .copied()
        .filter(|word| *word != PATHSPECS)
        .collect();
    match words.as_slice() {
        [] => String::new(),
        [verb, object, ..] if !object.starts_with('-') && *object != "--" => {
            format!("{verb} {object}")
        }
        [verb, ..] => (*verb).to_string(),
    }
}

/// Reads `reader` into `buffer`, keeping at most `limit` bytes.
///
/// Returns whether bytes were left behind, which is how a cap stops a read instead of buffering
/// whatever a generated directory holds.
async fn read_capped<R>(reader: &mut R, buffer: &mut Vec<u8>, limit: usize) -> io::Result<bool>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut chunk = [0_u8; 8192];
    loop {
        let read = reader.read(&mut chunk).await?;
        if read == 0 {
            return Ok(false);
        }
        let room = limit.saturating_sub(buffer.len());
        if read > room {
            buffer.extend_from_slice(&chunk[..room]);
            return Ok(true);
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

/// One commit read from `git log`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedCommit {
    /// The full commit id.
    pub sha: String,
    /// The abbreviated id.
    pub short_sha: String,
    /// The author's name.
    pub author_name: String,
    /// The author date, ISO 8601.
    pub author_date: String,
    /// The first line of the message.
    pub subject: String,
    /// The files it changed: path, added, removed and `added`/`modified`/`deleted`/`renamed`.
    pub files: Vec<(String, u64, u64, &'static str)>,
}

/// One worktree from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedWorktree {
    /// Where it lives.
    pub path: String,
    /// The checked-out commit.
    pub head: Option<String>,
    /// The branch name, `None` when the head is detached.
    pub branch: Option<String>,
}

/// One ref from `git for-each-ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    /// The full ref name, such as `refs/heads/main` or `refs/remotes/origin/main`.
    pub refname: String,
    /// The tip's committer date, unix seconds.
    pub committer_date: i64,
}

/// What a branch tracks, from one `for-each-ref`.
///
/// Both fields are empty when git has no answer, which is how a branch with no upstream reads: the
/// caller decides what that means instead of guessing here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tracking {
    /// The remote the upstream lives on, empty when the branch tracks nothing.
    pub upstream_remote: String,
    /// The upstream as `<remote>/<branch>`, empty when the branch tracks nothing.
    pub upstream_ref: String,
}

/// The new path a `--numstat` row names: `a => b` and `dir/{a => b}/f` both name where a rename ended.
fn numstat_path(path: &str) -> String {
    if let (Some(open), Some(close)) = (path.find('{'), path.find('}')) {
        let inside = &path[open + 1..close];
        if let Some((_, new)) = inside.split_once(" => ") {
            let joined = format!("{}{}{}", &path[..open], new, &path[close + 1..]);
            return joined.replace("//", "/");
        }
    }
    match path.split_once(" => ") {
        Some((_, new)) => new.to_string(),
        None => path.to_string(),
    }
}

/// Joins a `--numstat` log and a `--name-status` log of the same range, commit by commit.
fn join_log(numstat: &str, statuses: &str) -> Vec<LoggedCommit> {
    fn blocks(text: &str) -> Vec<(Vec<&str>, Vec<&str>)> {
        text.split('\u{1}')
            .filter(|block| !block.trim().is_empty())
            .map(|block| {
                let mut lines = block.lines();
                let header: Vec<&str> = lines.next().unwrap_or_default().split('\u{1f}').collect();
                (
                    header,
                    lines.filter(|line| !line.trim().is_empty()).collect(),
                )
            })
            .collect()
    }
    let counts = blocks(numstat);
    let kinds = blocks(statuses);
    counts
        .into_iter()
        .enumerate()
        .filter(|(_, (header, _))| header.len() >= 5)
        .map(|(index, (header, rows))| {
            let status_rows = kinds
                .get(index)
                .map(|(_, rows)| rows.as_slice())
                .unwrap_or_default();
            let files = rows
                .iter()
                .filter_map(|row| {
                    let mut parts = row.splitn(3, '\t');
                    let added = parts.next()?;
                    let removed = parts.next()?;
                    let path = numstat_path(parts.next()?);
                    // A binary file counts as `-`.
                    let additions = added.parse().unwrap_or(0);
                    let deletions = removed.parse().unwrap_or(0);
                    let status = status_rows
                        .iter()
                        .find_map(|status_row| {
                            let columns: Vec<&str> = status_row.split('\t').collect();
                            let kind = columns.first()?.chars().next()?;
                            let last = *columns.last()?;
                            (last == path).then_some(match kind {
                                'A' => "added",
                                'D' => "deleted",
                                'R' => "renamed",
                                _ => "modified",
                            })
                        })
                        .unwrap_or("modified");
                    Some((path, additions, deletions, status))
                })
                .collect();
            LoggedCommit {
                sha: header[0].to_string(),
                short_sha: header[1].to_string(),
                author_name: header[2].to_string(),
                author_date: header[3].to_string(),
                subject: header[4].to_string(),
                files,
            }
        })
        .collect()
}

/// Parses `git worktree list --porcelain`: blank-line separated blocks of `key value` lines.
fn parse_worktrees(text: &str) -> Vec<ListedWorktree> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut path = None;
            let mut head = None;
            let mut branch = None;
            for line in block.lines() {
                let line = line.trim_end_matches('\r');
                if let Some(value) = line.strip_prefix("worktree ") {
                    path = Some(value.to_string());
                } else if let Some(value) = line.strip_prefix("HEAD ") {
                    head = Some(value.to_string());
                } else if let Some(value) = line.strip_prefix("branch ") {
                    branch = Some(
                        value
                            .strip_prefix("refs/heads/")
                            .unwrap_or(value)
                            .to_string(),
                    );
                }
            }
            Some(ListedWorktree {
                path: path?,
                head,
                branch,
            })
        })
        .collect()
}

/// The worktree path from the first `for-each-ref` line, `None` when no checkout holds it.
///
/// The line is `<refname>\0<worktreepath>`, and git writes an empty second field for a branch no
/// worktree has checked out.
fn parse_worktree_path(text: &str) -> Option<PathBuf> {
    // The refname is the first field; the path is whatever follows its NUL.
    let (_, path) = text.lines().next()?.split_once('\0')?;
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// The untracked paths from `git status --porcelain=v1 -z --untracked-files=all`.
///
/// Each entry is `XY <path>\0`. Only `??` is kept, so a tracked modification, a staged addition
/// and an ignored file all fall away. A rename or a copy occupies a second field naming where the
/// file came from; that field is consumed here, so a source path that happens to start with `??`
/// can never be read as an entry. A path that is absolute, repeats `..`, or is empty is skipped
/// defensively, and the answer is sorted so two runs over the same tree agree.
fn parse_untracked(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = text.split('\0');
    while let Some(field) = fields.next() {
        let bytes = field.as_bytes();
        // `XY <path>`: two status columns, one space, at least one path byte.
        if bytes.len() < 4 {
            continue;
        }
        if matches!(bytes[0], b'R' | b'C') {
            // The second field is the source path, not a status of its own.
            let _ = fields.next();
            continue;
        }
        if !bytes.starts_with(b"??") {
            continue;
        }
        let path = &field[3..];
        if untracked_path(path) {
            paths.push(path.to_string());
        }
    }
    paths.sort();
    paths
}

/// A working-tree path a synthesized diff may name: relative, non-empty and without `..`.
fn untracked_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('\0')
        && !Path::new(value).is_absolute()
        && !Path::new(value).components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

/// Splits the first `for-each-ref` line into the two tracking fields, in format order.
fn parse_tracking(text: &str) -> Tracking {
    let line = text.lines().next().unwrap_or_default();
    let mut fields = line.split('\0');
    let mut field = || fields.next().unwrap_or_default().to_string();
    Tracking {
        upstream_remote: field(),
        upstream_ref: field(),
    }
}

/// A requested `cwd` proven to be a registered workspace directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// The canonical directory git runs in.
    pub cwd: PathBuf,
    /// The workspace record's base branch, which the `base` comparison falls back to.
    pub base_branch: Option<String>,
}

/// Why a requested `cwd` cannot be served.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnchorError {
    /// The path does not exist, or is not a directory that can be resolved.
    #[error("{cwd} cannot be resolved to a directory")]
    Unresolved {
        /// What the request named.
        cwd: String,
    },
    /// The path is not inside any registered workspace.
    #[error("{cwd} is not a registered workspace directory")]
    Unregistered {
        /// The resolved path, so the message names what was actually read.
        cwd: String,
    },
}

/// Resolves `requested` to a registered workspace.
///
/// The request is canonicalized and matched against every registered workspace's `cwd` and
/// `worktree_root`; a directory inside one of them matches it. The most specific match wins, so a
/// worktree cut from a checkout is attributed to the worktree. Anything else is refused here, which
/// is the only reason the rest of this module may run git at all.
pub fn anchor(workspaces: &[Workspace], requested: &str) -> Result<Anchor, AnchorError> {
    let cwd = std::fs::canonicalize(requested).map_err(|_| AnchorError::Unresolved {
        cwd: requested.to_string(),
    })?;

    let mut matched: Option<(usize, &Workspace)> = None;
    for workspace in workspaces {
        for root in workspace_roots(workspace) {
            let Ok(root) = std::fs::canonicalize(&root) else {
                // A workspace whose directory is gone cannot anchor anything.
                continue;
            };
            if !cwd.starts_with(&root) {
                continue;
            }
            let depth = root.components().count();
            let deeper = match matched {
                Some((best, _)) => depth > best,
                None => true,
            };
            if deeper {
                matched = Some((depth, workspace));
            }
        }
    }

    let Some((_, workspace)) = matched else {
        return Err(AnchorError::Unregistered {
            cwd: cwd.display().to_string(),
        });
    };
    Ok(Anchor {
        cwd,
        base_branch: workspace.base_branch.clone(),
    })
}

/// The directories a workspace may be anchored by.
fn workspace_roots(workspace: &Workspace) -> impl Iterator<Item = PathBuf> + '_ {
    std::iter::once(PathBuf::from(&workspace.cwd))
        .chain(workspace.worktree_root.iter().map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;

    use paseo_model::workspace::Workspace;
    use serde_json::json;

    use super::{
        anchor, argv, argv_write, AnchorError, Git, GitError, CLEARED_ENV, SET_ENV, WRITE_ENV,
        WRITE_TIMEOUT,
    };

    /// A fresh directory under the system temp directory, removed by the caller.
    fn scratch(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("paseo-git-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create the scratch directory");
        path
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository with one committed file.
    fn repository(label: &str) -> PathBuf {
        let root = scratch(label);
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "Paseo Tests"]);
        git(&root, &["config", "user.email", "tests@example.com"]);
        std::fs::write(root.join("a.txt"), "hello\n").expect("write the tracked file");
        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "-q", "-m", "one"]);
        root
    }

    fn workspace(cwd: &Path, worktree_root: Option<&Path>) -> Workspace {
        serde_json::from_value(json!({
            "workspaceId": "wks_1",
            "projectId": "prj_1",
            "cwd": cwd.to_string_lossy(),
            "kind": "worktree",
            "displayName": "ws",
            "title": null,
            "branch": "feature/x",
            "worktreeRoot": worktree_root.map(|path| path.to_string_lossy().into_owned()),
            "baseBranch": "main",
            "createdAt": "2026-11-28T00:00:00Z",
            "updatedAt": "2026-11-28T00:00:00Z",
            "archivedAt": null
        }))
        .expect("a workspace record")
    }

    #[test]
    fn the_argument_list_puts_the_root_first_and_allows_only_reads() {
        let read = argv(Path::new("H:/ws"), &["status", "--porcelain"]).expect("an allowed read");
        assert_eq!(
            read,
            vec![
                OsString::from("-C"),
                OsString::from("H:/ws"),
                OsString::from("status"),
                OsString::from("--porcelain"),
            ]
        );

        for allowed in [
            "rev-parse",
            "status",
            "diff",
            "rev-list",
            "remote",
            "merge-base",
            "log",
            "for-each-ref",
        ] {
            assert!(argv(Path::new("H:/ws"), &[allowed]).is_ok(), "{allowed}");
        }
        assert!(argv(Path::new("H:/ws"), &["worktree", "list", "--porcelain"]).is_ok());
        assert!(argv(
            Path::new("H:/ws"),
            &["worktree", "add", "-b", "x", "H:/ws/.worktrees/x", "HEAD"]
        )
        .is_ok());
        assert!(argv(
            Path::new("H:/ws"),
            &["worktree", "remove", "--force", "H:/ws/.worktrees/x"]
        )
        .is_ok());
        // Every other verb, every other flag and every other shape stays refused.
        for args in [
            vec!["worktree", "add", "-B", "x", "H:/ws/.worktrees/x", "HEAD"],
            vec!["worktree", "add", "-b", "x", "H:/ws/.worktrees/x"],
            vec!["worktree", "add", "-b", "x", "--force", "HEAD"],
            vec!["worktree", "remove"],
            vec!["worktree", "remove", "--force"],
            vec!["worktree", "remove", "--force", "H:/ws", "extra"],
            vec!["worktree", "list", "-z"],
            vec!["worktree", "list", "--porcelain", "extra"],
            vec!["worktree", "move", "H:/a", "H:/b"],
            vec!["worktree", "prune"],
            vec!["worktree", "lock", "H:/ws"],
            vec!["worktree", ""],
            vec!["worktree"],
        ] {
            assert!(
                matches!(
                    argv(Path::new("H:/ws"), &args),
                    Err(GitError::Forbidden { .. })
                ),
                "{args:?} must not be runnable"
            );
        }

        for forbidden in [
            "checkout",
            "reset",
            "commit",
            "stash",
            "gc",
            "--version",
            "",
        ] {
            let error = argv(Path::new("H:/ws"), &[forbidden])
                .expect_err("{forbidden} must not be runnable");
            assert!(
                matches!(error, GitError::Forbidden { .. }),
                "{forbidden}: {error:?}"
            );
        }

        // Nothing that could reconfigure git for one invocation.
        assert!(argv(Path::new("H:/ws"), &["-c", "core.pager=cat", "status"]).is_err());
    }

    #[test]
    fn the_environment_disables_prompting_and_index_locks() {
        assert!(SET_ENV.contains(&("GIT_OPTIONAL_LOCKS", "0")));
        assert!(SET_ENV.contains(&("GIT_TERMINAL_PROMPT", "0")));
        for cleared in ["GIT_ASKPASS", "SSH_ASKPASS", "GIT_TERMINAL_PROMPT"] {
            assert!(CLEARED_ENV.contains(&cleared), "{cleared} must be cleared");
        }
    }

    #[tokio::test]
    async fn a_status_read_leaves_the_index_alone() {
        let root = repository("index");
        // Give git a reason to refresh the index: the same content under a new timestamp.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(root.join("a.txt"), "hello\n").expect("rewrite the tracked file");

        let index = root.join(".git").join("index");
        let before = std::fs::read(&index).expect("read the index");

        let git = Git::default();
        let status = git.status_porcelain(&root).await.expect("a clean read");
        assert!(
            status.trim().is_empty(),
            "the file did not change: {status}"
        );

        let after = std::fs::read(&index).expect("read the index");
        assert_eq!(before, after, "the read must not rewrite the index");
        assert!(
            !root.join(".git").join("index.lock").exists(),
            "the read must not leave an index lock behind"
        );
    }

    #[test]
    fn a_numstat_rename_names_where_the_file_ended() {
        use super::numstat_path;
        assert_eq!(numstat_path("src/lib.rs"), "src/lib.rs");
        assert_eq!(numstat_path("old.txt => new.txt"), "new.txt");
        assert_eq!(numstat_path("dir/{old => new}/f.txt"), "dir/new/f.txt");
        assert_eq!(numstat_path("dir/{ => sub}/f.txt"), "dir/sub/f.txt");
    }

    #[test]
    fn a_log_joins_its_line_counts_and_its_statuses_by_commit() {
        use super::join_log;
        let header = "\u{1}aaa\u{1f}aa\u{1f}Ann\u{1f}2026-11-28T00:00:00Z\u{1f}two files\n\n";
        let numstat =
            format!("{header}1\t0\tadded.txt\n2\t1\tsrc/{{old => new}}.rs\n-\t-\tlogo.png\n");
        let statuses = format!("{header}A\tadded.txt\nR090\tsrc/old.rs\tsrc/new.rs\nM\tlogo.png\n");
        let commits = join_log(&numstat, &statuses);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].sha, "aaa");
        assert_eq!(commits[0].subject, "two files");
        assert_eq!(
            commits[0].files,
            vec![
                ("added.txt".to_string(), 1, 0, "added"),
                ("src/new.rs".to_string(), 2, 1, "renamed"),
                ("logo.png".to_string(), 0, 0, "modified"),
            ]
        );
    }

    #[test]
    fn worktrees_are_read_from_the_porcelain_blocks() {
        use super::parse_worktrees;
        let text = "worktree /repo\nHEAD abc\nbranch refs/heads/main\n\nworktree /repo-wt\nHEAD def\ndetached\n";
        let listed = parse_worktrees(text);
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].branch.as_deref(), Some("main"));
        assert_eq!(listed[1].branch, None);
        assert_eq!(listed[1].head.as_deref(), Some("def"));
    }

    #[tokio::test]
    async fn an_untracked_list_reads_a_real_repository() {
        let root = repository("untracked");
        std::fs::create_dir_all(root.join("src").join("nested")).expect("create the directory");
        std::fs::write(root.join("src").join("nested").join("deep.rs"), "x\n").expect("write");
        std::fs::write(root.join("with space.txt"), "y\n").expect("write");
        std::fs::write(root.join("a.txt"), "changed\n").expect("modify the tracked file");
        std::fs::write(root.join(".gitignore"), "ignored.log\n").expect("write the ignore file");
        std::fs::write(root.join("ignored.log"), "noise\n").expect("write the ignored file");

        let listed = Git::default().list_untracked(&root).await.expect("a read");
        // The ignore file is untracked too; the tracked modification and the ignored file are not.
        assert_eq!(
            listed,
            vec![
                ".gitignore".to_string(),
                "src/nested/deep.rs".to_string(),
                "with space.txt".to_string(),
            ]
        );
    }

    #[test]
    fn an_untracked_list_keeps_only_the_untracked_entries() {
        use super::parse_untracked;
        // One porcelain answer with a modified tracked file, a staged addition, an ignored file,
        // two untracked files at different depths, and a path with a space in it.
        let text = " M tracked.txt\0A  staged.txt\0?? new.txt\0!! ignored.log\0\
                    ?? src/nested/deep.rs\0?? with space.txt\0";
        assert_eq!(
            parse_untracked(text),
            vec![
                "new.txt".to_string(),
                "src/nested/deep.rs".to_string(),
                "with space.txt".to_string(),
            ]
        );
    }

    #[test]
    fn an_untracked_list_is_empty_for_a_clean_repository() {
        use super::parse_untracked;
        assert_eq!(parse_untracked(""), Vec::<String>::new());
        assert_eq!(parse_untracked(" M tracked.txt\0"), Vec::<String>::new());
    }

    #[test]
    fn an_untracked_list_skips_an_empty_or_escaping_path() {
        use super::parse_untracked;
        let text = "?? ../escape.txt\0?? H:/abs.txt\0?? \0?? ok.txt\0";
        assert_eq!(parse_untracked(text), vec!["ok.txt".to_string()]);
    }

    #[test]
    fn a_rename_does_not_desynchronize_the_untracked_list() {
        use super::parse_untracked;
        // A rename occupies two NUL fields, and the source field here is a path that itself
        // starts with `??`, so reading it as an entry would invent an untracked file.
        let text = "R  renamed.txt\0?? source-looking.txt\0?? real.txt\0";
        assert_eq!(parse_untracked(text), vec!["real.txt".to_string()]);
    }

    #[test]
    fn the_untracked_status_read_is_one_exact_argv() {
        let read = argv(
            Path::new("H:/ws"),
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )
        .expect("the untracked listing is an allowed read");
        assert_eq!(
            read,
            vec![
                OsString::from("-C"),
                OsString::from("H:/ws"),
                OsString::from("status"),
                OsString::from("--porcelain=v1"),
                OsString::from("-z"),
                OsString::from("--untracked-files=all"),
            ]
        );
    }

    #[test]
    fn the_prune_write_is_one_exact_shape_and_stays_read_forbidden() {
        // Accepted by the write surface, with its exact tail after `-C <root>`.
        assert_eq!(
            write_argv(Path::new("H:/ws"), &["worktree", "prune"]),
            vec![
                "-C".to_string(),
                "H:/ws".to_string(),
                "worktree".to_string(),
                "prune".to_string(),
            ]
        );
        for shape in [
            vec!["worktree", "prune", "--expire", "now"],
            vec!["worktree", "prune", "-v"],
            vec!["worktree", "prune", "--dry-run"],
            vec!["worktree", "list"],
            vec!["worktree", "move", "H:/a", "H:/b"],
            vec!["worktree", "lock", "H:/ws"],
        ] {
            let error = argv_write(Path::new("H:/ws"), &shape)
                .expect_err("this write shape must not be runnable");
            assert!(
                matches!(error, GitError::Forbidden { .. }),
                "{shape:?}: {error:?}"
            );
        }
        // Prune is a write, never a read.
        assert!(matches!(
            argv(Path::new("H:/ws"), &["worktree", "prune"]),
            Err(GitError::Forbidden { .. })
        ));
    }

    #[tokio::test]
    async fn a_revision_resolves_to_its_commit_id_and_an_unknown_one_to_none() {
        let root = repository("rev-sha");
        let git = Git::default();
        let sha = git
            .rev_sha(&root, "HEAD")
            .await
            .expect("a read")
            .expect("HEAD resolves");
        assert_eq!(sha.len(), 40, "sha = {sha}");
        assert_eq!(sha, super::tests::git(&root, &["rev-parse", "HEAD"]).trim());
        assert_eq!(
            git.rev_sha(&root, "no-such-ref").await.expect("a read"),
            None
        );
    }

    #[tokio::test]
    async fn the_merge_base_is_the_fork_point_and_unrelated_histories_have_none() {
        let root = repository("merge-base");
        let fork = git(&root, &["rev-parse", "HEAD"]).trim().to_string();
        git(&root, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(
            root.join("b.txt"),
            "b
",
        )
        .expect("write");
        git(&root, &["add", "b.txt"]);
        git(&root, &["commit", "-q", "-m", "topic"]);
        git(&root, &["checkout", "-q", "main"]);
        std::fs::write(
            root.join("c.txt"),
            "c
",
        )
        .expect("write");
        git(&root, &["add", "c.txt"]);
        git(&root, &["commit", "-q", "-m", "main moved"]);
        git(&root, &["checkout", "-q", "--orphan", "island"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "island"]);

        let git = Git::default();
        assert_eq!(
            git.merge_base(&root, "topic", "main")
                .await
                .expect("a read"),
            Some(fork)
        );
        assert_eq!(
            git.merge_base(&root, "island", "main")
                .await
                .expect("a read"),
            None
        );
    }

    #[tokio::test]
    async fn the_empty_tree_id_is_git_s_own() {
        let root = repository("empty-tree");
        let empty = Git::default().empty_tree(&root).await.expect("a read");
        // Git itself must know the object: a diff against it lists the committed file as added.
        let listing = git(&root, &["diff", "--name-status", &empty, "HEAD"]);
        assert!(listing.starts_with("A	a.txt"), "listing = {listing}");
    }

    #[tokio::test]
    async fn a_diff_can_read_the_index_against_a_revision() {
        let root = repository("cached");
        std::fs::write(
            root.join("a.txt"),
            "staged
",
        )
        .expect("write");
        git(&root, &["add", "a.txt"]);
        std::fs::write(
            root.join("a.txt"),
            "unstaged
",
        )
        .expect("write");

        let git = Git::default();
        let staged = git
            .diff_args(&root, &["--cached", "HEAD"], false)
            .await
            .expect("a read");
        assert!(staged.text.contains("+staged"), "patch = {}", staged.text);
        assert!(!staged.text.contains("unstaged"), "patch = {}", staged.text);
        let worktree = git.diff_args(&root, &[], false).await.expect("a read");
        assert!(
            worktree.text.contains("+unstaged"),
            "patch = {}",
            worktree.text
        );
    }

    #[tokio::test]
    async fn a_missing_binary_and_a_non_zero_exit_are_typed_errors() {
        let missing = Git::with_program("paseo-no-such-git-binary");
        let error = missing
            .rev_parse_toplevel(Path::new("."))
            .await
            .expect_err("no such binary");
        assert!(matches!(error, GitError::Missing), "{error:?}");

        let root = scratch("not-a-repo");
        let error = Git::default()
            .rev_parse_toplevel(&root)
            .await
            .expect_err("not a repository");
        assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn a_timeout_is_an_error_and_not_an_empty_answer() {
        let root = repository("timeout");
        let git = Git::default().with_timeout(Duration::from_nanos(1));
        let error = git
            .rev_parse_toplevel(&root)
            .await
            .expect_err("the read cannot finish in a nanosecond");
        assert!(matches!(error, GitError::Timeout { .. }), "{error:?}");
    }

    #[test]
    fn the_anchor_accepts_a_directory_inside_a_registered_workspace() {
        let checkout = scratch("anchor-checkout");
        let workspace_dir = checkout.join("workspace");
        let nested = workspace_dir.join("src").join("deep");
        std::fs::create_dir_all(&nested).expect("create the nested directory");

        let workspaces = vec![workspace(&workspace_dir, Some(&workspace_dir))];

        let exact = anchor(&workspaces, &workspace_dir.to_string_lossy()).expect("the workspace");
        assert_eq!(exact.cwd, workspace_dir.canonicalize().unwrap());
        assert_eq!(exact.base_branch.as_deref(), Some("main"));

        let inside = anchor(&workspaces, &nested.to_string_lossy()).expect("a directory inside it");
        assert_eq!(inside.cwd, nested.canonicalize().unwrap());
    }

    #[test]
    fn the_anchor_refuses_a_directory_outside_every_workspace() {
        let checkout = scratch("anchor-outside");
        let workspace_dir = checkout.join("workspace");
        let outside = checkout.join("elsewhere");
        std::fs::create_dir_all(&workspace_dir).expect("create the workspace directory");
        std::fs::create_dir_all(&outside).expect("create the outside directory");

        let workspaces = vec![workspace(&workspace_dir, None)];

        let error = anchor(&workspaces, &outside.to_string_lossy()).expect_err("outside");
        assert!(
            matches!(error, AnchorError::Unregistered { .. }),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            format!(
                "{} is not a registered workspace directory",
                outside.canonicalize().unwrap().display()
            )
        );
    }

    #[test]
    fn the_anchor_refuses_a_path_that_does_not_exist() {
        let checkout = scratch("anchor-missing");
        let workspace_dir = checkout.join("workspace");
        std::fs::create_dir_all(&workspace_dir).expect("create the workspace directory");
        let missing = workspace_dir.join("gone");

        let workspaces = vec![workspace(&workspace_dir, None)];

        let error = anchor(&workspaces, &missing.to_string_lossy()).expect_err("no such path");
        assert!(matches!(error, AnchorError::Unresolved { .. }), "{error:?}");
    }

    /// The argv a write would be invoked with, as plain strings.
    fn write_argv(root: &Path, args: &[&str]) -> Vec<String> {
        super::argv_write(root, args)
            .expect("an allowed write")
            .into_iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect()
    }

    /// Every accepted write shape, and the exact tail that must follow `-C <root>`.
    fn accepted_write_cases() -> Vec<(Vec<&'static str>, Vec<&'static str>)> {
        let p = "--literal-pathspecs";
        vec![
            (vec!["add", "-A"], vec!["add", "-A"]),
            (
                vec!["commit", "-m", "Update files"],
                vec!["commit", "-m", "Update files"],
            ),
            (
                vec!["commit", "-m", "two\nlines"],
                vec!["commit", "-m", "two\nlines"],
            ),
            (vec!["checkout", "main"], vec!["checkout", "main"]),
            (
                vec!["checkout", "-b", "feature/x", "--track", "origin/feature/x"],
                vec!["checkout", "-b", "feature/x", "--track", "origin/feature/x"],
            ),
            (vec!["merge", "main"], vec!["merge", "main"]),
            (
                vec!["merge", "--squash", "main"],
                vec!["merge", "--squash", "main"],
            ),
            (vec!["merge", "--abort"], vec!["merge", "--abort"]),
            (vec!["reset", "--merge"], vec!["reset", "--merge"]),
            (vec!["rebase", "--abort"], vec!["rebase", "--abort"]),
            (vec!["pull"], vec!["pull"]),
            (
                vec!["push", "origin", "HEAD:refs/heads/main"],
                vec!["push", "origin", "HEAD:refs/heads/main"],
            ),
            (
                vec!["push", "-u", "origin", "HEAD:refs/heads/main"],
                vec!["push", "-u", "origin", "HEAD:refs/heads/main"],
            ),
            (
                vec!["push", "-u", "origin", "main"],
                vec!["push", "-u", "origin", "main"],
            ),
            (
                vec![p, "reset", "-q", "HEAD", "--", "a.txt", "src/b.txt"],
                vec![p, "reset", "-q", "HEAD", "--", "a.txt", "src/b.txt"],
            ),
            (
                vec![
                    p,
                    "rm",
                    "--cached",
                    "-r",
                    "-q",
                    "--ignore-unmatch",
                    "--",
                    "a.txt",
                ],
                vec![
                    p,
                    "rm",
                    "--cached",
                    "-r",
                    "-q",
                    "--ignore-unmatch",
                    "--",
                    "a.txt",
                ],
            ),
            (
                vec![p, "checkout", "-q", "--", "a.txt"],
                vec![p, "checkout", "-q", "--", "a.txt"],
            ),
            (
                vec![p, "clean", "-fd", "-q", "--", "a.txt"],
                vec![p, "clean", "-fd", "-q", "--", "a.txt"],
            ),
            (
                vec![p, "status", "--porcelain=v1", "-z", "--", "a.txt"],
                vec![p, "status", "--porcelain=v1", "-z", "--", "a.txt"],
            ),
            (vec!["worktree", "prune"], vec!["worktree", "prune"]),
        ]
    }

    /// The shapes the write whitelist refuses on their verb, flags, refs, remotes or message.
    fn refused_write_cases() -> Vec<Vec<&'static str>> {
        vec![
            // Unknown verbs, and reads reached through the write surface.
            vec![],
            vec![""],
            vec!["checkout"],
            vec!["reset", "-q", "HEAD", "--", "a.txt"],
            vec!["status", "--porcelain"],
            vec!["worktree", "list"],
            vec!["-c", "core.pager=cat"],
            vec!["--literal-pathspecs", "push"],
            // add: one exact shape.
            vec!["add"],
            vec!["add", "-A", "extra"],
            vec!["add", "-u"],
            // commit: a message is required and may not be blank or carry a NUL.
            vec!["commit", "-m", ""],
            vec!["commit", "-m", "\n\n"],
            vec!["commit", "-m", "null\0byte"],
            vec!["commit", "--amend"],
            vec!["commit", "-m", "a", "b"],
            // checkout: no option but the one tracked-branch shape.
            vec!["checkout", "-B", "main"],
            vec!["checkout", ""],
            vec!["checkout", "-"],
            vec!["checkout", "../escape"],
            vec!["checkout", "a..b"],
            vec!["checkout", "ma in"],
            vec!["checkout", "a:b"],
            vec!["checkout", "-b", "x", "--track"],
            vec!["checkout", "-b", "x", "--track", "origin/a b"],
            vec!["checkout", "-b", "-x", "--track", "origin/x"],
            // merge: no extra flags, no option-looking ref.
            vec!["merge", "--no-ff", "main"],
            vec!["merge", "-"],
            vec!["merge", "--squash"],
            vec!["merge", "--squash", "a..b"],
            // pull takes no arguments.
            vec!["pull", "--rebase"],
            vec!["pull", "origin"],
            // push: no network-looking remote, no force, one exact head form.
            vec![
                "push",
                "https://example.com/repo.git",
                "HEAD:refs/heads/main",
            ],
            vec![
                "push",
                "git@github.com:owner/repo.git",
                "HEAD:refs/heads/main",
            ],
            vec!["push", "ssh://host/repo", "HEAD:refs/heads/main"],
            vec!["push", "/tmp/remote.git", "HEAD:refs/heads/main"],
            vec!["push", "origin", "main"],
            vec!["push", "", "HEAD:refs/heads/main"],
            vec!["push", "-f", "origin", "HEAD:refs/heads/main"],
            vec!["push", "-u", "origin", "HEAD:refs/heads/a..b"],
            vec!["push", "-u", "upstream", "main"],
            vec!["push", "-u", "origin"],
        ]
    }

    /// The path shapes that must be refused: no list at all, or a path that escapes.
    fn refused_path_cases() -> Vec<Vec<&'static str>> {
        let p = "--literal-pathspecs";
        vec![
            vec![p, "reset", "-q", "HEAD", "--"],
            vec![p, "reset", "-q", "HEAD", "--", ""],
            vec![p, "reset", "-q", "HEAD", "--", "H:/abs.txt"],
            vec![p, "reset", "-q", "HEAD", "--", "../escape.txt"],
            vec![p, "reset", "-q", "HEAD", "--", "a/../escape.txt"],
            vec![p, "reset", "-q", "HEAD", "--", ".git/config"],
            vec![p, "reset", "-q", "HEAD", "--", "a/.git/x"],
            vec![p, "reset", "-q", "HEAD", "--", "-a.txt"],
            vec![p, "reset", "-q", "HEAD"],
            vec![p, "reset", "-q", "HEAD", "a.txt"],
            vec![p, "rm", "--cached", "-r", "-q", "--ignore-unmatch", "--"],
            vec![p, "checkout", "-q", "--"],
            vec![p, "clean", "-fdx", "-q", "--", "a.txt"],
            vec![p, "clean", "-fd", "-q"],
            vec![p, "status", "--porcelain=v1", "-z", "--"],
            vec![p, "status", "--porcelain=v1", "-z", "--", "a\0b"],
        ]
    }

    #[test]
    fn a_write_argv_puts_the_root_first_and_pins_every_accepted_shape() {
        for (args, tail) in accepted_write_cases() {
            let mut expected = vec!["-C".to_string(), "H:/ws".to_string()];
            expected.extend(tail.iter().map(|value| (*value).to_string()));
            assert_eq!(
                write_argv(Path::new("H:/ws"), &args),
                expected,
                "{args:?} must build its exact argv"
            );
        }
    }

    #[test]
    fn a_write_argv_refuses_every_other_shape() {
        let shapes = refused_write_cases()
            .into_iter()
            .chain(refused_path_cases());
        for shape in shapes {
            let error = argv_write(Path::new("H:/ws"), &shape)
                .expect_err("this shape must not be runnable");
            assert!(
                matches!(error, GitError::Forbidden { .. }),
                "{shape:?}: {error:?}"
            );
        }
    }

    #[test]
    fn a_write_keeps_its_mandatory_locks_and_still_disables_prompting() {
        assert_eq!(WRITE_TIMEOUT, Duration::from_secs(120));
        assert!(WRITE_ENV.contains(&("GIT_TERMINAL_PROMPT", "0")));
        assert!(
            !WRITE_ENV
                .iter()
                .any(|(name, _)| *name == "GIT_OPTIONAL_LOCKS"),
            "a write needs its mandatory locks: {WRITE_ENV:?}"
        );
        // A prompt is still impossible, and the askpass helpers stay removed.
        assert!(
            !WRITE_ENV
                .iter()
                .any(|(name, _)| *name == "GIT_ASKPASS" || *name == "SSH_ASKPASS"),
            "the askpass helpers must be cleared, not set: {WRITE_ENV:?}"
        );
    }

    #[tokio::test]
    async fn tracking_refuses_a_branch_git_could_read_as_an_option() {
        let git = Git::default();
        for bad in ["", "-x", "a b", "a\tb"] {
            assert!(
                matches!(
                    git.tracking(Path::new("H:/ws"), bad).await,
                    Err(GitError::Forbidden { .. })
                ),
                "{bad:?} must not be run"
            );
        }
    }

    #[tokio::test]
    async fn a_typed_helper_refuses_before_git_can_run() {
        let git = Git::default();
        let root = Path::new("H:/ws");
        assert!(matches!(
            git.checkout(root, "bad ref").await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.checkout_new_tracking(root, "x", "origin/../x").await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.commit(root, "  ").await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.merge(root, "-").await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.push(root, &["origin", "main"]).await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.reset_paths(root, &[]).await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.rm_cached(root, &["/etc/passwd"]).await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.checkout_paths(root, &["a/.git/b"]).await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.clean_paths(root, &[".."]).await,
            Err(GitError::Forbidden { .. })
        ));
        assert!(matches!(
            git.status_paths(root, &[""]).await,
            Err(GitError::Forbidden { .. })
        ));
    }

    #[tokio::test]
    async fn a_write_stages_commits_unstages_restores_and_cleans_a_real_repository() {
        let root = repository("write");
        let git = Git::default();

        // add_all plus commit creates a commit and leaves the tree clean.
        std::fs::write(root.join("b.txt"), "b\n").expect("write the new file");
        git.add_all(&root).await.expect("stage everything");
        let staged = git.status_paths(&root, &["b.txt"]).await.expect("a read");
        assert!(staged.starts_with("A  b.txt"), "staged = {staged:?}");
        git.commit(&root, "two").await.expect("commit");
        assert_eq!(
            super::tests::git(&root, &["log", "-1", "--format=%s"]).trim(),
            "two"
        );
        assert_eq!(
            git.status_porcelain(&root).await.expect("a read").trim(),
            ""
        );

        // reset_paths unstages a staged addition.
        std::fs::write(root.join("c.txt"), "c\n").expect("write the second file");
        git.add_all(&root).await.expect("stage everything");
        assert!(git
            .status_paths(&root, &["c.txt"])
            .await
            .expect("a read")
            .starts_with("A  c.txt"));
        git.reset_paths(&root, &["c.txt"]).await.expect("unstage");
        let unstaged = git.status_paths(&root, &["c.txt"]).await.expect("a read");
        assert!(unstaged.starts_with("?? c.txt"), "unstaged = {unstaged:?}");

        // checkout_paths restores a modified tracked file.
        std::fs::write(root.join("a.txt"), "changed\n").expect("modify the tracked file");
        git.checkout_paths(&root, &["a.txt"])
            .await
            .expect("restore the file");
        // `core.autocrlf` may hand the file back with CRLF on Windows; the content is what matters.
        let restored = std::fs::read_to_string(root.join("a.txt")).expect("read the file");
        assert_eq!(restored.replace("\r\n", "\n"), "hello\n");

        // clean_paths removes an untracked file.
        assert!(root.join("c.txt").exists());
        git.clean_paths(&root, &["c.txt"]).await.expect("clean");
        assert!(!root.join("c.txt").exists(), "clean must delete it");
    }

    #[test]
    fn the_anchor_matches_the_worktree_root_of_a_registered_workspace() {
        let checkout = scratch("anchor-worktree");
        let worktree = checkout.join("worktree");
        let project = checkout.join("project");
        std::fs::create_dir_all(&worktree).expect("create the worktree");
        std::fs::create_dir_all(&project).expect("create the project");

        // A worktree record whose `cwd` sits inside the checkout it was cut from.
        let workspaces = vec![workspace(&worktree, Some(&project))];

        let matched = anchor(&workspaces, &project.to_string_lossy()).expect("the worktree root");
        assert_eq!(matched.cwd, project.canonicalize().unwrap());
    }
}
