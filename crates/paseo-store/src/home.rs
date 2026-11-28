//! The persistence root.
//!
//! Resolution: `PASEO_HOME` when set, otherwise `~/.paseo`. A leading `~` is expanded. The
//! directory is created on demand by [`PaseoHome::ensure`], never by resolution alone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Resolving or preparing the home failed.
#[derive(Debug, thiserror::Error)]
pub enum HomeError {
    /// The home could not be determined: no env var and no user home directory.
    #[error("cannot determine the Paseo home directory")]
    Unresolved,
    /// The directory could not be read or created.
    #[error("cannot prepare {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying failure.
        #[source]
        source: io::Error,
    },
    /// A required file was missing.
    #[error("{0} does not exist")]
    Missing(PathBuf),
}

/// The root of all daemon state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaseoHome {
    root: PathBuf,
}

impl PaseoHome {
    /// Resolves the home from the environment.
    ///
    /// # Errors
    /// Fails when neither `PASEO_HOME` nor a user home directory is available.
    pub fn resolve() -> Result<Self, HomeError> {
        if let Some(value) = std::env::var_os("PASEO_HOME") {
            let value = value.to_string_lossy().into_owned();
            if !value.is_empty() {
                return Ok(Self {
                    root: expand_tilde(&value)?,
                });
            }
        }
        let home = user_home().ok_or(HomeError::Unresolved)?;
        Ok(Self {
            root: home.join(".paseo"),
        })
    }

    /// Uses an explicit directory, bypassing the environment.
    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root itself.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates the root if it does not exist.
    ///
    /// # Errors
    /// Fails when the directory cannot be created.
    pub fn ensure(&self) -> Result<(), HomeError> {
        fs::create_dir_all(&self.root).map_err(|source| HomeError::Io {
            path: self.root.clone(),
            source,
        })
    }

    /// Path to `config.json`.
    #[must_use]
    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.json")
    }

    /// Path to `server-id`.
    #[must_use]
    pub fn server_id_path(&self) -> PathBuf {
        self.root.join("server-id")
    }

    /// Path to `paseo.pid`.
    #[must_use]
    pub fn pid_path(&self) -> PathBuf {
        self.root.join("paseo.pid")
    }

    /// Path to `daemon.log`.
    #[must_use]
    pub fn log_path(&self) -> PathBuf {
        self.root.join("daemon.log")
    }

    /// Path to the projects registry.
    #[must_use]
    pub fn projects_path(&self) -> PathBuf {
        self.root.join("projects").join("projects.json")
    }

    /// Path to the workspaces registry.
    #[must_use]
    pub fn workspaces_path(&self) -> PathBuf {
        self.root.join("projects").join("workspaces.json")
    }

    /// Path to the per-agent record directory.
    #[must_use]
    pub fn agents_path(&self) -> PathBuf {
        self.root.join("agents")
    }

    /// Returns the daemon identity, creating one on first use.
    ///
    /// The file holds a bare UUID with no wrapper, matching the TypeScript daemon so a home can
    /// move between the two implementations.
    ///
    /// # Errors
    /// Fails when the file cannot be read or written.
    pub fn server_id(&self) -> Result<String, HomeError> {
        let path = self.server_id_path();
        match fs::read_to_string(&path) {
            Ok(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return self.regenerate_server_id();
                }
                Ok(trimmed.to_string())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => self.regenerate_server_id(),
            Err(source) => Err(HomeError::Io { path, source }),
        }
    }

    fn regenerate_server_id(&self) -> Result<String, HomeError> {
        self.ensure()?;
        let id = uuid::Uuid::new_v4().to_string();
        let path = self.server_id_path();
        crate::atomic::write_file_atomic(&path, format!("{id}\n").as_bytes())
            .map_err(|source| HomeError::Io { path, source })?;
        Ok(id)
    }
}

fn expand_tilde(raw: &str) -> Result<PathBuf, HomeError> {
    if let Some(rest) = raw.strip_prefix('~') {
        let home = user_home().ok_or(HomeError::Unresolved)?;
        let rest = rest.trim_start_matches(['/', '\\']);
        return Ok(if rest.is_empty() {
            home
        } else {
            home.join(rest)
        });
    }
    Ok(PathBuf::from(raw))
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paseo-home-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn server_id_is_stable_across_calls() {
        let dir = scratch();
        let home = PaseoHome::at(&dir);
        let first = home.server_id().unwrap();
        let second = home.server_id().unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fs::read_to_string(home.server_id_path()).unwrap().trim(),
            first
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn agents_path_lives_under_the_root() {
        let home = PaseoHome::at("C:/tmp/paseo");
        assert!(home.agents_path().ends_with("agents"));
    }

    #[test]
    fn workspaces_path_lives_under_projects() {
        let home = PaseoHome::at("C:/tmp/paseo");
        assert!(home.workspaces_path().ends_with("projects/workspaces.json"));
    }

    #[test]
    fn paths_live_under_the_root() {
        let home = PaseoHome::at("C:/tmp/paseo");
        assert!(home.config_path().ends_with("config.json"));
        assert!(home.projects_path().ends_with("projects.json"));
        assert!(home.pid_path().ends_with("paseo.pid"));
    }
}
