//! A minimal Docker API double served over a Unix socket.
//!
//! Binary-level tests point `podbot` at this socket through `--engine-socket`.
//! The double implements only the endpoints the experimental orchestration
//! commands call and records every request so a test can assert what the
//! binary asked the engine to do.

mod http;
mod routes;
pub(crate) mod scenario;

use std::collections::HashMap;
use std::io;
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bollard::models::{ContainerInspectResponse, ContainerSummary};
use tempfile::TempDir;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

use http::{read_request, write_response};
use routes::respond;

/// Configuration for the fake engine's responses.
#[derive(Debug, Clone, Default)]
pub struct FakeEngineConfig {
    /// Summaries returned by the container list endpoint.
    pub list: Vec<ContainerSummary>,
    /// Inspection responses keyed by container identifier or name.
    pub inspections: HashMap<String, ContainerInspectResponse>,
    /// Identifier assigned to newly created containers.
    pub created_id: String,
    /// Exit code reported for attached exec sessions.
    pub agent_exit_code: i64,
    /// Bytes written to an attached exec stream before it closes.
    pub agent_output: Vec<u8>,
}

impl FakeEngineConfig {
    /// Build a configuration with non-empty default identifiers and output.
    #[must_use]
    pub fn new() -> Self {
        Self {
            list: Vec::new(),
            inspections: HashMap::new(),
            created_id: String::from("ctr-run"),
            agent_exit_code: 0,
            agent_output: Vec::from(&b"fake agent output\n"[..]),
        }
    }
}

/// One request recorded by the fake engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// HTTP method.
    pub method: String,
    /// Request target, including any query string.
    pub target: String,
}

/// Recorded state of one exec instance.
#[derive(Debug)]
struct ExecState {
    /// Whether this exec runs the agent command rather than a setup command.
    agent: bool,
}

/// State shared between the test thread and the fake engine task.
#[derive(Debug)]
struct SharedState {
    /// Configured replies and identifiers.
    config: FakeEngineConfig,
    /// Every request received so far, in arrival order.
    requests: Vec<RecordedRequest>,
    /// Exec instances created so far, keyed by identifier.
    execs: HashMap<String, ExecState>,
    /// Counter used to mint sequential exec identifiers.
    next_exec: u32,
}

/// Running fake Docker API server.
pub struct FakeEngine {
    /// Keeps the socket's temporary directory alive for the server's lifetime.
    _dir: TempDir,
    /// Path of the Unix socket the binary connects to.
    socket_path: PathBuf,
    /// Shutdown signal watched by the server task.
    shutdown: watch::Sender<bool>,
    /// Server thread handle, joined on drop.
    join: Option<JoinHandle<()>>,
    /// Recorded requests and per-exec state.
    state: Arc<Mutex<SharedState>>,
}

impl FakeEngine {
    /// Bind a fresh Unix socket and start serving requests.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the temporary directory or Unix socket cannot
    /// be created.
    pub fn start(config: FakeEngineConfig) -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let socket_path = dir.path().join("engine.sock");
        let std_listener = StdUnixListener::bind(&socket_path)?;
        std_listener.set_nonblocking(true)?;
        let state = Arc::new(Mutex::new(SharedState {
            config,
            requests: Vec::new(),
            execs: HashMap::new(),
            next_exec: 0,
        }));
        let (shutdown, receiver) = watch::channel(false);
        let shared = Arc::clone(&state);
        let join = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(run_listener(std_listener, receiver, shared));
        });
        Ok(Self {
            _dir: dir,
            socket_path,
            shutdown,
            join: Some(join),
            state,
        })
    }

    /// Return the socket URI suitable for `--engine-socket`.
    #[must_use]
    pub fn socket_uri(&self) -> String {
        format!("unix://{}", self.socket_path.display())
    }

    /// Snapshot every request recorded so far.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state
            .lock()
            .expect("fake engine state lock should not be poisoned")
            .requests
            .clone()
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        self.shutdown.send_replace(true);
        if let Some(join) = self.join.take() {
            let _join_result = join.join();
        }
    }
}

/// Register the pre-bound standard listener with Tokio and serve requests.
async fn run_listener(
    std_listener: StdUnixListener,
    receiver: watch::Receiver<bool>,
    shared: Arc<Mutex<SharedState>>,
) {
    let Ok(listener) = UnixListener::from_std(std_listener) else {
        return;
    };
    serve(listener, receiver, shared).await;
}

async fn serve(
    listener: UnixListener,
    mut shutdown: watch::Receiver<bool>,
    state: Arc<Mutex<SharedState>>,
) {
    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                let connection_state = Arc::clone(&state);
                tokio::spawn(async move {
                    let _handled = handle_connection(stream, connection_state).await;
                });
            }
        }
    }
}

async fn handle_connection(
    mut stream: UnixStream,
    state: Arc<Mutex<SharedState>>,
) -> io::Result<()> {
    let request = read_request(&mut stream).await?;
    let response = {
        let mut guard = state
            .lock()
            .expect("fake engine state lock should not be poisoned");
        respond(&mut guard, &request.method, &request.target, &request.body)
    };
    write_response(&mut stream, response).await
}
