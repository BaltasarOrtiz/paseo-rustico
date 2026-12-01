//! The PTYs this daemon owns, and the events their changes produce.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use paseo_proto::terminal::{TerminalInfo, TerminalSize};
use portable_pty::native_pty_system;
use tokio::sync::broadcast;

use super::program_and_args;
use super::session::{read_loop, wait_loop, Terminal, TerminalError, DEFAULT_COLS, DEFAULT_ROWS};

/// How many terminal events a socket may fall behind before it is told it lagged.
const EVENT_BACKLOG: usize = 256;

/// Something a terminal did that a socket may care about.
#[derive(Debug, Clone)]
pub enum TerminalEvent {
    /// The PTY produced bytes.
    Output {
        /// The terminal that produced them.
        terminal_id: String,
        /// The bytes, unparsed.
        data: Arc<[u8]>,
    },
    /// The process is gone.
    Exited {
        /// The terminal that ended.
        terminal_id: String,
    },
    /// The directory's contents changed: created, killed, renamed or exited.
    Changed {
        /// The terminal that changed.
        terminal_id: String,
    },
}

/// What one create request asks for.
#[derive(Debug, Clone)]
pub struct CreateSpec {
    /// Where the shell runs. Must be absolute.
    pub cwd: String,
    /// The owning workspace.
    pub workspace_id: Option<String>,
    /// A display name.
    pub name: Option<String>,
    /// The program to run instead of the default shell.
    pub command: Option<String>,
    /// Arguments for the program.
    pub args: Vec<String>,
    /// The initial viewport.
    pub size: TerminalSize,
    /// Where a hook reports this terminal's activity. Absent when the daemon has no HTTP address.
    pub activity_url: Option<String>,
}

impl CreateSpec {
    /// A request for the default shell in a directory.
    #[must_use]
    pub fn shell(cwd: impl Into<String>, workspace_id: Option<String>) -> Self {
        Self {
            cwd: cwd.into(),
            workspace_id,
            name: None,
            command: None,
            args: Vec::new(),
            size: TerminalSize {
                rows: DEFAULT_ROWS,
                cols: DEFAULT_COLS,
            },
            activity_url: None,
        }
    }
}

/// Points the installed hook wrapper at this binary, when the platform can name it.
fn bake_hook_cli(command: &mut portable_pty::CommandBuilder) {
    if let Ok(cli) = std::env::current_exe() {
        command.env("PASEO_HOOK_CLI", cli);
    }
}

/// The registry of running terminals.
pub struct TerminalManager {
    registry: Arc<Registry>,
    /// Where the wrapper scripts for `.cmd`/`.bat` targets live.
    script_dir: PathBuf,
}

struct Registry {
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
    events: broadcast::Sender<TerminalEvent>,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalManager {
    /// Builds an empty registry that keeps its wrapper scripts under the system temp directory.
    #[must_use]
    pub fn new() -> Self {
        Self::at(std::env::temp_dir().join("paseo-terminal-scripts"))
    }

    /// Builds an empty registry whose `.cmd`/`.bat` wrapper scripts live under `script_dir`.
    #[must_use]
    pub fn at(script_dir: PathBuf) -> Self {
        Self {
            registry: Arc::new(Registry {
                terminals: Mutex::new(HashMap::new()),
                events: broadcast::channel(EVENT_BACKLOG).0,
            }),
            script_dir,
        }
    }

    /// Listens to every terminal event of this daemon.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<TerminalEvent> {
        self.registry.events.subscribe()
    }

    /// The terminals matching a scope: a workspace, a directory root or everything.
    #[must_use]
    pub fn list(&self, cwd: Option<&str>, workspace_id: Option<&str>) -> Vec<TerminalInfo> {
        let mut terminals: Vec<TerminalInfo> = self
            .registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|terminal| !terminal.is_exited())
            .filter(|terminal| match workspace_id {
                Some(id) => terminal.workspace_id() == Some(id),
                None => true,
            })
            .filter(|terminal| match cwd {
                Some(root) => is_within(root, terminal.cwd()),
                None => true,
            })
            .map(|terminal| terminal.info())
            .collect();
        terminals.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        terminals
    }

    /// One terminal by id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        self.registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    /// Every terminal this daemon knows, without filtering.
    #[must_use]
    pub fn all(&self) -> Vec<Arc<Terminal>> {
        self.registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Spawns one terminal and starts reading its PTY.
    ///
    /// # Errors
    /// Fails for a relative cwd or when the PTY or the program cannot start.
    pub fn create(&self, spec: &CreateSpec) -> Result<Arc<Terminal>, TerminalError> {
        if !Path::new(&spec.cwd).is_absolute() {
            return Err(TerminalError::RelativeCwd);
        }
        if !Path::new(&spec.cwd).is_dir() {
            return Err(TerminalError::MissingCwd(spec.cwd.clone()));
        }
        let name = spec.name.clone().unwrap_or_else(|| {
            let in_directory = self
                .registry
                .terminals
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .values()
                .filter(|terminal| terminal.cwd() == spec.cwd)
                .count();
            format!("Terminal {}", in_directory + 1)
        });
        let id = format!("term_{}", uuid::Uuid::new_v4().simple());
        let activity_token = uuid::Uuid::new_v4().simple().to_string();
        let (program, args, script) = program_and_args(spec, &self.script_dir, &id)?;
        let pty = native_pty_system();
        let pair = pty
            .openpty(pty_size(spec.size))
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        let mut command = portable_pty::CommandBuilder::new(program);
        command.args(args);
        command.cwd(&spec.cwd);
        command.env("TERM", "xterm-256color");
        command.env("TERM_PROGRAM", "kitty");
        command.env("PASEO_TERMINAL_ID", &id);
        if let Some(url) = &spec.activity_url {
            command.env("PASEO_TERMINAL_ACTIVITY_URL", url);
            command.env("PASEO_ACTIVITY_TOKEN", &activity_token);
        }
        bake_hook_cli(&mut command);
        let child = match pair.slave.spawn_command(command) {
            Ok(child) => child,
            Err(error) => {
                remove_script(script.as_deref());
                return Err(TerminalError::Spawn(error.to_string()));
            }
        };
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(|error| {
            remove_script(script.as_deref());
            TerminalError::Spawn(error.to_string())
        })?;
        let writer = pair.master.take_writer().map_err(|error| {
            remove_script(script.as_deref());
            TerminalError::Spawn(error.to_string())
        })?;
        let child = Arc::new(Mutex::new(child));
        let terminal = Arc::new(Terminal::new(
            id.clone(),
            name,
            activity_token,
            spec.cwd.clone(),
            spec.workspace_id.clone(),
            crate::state::now_rfc3339(),
            spec.size,
            writer,
            pair.master,
            Arc::clone(&child),
        ));
        self.registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), Arc::clone(&terminal));
        let output_registry = Arc::clone(&self.registry);
        let output_id = id.clone();
        let exit_registry = Arc::clone(&self.registry);
        let exit_id = id.clone();
        let read_flag = terminal.read_flag();
        let _reader = read_loop(reader, Arc::downgrade(&terminal), read_flag, move |bytes| {
            let _ = output_registry.events.send(TerminalEvent::Output {
                terminal_id: output_id.clone(),
                data: Arc::from(bytes),
            });
        });
        let _waiter = wait_loop(child, Arc::clone(&terminal), move || {
            remove_script(script.as_deref());
            exit_registry
                .terminals
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&exit_id);
            let _ = exit_registry.events.send(TerminalEvent::Exited {
                terminal_id: exit_id.clone(),
            });
            let _ = exit_registry.events.send(TerminalEvent::Changed {
                terminal_id: exit_id,
            });
        });
        let _ = self
            .registry
            .events
            .send(TerminalEvent::Changed { terminal_id: id });
        Ok(terminal)
    }

    /// Kills one terminal. False when no live terminal had that id.
    pub fn kill(&self, id: &str) -> bool {
        let found = self
            .registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let Some(terminal) = found else {
            return false;
        };
        terminal.kill();
        let _ = self.registry.events.send(TerminalEvent::Changed {
            terminal_id: id.to_string(),
        });
        true
    }

    /// Kills every terminal a workspace owns and answers their ids.
    ///
    /// A workspace's shells do not outlive it: upstream kills them inside the same teardown that
    /// archives the workspace (`packages/server/src/server/workspace-archive-service.ts:830-881`).
    pub fn kill_for_workspace(&self, workspace_id: &str) -> Vec<String> {
        let ids: Vec<String> = self
            .registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|terminal| terminal.workspace_id() == Some(workspace_id))
            .map(|terminal| terminal.id().to_string())
            .collect();
        for id in &ids {
            self.kill(id);
        }
        ids
    }

    /// Announces that one terminal's directory entry changed, such as after a rename.
    pub fn announce(&self, id: &str) {
        let _ = self.registry.events.send(TerminalEvent::Changed {
            terminal_id: id.to_string(),
        });
    }

    /// Kills every terminal. The daemon calls this when it stops.
    pub fn shutdown(&self) {
        let terminals: Vec<Arc<Terminal>> = self
            .registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
            .map(|(_, terminal)| terminal)
            .collect();
        for terminal in terminals {
            terminal.kill();
        }
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

const fn pty_size(size: TerminalSize) -> portable_pty::PtySize {
    portable_pty::PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Deletes a wrapper script once its terminal is gone, ignoring an already missing file.
fn remove_script(script: Option<&Path>) {
    if let Some(path) = script {
        let _ = std::fs::remove_file(path);
    }
}

/// Whether the candidate path is the root or lives under it, component by component.
///
/// Windows paths are not case-sensitive, so their components are compared without case. This is a
/// deliberate divergence from upstream, which compares resolved strings as they are
/// (`packages/server/src/server/resolve-workspace-id-for-path.ts:22-45`).
#[must_use]
pub fn is_within(root: &str, candidate: &str) -> bool {
    let root = components(root);
    let candidate = components(candidate);
    root.len() <= candidate.len()
        && root
            .iter()
            .zip(&candidate)
            .all(|(left, right)| same_component(left, right))
}

/// Resolves `.` and `..` lexically, the way upstream's `path.resolve` does before comparing paths
/// (`packages/server/src/server/resolve-workspace-id-for-path.ts:22-45`).
#[must_use]
pub fn normalize_path(path: &str) -> String {
    let mut resolved = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !resolved.pop() {
                    resolved.push("..");
                }
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    resolved.to_string_lossy().into_owned()
}

/// The components of a path, as text.
fn components(path: &str) -> Vec<String> {
    Path::new(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// Whether two path components name the same thing.
fn same_component(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// The program that prints a line and exits.
    fn echo(text: &str) -> (String, Vec<String>) {
        if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec![
                    "/d".to_string(),
                    "/s".to_string(),
                    "/c".to_string(),
                    format!("echo {text}"),
                ],
            )
        } else {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), format!("echo {text}")],
            )
        }
    }

    #[test]
    fn normalization_resolves_dots_without_touching_the_root() {
        assert_eq!(normalize_path("H:/proj/../proj"), r"H:\proj");
        assert_eq!(normalize_path("H:/proj/./sub"), r"H:\proj\sub");
        assert_eq!(normalize_path("H:/proj"), r"H:\proj");
    }

    #[test]
    fn containment_compares_components_and_folds_case_on_windows() {
        assert!(is_within("H:/Work", "H:/Work"));
        assert!(is_within("H:/Work", "H:/Work/sub/dir"));
        assert!(!is_within("H:/Work", "H:/Workshop"));
        assert!(!is_within("H:/Work/sub", "H:/Work"));
        if cfg!(windows) {
            assert!(
                is_within("H:/Work", "h:/work/sub"),
                "Windows paths compare without case"
            );
        }
    }

    #[test]
    fn a_created_terminal_shows_what_its_program_prints() {
        let manager = TerminalManager::new();
        let (program, args) = echo("hello-from-pty");
        let spec = CreateSpec {
            command: Some(program),
            args,
            ..CreateSpec::shell(std::env::temp_dir().to_string_lossy().into_owned(), None)
        };
        let terminal = manager.create(&spec).expect("spawn");
        assert_eq!(terminal.info().name, "Terminal 1");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !terminal.screen_text().contains("hello-from-pty") {
            assert!(
                Instant::now() < deadline,
                "no output reached the screen: {:?} exited={}",
                terminal.screen_text(),
                terminal.is_exited()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        manager.kill(terminal.id());
        assert_eq!(manager.list(None, None), Vec::new());
    }

    #[test]
    fn a_title_reported_by_the_shell_reaches_the_directory_entry() {
        let manager = TerminalManager::new();
        let (program, args) = echo("title-probe");
        let spec = CreateSpec {
            command: Some(program),
            args,
            ..CreateSpec::shell(std::env::temp_dir().to_string_lossy().into_owned(), None)
        };
        let terminal = manager.create(&spec).expect("spawn");
        terminal.feed(b"\x1b]2;fed-title\x07");
        assert_eq!(terminal.info().title.as_deref(), Some("fed-title"));
        manager.kill(terminal.id());
    }

    #[test]
    fn a_batch_script_runs_with_a_spaced_path_and_metacharacter_arguments() {
        let root = std::env::temp_dir().join(format!("paseo script {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("script directory");
        let script = root.join("hello.cmd");
        // %1 keeps its quotes, so the expanded line does not split at the ampersand.
        std::fs::write(&script, "@echo off\r\necho ARG=[%1]\r\n").expect("write script");
        let manager = TerminalManager::new();
        let spec = CreateSpec {
            command: Some(script.to_string_lossy().into_owned()),
            args: vec!["hello world & more".to_string()],
            ..CreateSpec::shell(root.to_string_lossy().into_owned(), None)
        };
        let terminal = manager.create(&spec).expect("spawn the script");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !terminal
            .screen_text()
            .contains("ARG=[\"hello world & more\"]")
        {
            assert!(
                Instant::now() < deadline,
                "the script did not receive its argument: {:?}",
                terminal.screen_text()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        manager.kill(terminal.id());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_cwd_is_refused() {
        let manager = TerminalManager::new();
        let missing = std::env::temp_dir().join(format!("paseo-missing-{}", uuid::Uuid::new_v4()));
        let error = manager
            .create(&CreateSpec::shell(missing.to_string_lossy(), None))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cwd does not exist or is not a directory"),
            "error = {error}"
        );
    }

    #[test]
    fn a_killed_terminal_stops_its_reader() {
        let manager = TerminalManager::new();
        let (program, args) = if cfg!(windows) {
            (
                "ping.exe".to_string(),
                vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
            )
        } else {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "sleep 25".to_string()],
            )
        };
        let spec = CreateSpec {
            command: Some(program),
            args,
            ..CreateSpec::shell(std::env::temp_dir().to_string_lossy().into_owned(), None)
        };
        let terminal = manager.create(&spec).expect("spawn");
        let flag = terminal.read_flag();
        manager.kill(terminal.id());
        // The test must release its own handle: the master is what unblocks the reader.
        drop(terminal);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flag.load(std::sync::atomic::Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "the reader thread outlived its terminal"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn viewport_ownership_decides_who_may_resize() {
        let manager = TerminalManager::new();
        let (program, args) = if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec![
                    "/d".to_string(),
                    "/s".to_string(),
                    "/c".to_string(),
                    "ping -n 10 127.0.0.1 >nul".to_string(),
                ],
            )
        } else {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "sleep 8".to_string()],
            )
        };
        let spec = CreateSpec {
            command: Some(program),
            args,
            ..CreateSpec::shell(std::env::temp_dir().to_string_lossy().into_owned(), None)
        };
        let terminal = manager.create(&spec).expect("spawn");
        terminal.resize_claim("socket-a", 30, 100);
        assert_eq!(
            terminal.size(),
            TerminalSize {
                rows: 30,
                cols: 100
            }
        );
        terminal.resize_update("socket-b", 40, 120);
        assert_eq!(
            terminal.size(),
            TerminalSize {
                rows: 30,
                cols: 100
            }
        );
        terminal.resize_update("socket-a", 40, 120);
        assert_eq!(
            terminal.size(),
            TerminalSize {
                rows: 40,
                cols: 120
            }
        );
        manager.kill(terminal.id());
    }

    #[test]
    fn a_relative_cwd_is_refused() {
        let manager = TerminalManager::new();
        let error = manager
            .create(&CreateSpec::shell("relative/path", None))
            .unwrap_err();
        assert_eq!(error.to_string(), "cwd must be absolute path");
    }

    #[test]
    fn a_listing_filters_by_directory_and_workspace() {
        let manager = TerminalManager::new();
        let root = std::env::temp_dir();
        let nested = root.join("paseo-nested");
        std::fs::create_dir_all(&nested).expect("nested");
        let parent = manager
            .create(&CreateSpec::shell(
                root.to_string_lossy(),
                Some("wks_1".into()),
            ))
            .expect("parent");
        let child = manager
            .create(&CreateSpec::shell(
                nested.to_string_lossy(),
                Some("wks_2".into()),
            ))
            .expect("child");
        assert_eq!(manager.list(Some(&root.to_string_lossy()), None).len(), 2);
        assert_eq!(manager.list(Some(&nested.to_string_lossy()), None).len(), 1);
        assert_eq!(manager.list(None, Some("wks_2")).len(), 1);
        manager.kill(parent.id());
        manager.kill(child.id());
    }
}
