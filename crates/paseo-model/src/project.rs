//! Projects.
//!
//! A project is a directory registered with the daemon. Its identity is daemon-global and
//! deliberately independent of the directory path, so renaming or moving the directory does not
//! orphan the workspaces underneath it.
//!
//! [`Project`] is the persisted domain record: it mirrors upstream `PersistedProjectRecord` so a
//! `PASEO_HOME` can move between the two implementations without rewriting
//! `<home>/projects/projects.json`.

use serde::{Deserialize, Serialize};

/// The kind of checkout backing a persisted project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PersistedProjectKind {
    /// A git checkout.
    #[serde(rename = "git")]
    Git,
    /// A plain directory, not a git checkout.
    #[serde(rename = "non_git")]
    NonGit,
}

/// A registered project, as upstream persists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Daemon-global identifier. Never derived from the path.
    pub project_id: String,
    /// Absolute path to the project root on the daemon's machine.
    pub root_path: String,
    /// Whether the root is a git checkout.
    pub kind: PersistedProjectKind,
    /// Derived display name. Defaults to the directory name at registration time.
    pub display_name: String,
    /// Legacy compatibility key; upstream normalizes a missing value to `null`.
    #[serde(default)]
    pub project_key: Option<String>,
    /// User-set name overriding [`Project::display_name`]; `None` means "use the derived name".
    #[serde(default)]
    pub custom_name: Option<String>,
    /// Identifies the stored custom icon; `None` means automatic.
    #[serde(default)]
    pub custom_icon_revision: Option<String>,
    /// Creation timestamp, ISO-8601 with an offset.
    pub created_at: String,
    /// Last time anything in this project changed.
    pub updated_at: String,
    /// When the project was archived; archived projects stay in the registry.
    pub archived_at: Option<String>,
}

/// A directory suggestion offered when opening a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySuggestion {
    /// Absolute path.
    pub path: String,
    /// Final path component, for display.
    pub name: String,
    /// Whether a daemon project already points here.
    pub already_registered: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const UPSTREAM_RECORD: &str = r#"{
        "projectId": "prj_parity0001",
        "rootPath": "H:/GitHub Projects/paseo-rustico",
        "kind": "git",
        "displayName": "paseo-rustico",
        "projectKey": null,
        "customName": null,
        "customIconRevision": null,
        "createdAt": "2026-11-27T00:00:00Z",
        "updatedAt": "2026-11-27T00:00:00Z",
        "archivedAt": null
    }"#;

    #[test]
    fn reads_an_upstream_record() {
        let project: Project = serde_json::from_str(UPSTREAM_RECORD).unwrap();
        assert_eq!(project.project_id, "prj_parity0001");
        assert_eq!(project.root_path, "H:/GitHub Projects/paseo-rustico");
        assert_eq!(project.kind, PersistedProjectKind::Git);
        assert_eq!(project.display_name, "paseo-rustico");
        assert_eq!(project.project_key, None);
        assert_eq!(project.custom_name, None);
        assert_eq!(project.custom_icon_revision, None);
        assert_eq!(project.created_at, "2026-11-27T00:00:00Z");
        assert_eq!(project.updated_at, "2026-11-27T00:00:00Z");
        assert_eq!(project.archived_at, None);
    }

    #[test]
    fn treats_absent_optional_fields_as_none_and_writes_them_back_as_null() {
        let raw = r#"{
            "projectId": "prj_1",
            "rootPath": "/tmp/project",
            "kind": "non_git",
            "displayName": "project",
            "createdAt": "2026-11-27T00:00:00Z",
            "updatedAt": "2026-11-27T00:00:00Z",
            "archivedAt": null
        }"#;
        let project: Project = serde_json::from_str(raw).unwrap();
        assert_eq!(project.project_key, None);
        assert_eq!(project.custom_name, None);
        assert_eq!(project.custom_icon_revision, None);

        let value = serde_json::to_value(&project).unwrap();
        assert_eq!(value["projectKey"], json!(null));
        assert_eq!(value["customName"], json!(null));
        assert_eq!(value["customIconRevision"], json!(null));
        assert_eq!(value["archivedAt"], json!(null));
        assert_eq!(value["kind"], json!("non_git"));
    }

    #[test]
    fn rejects_a_kind_outside_the_persisted_enum() {
        let raw = UPSTREAM_RECORD.replace(r#""kind": "git""#, r#""kind": "directory""#);
        assert!(serde_json::from_str::<Project>(&raw).is_err());
    }
}
