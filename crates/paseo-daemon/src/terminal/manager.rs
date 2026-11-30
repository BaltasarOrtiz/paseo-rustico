//! The PTYs this daemon owns, and the events their changes produce.

use std::collections::HashMap;
use std::path::Path;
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
        }
    }
}

/// The registry of running terminals.
pub struct TerminalManager {
    registry: Arc<Registry>,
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
    /// Builds an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self {
            registry: Arc::new(Registry {
                terminals: Mutex::new(HashMap::new()),
                events: broadcast::channel(EVENT_BACKLOG).0,
            }),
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
        let pty = native_pty_system();
        let pair = pty
            .openpty(pty_size(spec.size))
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        let (program, args) = program_and_args(spec);
        let mut command = portable_pty::CommandBuilder::new(program);
        command.args(args);
        command.cwd(&spec.cwd);
        command.env("TERM", "xterm-256color");
        command.env("TERM_PROGRAM", "kitty");
        let child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| TerminalError::Spawn(error.to_string()))?;
        let child = Arc::new(Mutex::new(child));
        let terminal = Arc::new(Terminal::new(
            format!("term_{}", uuid::Uuid::new_v4().simple()),
            name,
            spec.cwd.clone(),
            spec.workspace_id.clone(),
            crate::state::now_rfc3339(),
            spec.size,
            writer,
            pair.master,
            Arc::clone(&child),
        ));
        let id = terminal.id().to_string();
        self.registry
            .terminals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), Arc::clone(&terminal));
        let output_registry = Arc::clone(&self.registry);
        let output_id = id.clone();
        let exit_registry = Arc::clone(&self.registry);
        let exit_id = id.clone();
        let _reader = read_loop(reader, Arc::clone(&terminal), move |bytes| {
            let _ = output_registry.events.send(TerminalEvent::Output {
                terminal_id: output_id.clone(),
                data: Arc::from(bytes),
            });
        });
        let _waiter = wait_loop(child, Arc::clone(&terminal), move || {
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

/// Whether the candidate path is the root or lives under it, by path components.
#[must_use]
pub fn is_within(root: &str, candidate: &str) -> bool {
    Path::new(candidate).starts_with(Path::new(root))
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
