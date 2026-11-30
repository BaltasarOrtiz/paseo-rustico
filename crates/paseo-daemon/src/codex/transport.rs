//! Newline-delimited JSON over the child's stdio.
//!
//! One JSON object per line, no `jsonrpc` member (the app-server protocol is its own dialect).
//! Outbound requests carry a numeric `id` from a counter that starts at 1; notifications carry no
//! id. Inbound lines split on LF only and lose a trailing CR. Responses to a request are matched by
//! id against the pending map, child-initiated requests are dispatched to registered handlers, and
//! everything else is a notification delivered in arrival order.
//!
//! Errors are typed: a timeout names the method, an RPC error keeps the child's message, code and
//! data, and close, exit, an oversized line and an unhandshaken request each have their own variant.
//!
//! The transport is generic over its read and write halves so the protocol is unit-testable with
//! `tokio::io::duplex`; [`spawn_app_server`] wires the same client to a real `codex app-server`
//! child and keeps the last 8 KiB of its stderr for diagnostics.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

/// The largest line the child may write, in bytes. A longer line fails the call instead of being
/// truncated: a dropped line would desynchronise a live turn.
pub const DEFAULT_LINE_LIMIT: usize = 128 * 1024 * 1024;

/// How long a request waits for its response unless the caller says otherwise. Upstream keeps a
/// long-lived server alive for up to two weeks, so a slow turn is not a failed turn.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// How long the handshake's `initialize` call waits.
pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(30);

/// How much of the child's stderr is kept for error messages.
pub const STDERR_TAIL_LIMIT: usize = 8 * 1024;

/// How long the child gets to exit on its own once its stdin is closed.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// The exact message every request rejected by a close carries.
pub const CLOSED_MESSAGE: &str = "Codex app-server client is closed";

/// The client name the daemon announces in `initialize`.
pub const CLIENT_NAME: &str = "codex_app_server_daemon";

/// The client title the daemon announces in `initialize`.
pub const CLIENT_TITLE: &str = "Codex App Server Daemon";

/// The client version the daemon announces in `initialize`.
pub const CLIENT_VERSION: &str = "0.0.0";

/// The one method allowed before the handshake completes.
pub const INITIALIZE_METHOD: &str = "initialize";

/// One notification from the child, in arrival order.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexNotification {
    /// The protocol method, for example `turn/completed`.
    pub method: String,
    /// The notification's params, or `null` when it carried none.
    pub params: Value,
}

/// The future a child-request handler returns.
pub type HandlerFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send + 'static>>;

/// Answers a request the child sends, for example a permission question.
///
/// The handler receives the child's numeric request id next to the params: that id is the only way
/// to answer the exact request later, for instance when the child resolves an elicitation itself.
/// A line without a numeric id is not a request this client answers, so it stays a notification
/// and a handler always sees the id it must echo.
pub type RequestHandler = Arc<dyn Fn(u64, Value) -> HandlerFuture + Send + Sync + 'static>;

/// Wraps an async closure as a [`RequestHandler`].
pub fn request_handler<F, Fut>(handle: F) -> RequestHandler
where
    F: Fn(u64, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, String>> + Send + 'static,
{
    Arc::new(move |id, params| Box::pin(handle(id, params)))
}

/// How a client instance behaves: line cap, default timeout, and whether the handshake is required
/// before any other traffic.
#[derive(Debug, Clone)]
pub struct TransportConfig {
    /// The largest inbound line, in bytes.
    pub line_limit: usize,
    /// How long a request waits for its response when the caller passes no timeout.
    pub default_timeout: Duration,
    /// Whether every request but `initialize` is refused until [`CodexTransport::handshake`].
    pub require_handshake: bool,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            line_limit: DEFAULT_LINE_LIMIT,
            default_timeout: DEFAULT_REQUEST_TIMEOUT,
            require_handshake: true,
        }
    }
}

/// Why a call to the app-server failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TransportError {
    /// The client was closed, so the request was rejected.
    #[error("Codex app-server client is closed")]
    Closed,
    /// No response arrived in time.
    #[error("Codex app-server request timed out for {method}")]
    Timeout {
        /// The method whose call timed out.
        method: String,
    },
    /// The child answered with a JSON-RPC error object.
    #[error("{message}")]
    Rpc {
        /// The child's message, shown to the user.
        message: String,
        /// The child's error code, when it sent one.
        code: Option<Value>,
        /// The child's error payload, when it sent one.
        data: Option<Value>,
    },
    /// An inbound line was larger than the configured cap.
    #[error("Codex app-server line exceeds {limit} bytes")]
    LineTooLarge {
        /// The configured cap, in bytes.
        limit: usize,
    },
    /// Another request was attempted before the handshake completed.
    #[error("Codex app-server transport has not completed its handshake")]
    NotInitialized,
    /// The child process ended.
    #[error("Codex app-server exited with code {code:?}; stderr: {stderr}")]
    Exited {
        /// The exit code, when the child was reaped and reported one.
        code: Option<i32>,
        /// The tail of the child's stderr.
        stderr: String,
    },
    /// Reading from or writing to a stdio pipe failed.
    #[error("Codex app-server io error: {message}")]
    Io {
        /// The operating system's message.
        message: String,
    },
}

impl From<io::Error> for TransportError {
    fn from(error: io::Error) -> Self {
        Self::Io {
            message: error.to_string(),
        }
    }
}

/// The params of the handshake's `initialize` request.
#[must_use]
pub fn initialize_params() -> Value {
    json!({
        "clientInfo": {
            "name": CLIENT_NAME,
            "title": CLIENT_TITLE,
            "version": CLIENT_VERSION,
        },
        "capabilities": {
            "experimentalApi": true,
            "mcpServerOpenaiFormElicitation": true,
        },
    })
}

#[derive(Default)]
struct State {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    initialized: bool,
    closed: Option<TransportError>,
}

struct Pending {
    method: String,
    result: oneshot::Sender<Result<Value, TransportError>>,
}

enum Outbound {
    Line(String),
    Close,
}

struct Inner {
    config: TransportConfig,
    state: Mutex<State>,
    handlers: Mutex<HashMap<String, RequestHandler>>,
    outbound: UnboundedSender<Outbound>,
    events: UnboundedSender<CodexNotification>,
    closed: watch::Sender<Option<TransportError>>,
    stderr: Arc<Mutex<String>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Ok(mut tasks) = self.tasks.lock() {
            for task in tasks.drain(..) {
                task.abort();
            }
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn handlers(&self) -> MutexGuard<'_, HashMap<String, RequestHandler>> {
        self.handlers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn close_reason(&self) -> Option<TransportError> {
        self.state().closed.clone()
    }

    fn ensure_open(&self) -> Result<(), TransportError> {
        match self.close_reason() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn ensure_initialized(&self) -> Result<(), TransportError> {
        if self.config.require_handshake && !self.state().initialized {
            return Err(TransportError::NotInitialized);
        }
        Ok(())
    }

    fn queue(&self, message: Outbound) -> Result<(), TransportError> {
        self.outbound
            .send(message)
            .map_err(|_| TransportError::Closed)
    }

    fn send_line(&self, value: &Value) -> Result<(), TransportError> {
        self.queue(Outbound::Line(line_of(value)))
    }

    fn send_notification(&self, method: &str, params: Value) -> Result<(), TransportError> {
        self.send_line(&notification_payload(method, params))
    }

    fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn exited(&self, code: Option<i32>) -> TransportError {
        TransportError::Exited {
            code,
            stderr: self.stderr_tail(),
        }
    }

    /// Marks the client closed once and rejects every pending request with the same error.
    fn terminate(&self, error: TransportError) {
        let pending = {
            let mut state = self.state();
            if state.closed.is_some() {
                return;
            }
            state.closed = Some(error.clone());
            std::mem::take(&mut state.pending)
        };
        for (_, request) in pending {
            let _ = request.result.send(Err(error.clone()));
        }
        let _ = self.closed.send_replace(Some(error));
    }

    fn handle_line(self: &Arc<Self>, line: &str) {
        let Ok(object) = serde_json::from_str::<Value>(line) else {
            tracing::warn!("codex app-server wrote a line that is not JSON");
            return;
        };
        let Value::Object(object) = object else {
            tracing::warn!("codex app-server wrote a line that is not a JSON object");
            return;
        };
        let id = object.get("id").and_then(Value::as_u64);
        let method = object.get("method").and_then(Value::as_str);
        match (id, method) {
            (Some(id), Some(_method))
                if object.contains_key("result") || object.contains_key("error") =>
            {
                self.settle(id, &object);
            }
            (Some(id), Some(method)) => {
                let params = object.get("params").cloned().unwrap_or(Value::Null);
                self.dispatch(id, method, params);
            }
            (Some(id), None) => self.settle(id, &object),
            (None, Some(method)) => {
                let params = object.get("params").cloned().unwrap_or(Value::Null);
                let notification = CodexNotification {
                    method: method.to_string(),
                    params,
                };
                let _ = self.events.send(notification);
            }
            (None, None) => {
                tracing::warn!("codex app-server wrote a line with no id and no method");
            }
        }
    }

    fn settle(&self, id: u64, object: &Map<String, Value>) {
        let request = self.state().pending.remove(&id);
        let Some(request) = request else {
            return;
        };
        let outcome = match object.get("error") {
            Some(error) => Err(rpc_error(error)),
            None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = request.result.send(outcome);
    }

    fn dispatch(self: &Arc<Self>, id: u64, method: &str, params: Value) {
        let handler = self.handlers().get(method).cloned();
        let inner = Arc::clone(self);
        tokio::spawn(async move {
            let response = match handler {
                Some(handle) => match handle(id, params).await {
                    Ok(result) => json!({ "id": id, "result": result }),
                    Err(message) => json!({ "id": id, "error": { "message": message } }),
                },
                None => json!({ "id": id, "result": {} }),
            };
            let _ = inner.respond(&response);
        });
    }

    fn respond(&self, response: &Value) -> Result<(), TransportError> {
        self.ensure_open()?;
        self.send_line(response)
    }
}

/// A client for one `codex app-server` child, generic over its stdio halves.
#[derive(Clone)]
pub struct CodexTransport {
    inner: Arc<Inner>,
}

impl CodexTransport {
    /// Wires a client to a read half and a write half and starts the reader and writer tasks.
    ///
    /// Notifications are returned as a receiver: they are delivered in arrival order, and dropping
    /// the receiver simply stops queueing them.
    pub fn start<R, W>(
        reader: R,
        writer: W,
        config: TransportConfig,
    ) -> (Self, UnboundedReceiver<CodexNotification>)
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let line_limit = config.line_limit;
        let (outbound, outbound_rx) = mpsc::unbounded_channel();
        let (events, events_rx) = mpsc::unbounded_channel();
        let (closed, _closed_rx) = watch::channel::<Option<TransportError>>(None);
        let inner = Arc::new(Inner {
            config,
            state: Mutex::new(State::default()),
            handlers: Mutex::new(HashMap::new()),
            outbound,
            events,
            closed,
            stderr: Arc::new(Mutex::new(String::new())),
            tasks: Mutex::new(Vec::new()),
        });

        let reader_task = tokio::spawn(read_loop(
            Arc::downgrade(&inner),
            LineReader::new(reader, line_limit),
        ));
        let writer_task = tokio::spawn(write_loop(Arc::downgrade(&inner), writer, outbound_rx));
        if let Ok(mut tasks) = inner.tasks.lock() {
            tasks.push(reader_task);
            tasks.push(writer_task);
        }
        (Self { inner }, events_rx)
    }

    /// Runs the handshake: `initialize` at its 30 s timeout, then the `initialized` notification.
    ///
    /// Nothing else is allowed to be sent before this resolves when
    /// [`TransportConfig::require_handshake`] is set.
    pub async fn handshake(&self) -> Result<Value, TransportError> {
        let initialized = self
            .request_with_timeout(INITIALIZE_METHOD, initialize_params(), INITIALIZE_TIMEOUT)
            .await?;
        self.inner.ensure_open()?;
        self.inner.send_notification("initialized", json!({}))?;
        self.inner.state().initialized = true;
        Ok(initialized)
    }

    /// Sends a request and waits for its response at the configured default timeout.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, TransportError> {
        self.request_with_timeout(method, params, self.inner.config.default_timeout)
            .await
    }

    /// Sends a request and waits for its response at `timeout`.
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, TransportError> {
        let (sender, receiver) = oneshot::channel();
        let id = self.submit(method, params, sender)?;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(TransportError::Closed),
            Err(_) => {
                let mut state = self.inner.state();
                let name = state
                    .pending
                    .remove(&id)
                    .map_or_else(|| method.to_string(), |pending| pending.method);
                Err(TransportError::Timeout { method: name })
            }
        }
    }

    /// Sends a notification. Nothing answers it, so failures are only transport failures.
    pub fn notify(&self, method: &str, params: Value) -> Result<(), TransportError> {
        self.inner.ensure_open()?;
        self.inner.ensure_initialized()?;
        self.inner.send_notification(method, params)
    }

    /// Answers requests the child sends for `method`. Without a handler they get `{}`.
    pub fn set_request_handler(&self, method: &str, handler: RequestHandler) {
        self.inner.handlers().insert(method.to_string(), handler);
    }

    /// Rejects every pending request, then asks the writer to close the write half.
    pub fn close(&self) {
        self.inner.terminate(TransportError::Closed);
        let _ = self.inner.outbound.send(Outbound::Close);
    }

    /// Whether the client is closed, either by [`Self::close`] or by the child going away.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.inner.close_reason().is_some()
    }

    /// Why the client is closed, if it is.
    #[must_use]
    pub fn close_reason(&self) -> Option<TransportError> {
        self.inner.close_reason()
    }

    /// Resolves with the reason the client closed, waiting if it is still open.
    pub async fn closed(&self) -> TransportError {
        let mut changes = self.inner.closed.subscribe();
        loop {
            if let Some(error) = self.inner.close_reason() {
                return error;
            }
            if changes.changed().await.is_err() {
                return TransportError::Closed;
            }
        }
    }

    /// The tail of the child's stderr, for diagnostics.
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        self.inner.stderr_tail()
    }

    fn submit(
        &self,
        method: &str,
        params: Value,
        sender: oneshot::Sender<Result<Value, TransportError>>,
    ) -> Result<u64, TransportError> {
        let mut state = self.inner.state();
        if let Some(error) = state.closed.clone() {
            return Err(error);
        }
        if self.inner.config.require_handshake && !state.initialized && method != INITIALIZE_METHOD
        {
            return Err(TransportError::NotInitialized);
        }
        let id = state.next_id + 1;
        state.next_id = id;
        state.pending.insert(
            id,
            Pending {
                method: method.to_string(),
                result: sender,
            },
        );
        let payload = request_payload(id, method, params);
        if self.inner.queue(Outbound::Line(line_of(&payload))).is_err() {
            state.pending.remove(&id);
            return Err(TransportError::Closed);
        }
        Ok(id)
    }
}

/// A live `codex app-server` child together with its client.
pub struct CodexConnection {
    transport: CodexTransport,
    stop: UnboundedSender<()>,
    exit: Mutex<Option<oneshot::Receiver<()>>>,
}

impl CodexConnection {
    /// The client for this child.
    #[must_use]
    pub fn transport(&self) -> CodexTransport {
        self.transport.clone()
    }

    /// Closes the client, closes the child's stdin, then waits for it and kills it after the grace.
    pub async fn close(&self) {
        self.transport.close();
        let _ = self.stop.send(());
        let receiver = self
            .exit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(receiver) = receiver {
            let _ = receiver.await;
        }
    }
}

impl Drop for CodexConnection {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

/// Starts `<binary> app-server <extra_args>` with its stdio piped.
///
/// The child is killed when the connection is dropped or closed, its stderr tail is kept for error
/// messages, and an unexpected exit rejects every pending request.
pub fn spawn_app_server(
    binary: &Path,
    extra_args: &[String],
    cwd: Option<&Path>,
    config: TransportConfig,
) -> io::Result<(CodexConnection, UnboundedReceiver<CodexNotification>)> {
    let mut command = Command::new(binary);
    command
        .arg("app-server")
        .args(extra_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW, as the Claude turn does.
    let mut child = command.spawn()?;

    let streams = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(stdin), Some(stdout), Some(stderr)) = streams else {
        let _ = child.start_kill();
        return Err(io::Error::other(
            "codex app-server did not expose its stdio pipes",
        ));
    };

    let (transport, events) = CodexTransport::start(stdout, stdin, config);
    let stderr_task = tokio::spawn(stderr_loop(Arc::clone(&transport.inner.stderr), stderr));

    let (stop, stop_rx) = mpsc::unbounded_channel();
    let (exit_tx, exit_rx) = oneshot::channel();
    let monitor = tokio::spawn(supervise(
        child,
        stop_rx,
        exit_tx,
        Arc::downgrade(&transport.inner),
    ));

    if let Ok(mut tasks) = transport.inner.tasks.lock() {
        tasks.push(stderr_task);
        tasks.push(monitor);
    }

    let connection = CodexConnection {
        transport,
        stop,
        exit: Mutex::new(Some(exit_rx)),
    };
    Ok((connection, events))
}

async fn read_loop<R>(inner: Weak<Inner>, mut lines: LineReader<R>)
where
    R: AsyncRead + Send + Unpin,
{
    loop {
        let Some(inner) = inner.upgrade() else {
            return;
        };
        match lines.next_line().await {
            Ok(Some(line)) => {
                if let Ok(text) = std::str::from_utf8(&line) {
                    inner.handle_line(text);
                } else {
                    tracing::warn!("codex app-server wrote a line that is not UTF-8");
                }
            }
            Ok(None) => {
                let error = inner.exited(None);
                inner.terminate(error);
                return;
            }
            Err(error) => {
                inner.terminate(error);
                return;
            }
        }
    }
}

async fn write_loop<W>(inner: Weak<Inner>, mut writer: W, mut outbound: UnboundedReceiver<Outbound>)
where
    W: AsyncWrite + Send + Unpin,
{
    while let Some(message) = outbound.recv().await {
        let Outbound::Line(line) = message else {
            break;
        };
        if writer.write_all(line.as_bytes()).await.is_err() {
            break;
        }
        if writer.flush().await.is_err() {
            break;
        }
    }
    let _ = writer.shutdown().await;
    if let Some(inner) = inner.upgrade() {
        // A write that could not reach the child is the child going away, not the daemon's own
        // close: only `CodexTransport::close` reports `Closed`, which the turn loop reads as a
        // cancel. `terminate` is first-wins, so a deliberate close keeps its own reason.
        inner.terminate(TransportError::Exited {
            code: None,
            stderr: String::new(),
        });
    }
}

async fn stderr_loop(store: Arc<Mutex<String>>, mut stream: impl AsyncRead + Unpin) {
    let mut chunk = [0_u8; 1024];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                let text = String::from_utf8_lossy(&chunk[..read]);
                let mut tail = store.lock().unwrap_or_else(PoisonError::into_inner);
                tail.push_str(&text);
                trim_stderr_tail(&mut tail);
            }
        }
    }
}

fn trim_stderr_tail(tail: &mut String) {
    if tail.len() <= STDERR_TAIL_LIMIT {
        return;
    }
    let mut cut = tail.len() - STDERR_TAIL_LIMIT;
    while !tail.is_char_boundary(cut) {
        cut += 1;
    }
    tail.drain(..cut);
}

enum Ended {
    Exited(Option<ExitStatus>),
    Stop,
}

async fn supervise(
    mut child: Child,
    mut stop: UnboundedReceiver<()>,
    exit: oneshot::Sender<()>,
    inner: Weak<Inner>,
) {
    let ended = tokio::select! {
        status = child.wait() => Ended::Exited(status.ok()),
        _ = stop.recv() => Ended::Stop,
    };
    let status = match ended {
        Ended::Exited(status) => status,
        Ended::Stop => shut_down(&mut child).await,
    };
    let _ = exit.send(());
    if let Some(inner) = inner.upgrade() {
        let code = status.and_then(|status| status.code());
        inner.terminate(inner.exited(code));
    }
}

async fn shut_down(child: &mut Child) -> Option<ExitStatus> {
    if let Ok(status) = tokio::time::timeout(SHUTDOWN_GRACE, child.wait()).await {
        status.ok()
    } else {
        let _ = child.kill().await;
        child.wait().await.ok()
    }
}

fn line_of(value: &Value) -> String {
    let mut line = serde_json::to_string(value).expect("a JSON value always serializes");
    line.push('\n');
    line
}

fn request_payload(id: u64, method: &str, params: Value) -> Value {
    let mut payload = Map::new();
    payload.insert("id".to_string(), json!(id));
    payload.insert("method".to_string(), json!(method));
    if !params.is_null() {
        payload.insert("params".to_string(), params);
    }
    Value::Object(payload)
}

fn notification_payload(method: &str, params: Value) -> Value {
    let mut payload = Map::new();
    payload.insert("method".to_string(), json!(method));
    if !params.is_null() {
        payload.insert("params".to_string(), params);
    }
    Value::Object(payload)
}

fn rpc_error(error: &Value) -> TransportError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Unknown error")
        .to_string();
    let code = error.get("code").filter(|value| !value.is_null()).cloned();
    let data = error.get("data").filter(|value| !value.is_null()).cloned();
    TransportError::Rpc {
        message,
        code,
        data,
    }
}

/// Splits an inbound byte stream into lines: LF only, a trailing CR removed, and a byte cap.
struct LineReader<R> {
    reader: BufReader<R>,
    limit: usize,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    fn new(reader: R, limit: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            limit,
        }
    }

    /// The next complete line, or `None` at end of stream. A partial trailing line is dropped.
    async fn next_line(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let mut line: Vec<u8> = Vec::new();
        loop {
            let (consumed, complete) = {
                let chunk = self.reader.fill_buf().await?;
                if chunk.is_empty() {
                    return Ok(None);
                }
                let (end, found) = match chunk.iter().position(|byte| *byte == b'\n') {
                    Some(index) => (index, true),
                    None => (chunk.len(), false),
                };
                if line.len() + end > self.limit {
                    return Err(TransportError::LineTooLarge { limit: self.limit });
                }
                line.extend_from_slice(&chunk[..end]);
                (if found { end + 1 } else { end }, found)
            };
            self.reader.consume(consumed);
            if complete {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{json, Value};
    use tokio::io::{duplex, AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::{
        initialize_params, request_handler, CodexNotification, CodexTransport, LineReader,
        TransportConfig, TransportError, CLOSED_MESSAGE, DEFAULT_LINE_LIMIT,
    };

    const BUFFER: usize = 64 * 1024;

    /// The far side of the transport: what the child would write, and what the child would read.
    struct Peer {
        from_transport: BufReader<DuplexStream>,
        to_transport: DuplexStream,
    }

    impl Peer {
        async fn send(&mut self, text: &str) {
            self.to_transport
                .write_all(text.as_bytes())
                .await
                .expect("the peer writes");
            self.to_transport.flush().await.expect("the peer flushes");
        }

        async fn send_json(&mut self, value: &Value) {
            self.send(&format!("{value}\n")).await;
        }

        async fn next_line(&mut self) -> String {
            let mut bytes = Vec::new();
            let read = self
                .from_transport
                .read_until(b'\n', &mut bytes)
                .await
                .expect("the peer reads a line");
            assert!(read > 0, "the transport closed its write half too early");
            assert_eq!(
                bytes.last(),
                Some(&b'\n'),
                "every outbound line ends with a single LF: {bytes:?}"
            );
            bytes.pop();
            String::from_utf8(bytes).expect("outbound lines are UTF-8")
        }

        async fn next_json(&mut self) -> Value {
            serde_json::from_str(&self.next_line().await).expect("outbound lines are JSON")
        }

        async fn expect_eof(&mut self) {
            let mut bytes = Vec::new();
            let read = self
                .from_transport
                .read_until(b'\n', &mut bytes)
                .await
                .expect("the peer reads");
            assert_eq!(read, 0, "close must shut the transport's write half down");
        }
    }

    fn harness(
        config: TransportConfig,
    ) -> (CodexTransport, UnboundedReceiver<CodexNotification>, Peer) {
        let (transport_read, peer_write) = duplex(BUFFER);
        let (peer_read, transport_write) = duplex(BUFFER);
        let (transport, events) = CodexTransport::start(transport_read, transport_write, config);
        (
            transport,
            events,
            Peer {
                from_transport: BufReader::new(peer_read),
                to_transport: peer_write,
            },
        )
    }

    /// A transport that does not wait for the handshake: these tests exercise the protocol only.
    fn loose() -> TransportConfig {
        TransportConfig {
            require_handshake: false,
            ..TransportConfig::default()
        }
    }

    fn spawn_request(
        transport: &CodexTransport,
        method: &'static str,
    ) -> tokio::task::JoinHandle<Result<Value, TransportError>> {
        let transport = transport.clone();
        tokio::spawn(async move { transport.request(method, json!({})).await })
    }

    #[tokio::test]
    async fn one_write_with_two_objects_yields_two_notifications() {
        let (_transport, mut events, mut peer) = harness(loose());
        peer.send("{\"method\":\"one\"}\n{\"method\":\"two\"}\n")
            .await;

        let first = events.recv().await.expect("first notification");
        let second = events.recv().await.expect("second notification");
        assert_eq!(first.method, "one");
        assert_eq!(second.method, "two");
    }

    #[tokio::test]
    async fn line_reader_strips_a_trailing_cr_and_splits_only_on_lf() {
        let (mut writer, reader) = duplex(BUFFER);
        writer
            .write_all("{\"a\":1}\r\n{\"b\":\"c\u{2028}d\"}\n".as_bytes())
            .await
            .expect("write");
        writer.flush().await.expect("flush");

        let mut lines = LineReader::new(reader, DEFAULT_LINE_LIMIT);
        assert_eq!(
            lines.next_line().await.expect("line").expect("line"),
            b"{\"a\":1}"
        );
        assert_eq!(
            lines.next_line().await.expect("line").expect("line"),
            "{\"b\":\"c\u{2028}d\"}".as_bytes()
        );
    }

    #[tokio::test]
    async fn a_partial_line_is_buffered_across_reads() {
        let (_transport, mut events, mut peer) = harness(loose());
        peer.send("{\"method\":\"par").await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        peer.send("tial\"}\n").await;

        let notification = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .expect("a complete line arrives")
            .expect("notification");
        assert_eq!(notification.method, "partial");
        assert!(
            events.try_recv().is_err(),
            "half a line must never be parsed on its own"
        );
    }

    #[tokio::test]
    async fn an_oversized_line_fails_the_transport() {
        let config = TransportConfig {
            require_handshake: false,
            line_limit: 32,
            ..TransportConfig::default()
        };
        let (transport, _events, mut peer) = harness(config);
        let pending = spawn_request(&transport, "thread/start");
        let _request = peer.next_json().await;

        peer.send(&"x".repeat(100)).await;

        let error = pending
            .await
            .expect("the task runs")
            .expect_err("the line cap must fail the call");
        assert_eq!(error, TransportError::LineTooLarge { limit: 32 });
        assert!(
            transport.is_closed(),
            "a broken stream closes the transport"
        );
    }

    #[tokio::test]
    async fn ids_are_monotonic_from_one() {
        let (transport, _events, mut peer) = harness(loose());
        let tasks = [
            spawn_request(&transport, "one"),
            spawn_request(&transport, "two"),
            spawn_request(&transport, "three"),
        ];

        let mut ids = Vec::new();
        let mut methods = Vec::new();
        for _ in 0..3 {
            let request = peer.next_json().await;
            ids.push(request["id"].as_u64().expect("a numeric id"));
            methods.push(
                request["method"]
                    .as_str()
                    .expect("a method name")
                    .to_string(),
            );
            peer.send_json(&json!({ "id": request["id"].clone(), "result": { "ok": true } }))
                .await;
        }

        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(methods, ["one", "two", "three"]);
        for task in tasks {
            task.await.expect("the task runs").expect("answered");
        }
    }

    #[tokio::test]
    async fn responses_correlate_by_id_when_they_arrive_out_of_order() {
        let (transport, _events, mut peer) = harness(loose());
        let first = spawn_request(&transport, "first");
        let second = spawn_request(&transport, "second");

        let request_one = peer.next_json().await;
        let request_two = peer.next_json().await;
        let id_one = request_one["id"].as_u64().expect("a numeric id");
        let id_two = request_two["id"].as_u64().expect("a numeric id");
        assert_eq!(request_one["method"], json!("first"));
        assert_eq!(request_two["method"], json!("second"));

        peer.send_json(&json!({ "id": id_two, "result": { "which": "second" } }))
            .await;
        peer.send_json(&json!({ "id": id_one, "result": { "which": "first" } }))
            .await;

        assert_eq!(
            first.await.expect("the task runs").expect("answered")["which"],
            json!("first")
        );
        assert_eq!(
            second.await.expect("the task runs").expect("answered")["which"],
            json!("second")
        );
    }

    #[tokio::test]
    async fn a_pending_request_times_out_with_the_method_name() {
        let (transport, _events, _peer) = harness(loose());
        let error = transport
            .request_with_timeout("turn/slow", json!({}), Duration::from_millis(25))
            .await
            .expect_err("the call times out");
        assert_eq!(
            error,
            TransportError::Timeout {
                method: "turn/slow".to_string()
            }
        );
        assert_eq!(
            error.to_string(),
            "Codex app-server request timed out for turn/slow"
        );
    }

    #[tokio::test]
    async fn rpc_errors_carry_message_code_and_data() {
        let (transport, _events, mut peer) = harness(loose());
        let pending = spawn_request(&transport, "thread/start");
        let request = peer.next_json().await;

        peer.send_json(&json!({
            "id": request["id"].clone(),
            "error": { "message": "no such thread", "code": -32602, "data": { "field": "thread" } }
        }))
        .await;

        let error = pending
            .await
            .expect("the task runs")
            .expect_err("an RPC error is an error");
        assert_eq!(
            error,
            TransportError::Rpc {
                message: "no such thread".to_string(),
                code: Some(json!(-32602)),
                data: Some(json!({ "field": "thread" })),
            }
        );
        assert_eq!(error.to_string(), "no such thread");
    }

    #[tokio::test]
    async fn unknown_child_request_is_answered_with_an_empty_result() {
        let (_transport, _events, mut peer) = harness(loose());
        peer.send("{\"id\":7,\"method\":\"unknown/thing\",\"params\":{}}\n")
            .await;

        assert_eq!(peer.next_json().await, json!({ "id": 7, "result": {} }));
    }

    #[tokio::test]
    async fn a_registered_handler_answers_a_child_request() {
        let (transport, _events, mut peer) = harness(loose());
        transport.set_request_handler(
            "item/ask",
            request_handler(|id, params| async move { Ok(json!({ "id": id, "echo": params })) }),
        );
        peer.send("{\"id\":3,\"method\":\"item/ask\",\"params\":{\"x\":1}}\n")
            .await;

        assert_eq!(
            peer.next_json().await,
            json!({ "id": 3, "result": { "id": 3, "echo": { "x": 1 } } })
        );
    }

    #[tokio::test]
    async fn a_failing_child_request_handler_is_answered_with_an_error_object() {
        let (transport, _events, mut peer) = harness(loose());
        transport.set_request_handler(
            "item/ask",
            request_handler(|_id, _params| async move { Err("the user said no".to_string()) }),
        );
        peer.send("{\"id\":4,\"method\":\"item/ask\"}\n").await;

        assert_eq!(
            peer.next_json().await,
            json!({ "id": 4, "error": { "message": "the user said no" } })
        );
    }

    #[tokio::test]
    async fn notifications_keep_arrival_order() {
        let (_transport, mut events, mut peer) = harness(loose());
        peer.send("{\"method\":\"a\"}\n{\"method\":\"b\"}\n{\"method\":\"c\"}\n")
            .await;

        let mut methods = Vec::new();
        for _ in 0..3 {
            methods.push(events.recv().await.expect("notification").method);
        }
        assert_eq!(methods, ["a", "b", "c"]);
    }

    #[tokio::test]
    async fn close_rejects_pending_requests_with_the_closed_message() {
        let (transport, _events, mut peer) = harness(loose());
        let pending = spawn_request(&transport, "thread/start");
        let _request = peer.next_json().await;

        transport.close();

        let error = pending
            .await
            .expect("the task runs")
            .expect_err("a pending request cannot survive close");
        assert_eq!(error, TransportError::Closed);
        assert_eq!(error.to_string(), CLOSED_MESSAGE);
        peer.expect_eof().await;
    }

    #[tokio::test]
    async fn initialize_params_name_the_daemon_and_its_capabilities() {
        let params = initialize_params();
        assert_eq!(
            params["clientInfo"]["name"],
            json!("codex_app_server_daemon")
        );
        assert_eq!(
            params["clientInfo"]["title"],
            json!("Codex App Server Daemon")
        );
        assert_eq!(params["clientInfo"]["version"], json!("0.0.0"));
        assert_eq!(params["capabilities"]["experimentalApi"], json!(true));
        assert_eq!(
            params["capabilities"]["mcpServerOpenaiFormElicitation"],
            json!(true)
        );
    }

    #[tokio::test]
    async fn handshake_sends_initialize_then_initialized() {
        let (transport, _events, mut peer) = harness(TransportConfig::default());
        let handshake = {
            let transport = transport.clone();
            tokio::spawn(async move { transport.handshake().await })
        };

        let initialize = peer.next_json().await;
        assert_eq!(initialize["id"], json!(1));
        assert_eq!(initialize["method"], json!("initialize"));
        assert_eq!(initialize["params"], initialize_params());
        assert!(
            initialize.get("jsonrpc").is_none(),
            "no JSON-RPC version member is ever sent: {initialize}"
        );

        peer.send_json(&json!({ "id": 1, "result": {} })).await;

        assert_eq!(
            peer.next_json().await,
            json!({ "method": "initialized", "params": {} })
        );
        handshake.await.expect("the task runs").expect("handshake");
    }

    #[tokio::test]
    async fn requests_before_the_handshake_are_refused() {
        let (transport, _events, _peer) = harness(TransportConfig::default());
        let error = transport
            .request("thread/start", json!({}))
            .await
            .expect_err("nothing but initialize may go before the handshake");
        assert_eq!(error, TransportError::NotInitialized);
    }
}
