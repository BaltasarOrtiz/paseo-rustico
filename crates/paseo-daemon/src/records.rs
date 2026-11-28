//! Agent records on disk, and the one way the daemon changes them.
//!
//! Every change writes the record first and only then replaces the agent in memory, all under one
//! lock that the store poller also takes. Without that, the poller could read the old file while
//! memory already held the new state, and announce the old state to every client.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_store::PaseoHome;

use crate::state::{AgentChanged, DaemonState};

/// The directory upstream keeps an agent's record in: the drive letter, then the path with every
/// separator turned into `-`.
#[must_use]
pub fn project_dir_name_for_cwd(cwd: &str) -> String {
    let normalized = cwd.replace('\\', "/");
    let bytes = normalized.as_bytes();
    let (root, rest) = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (
            normalized[..1].to_string(),
            normalized[2..].trim_start_matches('/').to_string(),
        )
    } else {
        (
            String::new(),
            normalized.trim_start_matches('/').to_string(),
        )
    };
    let joined = [root, rest.replace('/', "-")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let name = joined.trim_matches('-');
    if name.is_empty() {
        "root".to_string()
    } else {
        name.to_string()
    }
}

/// Where an agent's record lives: the file it was read from, else the one upstream would name.
#[must_use]
pub fn record_path(home: &PaseoHome, agent: &StoredAgent) -> PathBuf {
    let root = home.agents_path();
    let file = format!("{}.json", agent.id);
    let computed = root.join(project_dir_name_for_cwd(&agent.cwd)).join(&file);
    if computed.is_file() {
        return computed;
    }
    // A record written by another layout keeps its place.
    let flat = root.join(&file);
    if flat.is_file() {
        return flat;
    }
    std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join(&file))
        .find(|candidate| candidate.is_file())
        .unwrap_or(computed)
}

/// Writes a record so a reader never sees half of it.
///
/// # Errors
/// Fails when the directory or the file cannot be written.
pub fn write_record(home: &PaseoHome, agent: &StoredAgent) -> std::io::Result<()> {
    let path = record_path(home, agent);
    write_json_atomically(&path, agent)
}

fn write_json_atomically(path: &Path, agent: &StoredAgent) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_vec_pretty(agent).map_err(std::io::Error::other)?;
    // The temporary name does not end in `.json`, so the store scan never reads it.
    let temporary = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, body)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// Changes one agent: writes the new record, replaces the agent in memory and announces it.
/// `None` when there is no such agent.
pub async fn update_agent(
    state: &Arc<DaemonState>,
    agent_id: &str,
    change: impl FnOnce(&mut StoredAgent),
) -> Option<StoredAgent> {
    let _serial = state.agent_write.lock().await;
    let before = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()?;
    let mut after = before.clone();
    change(&mut after);

    if let Err(error) = write_record(&state.home, &after) {
        tracing::warn!(%error, agent = %agent_id, "could not write the agent record");
    }
    if let Some(slot) = state
        .agents
        .write()
        .await
        .iter_mut()
        .find(|agent| agent.id == agent_id)
    {
        *slot = after.clone();
    }
    // Nobody connected is fine.
    let _ = state.agent_changes.send(AgentChanged {
        id: agent_id.to_string(),
        before: Some(Box::new(before)),
    });
    Some(after)
}

/// Adds a new agent: writes its record, then lists it.
///
/// # Errors
/// Fails when the record cannot be written, in which case nothing is listed.
pub async fn insert_agent(state: &Arc<DaemonState>, agent: StoredAgent) -> std::io::Result<()> {
    let _serial = state.agent_write.lock().await;
    write_record(&state.home, &agent)?;
    let id = agent.id.clone();
    {
        let mut agents = state.agents.write().await;
        agents.push(agent);
        agents.sort_by(|left, right| left.id.cmp(&right.id));
    }
    let _ = state.agent_changes.send(AgentChanged { id, before: None });
    Ok(())
}

/// Removes an agent: its record and its place in memory. `false` when there was no such agent.
pub async fn discard_agent(state: &Arc<DaemonState>, agent_id: &str) -> bool {
    let _serial = state.agent_write.lock().await;
    let removed = {
        let mut agents = state.agents.write().await;
        let position = agents.iter().position(|agent| agent.id == agent_id);
        position.map(|index| agents.remove(index))
    };
    let Some(removed) = removed else { return false };
    let _ = std::fs::remove_file(record_path(&state.home, &removed));
    // Nothing keyed by an agent that no longer exists is worth keeping.
    state.forget_bookkeeping(agent_id);
    let _ = state.agent_changes.send(AgentChanged {
        id: agent_id.to_string(),
        before: Some(Box::new(removed)),
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_name_follows_the_drive_and_the_path() {
        assert_eq!(project_dir_name_for_cwd("C:\\foo\\bar"), "C-foo-bar");
        assert_eq!(
            project_dir_name_for_cwd("H:/GitHub Projects/paseo-rustico"),
            "H-GitHub Projects-paseo-rustico"
        );
        assert_eq!(project_dir_name_for_cwd("/home/ana/app"), "home-ana-app");
        assert_eq!(project_dir_name_for_cwd("/"), "root");
    }
}
