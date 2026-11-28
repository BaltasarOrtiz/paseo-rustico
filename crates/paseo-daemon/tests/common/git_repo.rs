//! Throwaway git repositories the checkout tests build themselves.
//!
//! Nothing here touches the daemon's repository or any other repository on the machine: every
//! directory is a fresh one under the system temp directory, and every repository is removed when
//! the test ends. Mutating git commands (`init`, `add`, `commit`, `tag`) are run only inside those
//! directories, to build the states the tests need.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use paseo_store::PaseoHome;
use serde_json::json;

/// A git repository in a temp directory, removed when it goes out of scope.
pub struct Repo {
    root: PathBuf,
}

impl Repo {
    /// A repository with `main` checked out and no commits yet.
    pub fn new(label: &str) -> Self {
        let root = scratch(label);
        let repo = Self { root };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Paseo Tests"]);
        repo.git(&["config", "user.email", "tests@example.com"]);
        // A signing key on the machine must not make the world's commit fail.
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    /// A bare repository, for pretending to be a remote.
    pub fn bare(label: &str) -> Self {
        let root = scratch(label);
        let output = Command::new("git")
            .args(["init", "-q", "--bare", "."])
            .current_dir(&root)
            .output()
            .expect("run git init --bare");
        assert!(
            output.status.success(),
            "git init --bare failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Runs git in the repository and returns its stdout.
    pub fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Writes a text file, creating the directories above it.
    pub fn write(&self, name: &str, contents: &str) {
        self.write_bytes(name, contents.as_bytes());
    }

    /// Writes a binary file, creating the directories above it.
    pub fn write_bytes(&self, name: &str, contents: &[u8]) {
        let path = self.root.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create the file's directory");
        }
        std::fs::write(&path, contents).expect("write the file");
    }

    /// Stages everything and commits it.
    pub fn commit(&self, message: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// Registers this repository as the only workspace of `home`.
    pub fn register(&self, home: &PaseoHome, base_branch: Option<&str>) -> String {
        register_workspace(home, &self.root, base_branch)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Registers one workspace over `cwd` in `home`, and returns its id.
///
/// The daemon reads both registries at start, so this runs before `Harness::start_in`.
pub fn register_workspace(home: &PaseoHome, cwd: &Path, base_branch: Option<&str>) -> String {
    let projects = home.projects_path();
    std::fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    std::fs::write(
        &projects,
        json!([
            {
                "projectId": "prj_1",
                "rootPath": cwd.to_string_lossy(),
                "kind": "git",
                "displayName": "checkout-tests",
                "projectKey": null,
                "customName": null,
                "customIconRevision": null,
                "createdAt": "2026-11-28T00:00:00Z",
                "updatedAt": "2026-11-28T00:00:00Z",
                "archivedAt": null
            }
        ])
        .to_string(),
    )
    .expect("write the projects registry");

    let workspace_id = "wks_checkout".to_string();
    std::fs::write(
        home.workspaces_path(),
        json!([
            {
                "workspaceId": workspace_id,
                "projectId": "prj_1",
                "cwd": cwd.to_string_lossy(),
                "kind": "local_checkout",
                "displayName": "checkout-tests",
                "title": null,
                "branch": "main",
                "baseBranch": base_branch,
                "createdAt": "2026-11-28T00:00:00Z",
                "updatedAt": "2026-11-28T00:00:00Z",
                "archivedAt": null
            }
        ])
        .to_string(),
    )
    .expect("write the workspaces registry");

    workspace_id
}

/// A fresh directory under the system temp directory.
pub fn scratch(label: &str) -> PathBuf {
    let path =
        std::env::temp_dir().join(format!("paseo-checkout-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&path).expect("create the scratch directory");
    path
}
