# Sandboxed agent runner design

This document describes a sandboxed execution environment for running AI coding
agents and app servers (Claude Code, Codex, Codex App Server, Agent Client
Protocol (ACP) agents) with repository access. The design prioritizes security
by treating the host container engine as high-trust infrastructure, while the
agent container operates in a low-trust playpen with no access to the host
socket. Podbot must be usable both as a Command-Line Interface (CLI) tool and
as an embeddable Rust library for larger agent-hosting systems.

## Overview

The core principle is straightforward: Podbot core logic is the sole holder of
the host Podman or Docker socket. Whether called by the Podbot CLI or by a host
application embedding the library, the agent container never receives access to
this socket. Instead, the agent runs an inner Podman service for any nested
container operations (such as `act` for GitHub Actions or `cross` for
cross-compilation), ensuring that mount paths resolve within the sandbox
filesystem rather than the host.

For screen readers: The following diagram illustrates the trust boundary
between the host control process (CLI or embedding host application) and the
sandboxed agent container.

```mermaid
flowchart TB
    subgraph Host["Host system (high trust)"]
        CLI["Podbot host process<br/>(CLI or embedding host app)"]
        Socket["Podman/Docker socket"]
        TokenFile["Token file<br/>(XDG_RUNTIME_DIR)"]
        CLI --> Socket
        CLI --> TokenFile
    end

    subgraph Sandbox["Agent container (low trust)"]
        Agent["Interactive agent or app server"]
        InnerPodman["Inner Podman service"]
        Repo["Workspace<br/>(cloned or host-mounted)"]
        Agent --> InnerPodman
        Agent --> Repo
    end

    CLI -->|"Creates and manages"| Sandbox
    TokenFile -.->|"Read-only bind mount"| Agent
```

_Figure 1: Trust boundaries between host control process and sandboxed agent._

## Dual delivery model

Podbot has two first-class delivery surfaces:

- A Podbot binary for terminal operators.
- A Podbot library API for embedding within larger agent-hosting tools.

The library owns orchestration primitives, default workflow implementations,
and semantic error handling. The host process (CLI or embedding application)
controls lifecycle by deciding when and how to call those library APIs. The CLI
is an adapter layer that handles:

- Argument parsing via Clap.
- Operator-facing output formatting.
- Process exit code conversion and `std::process::exit` invocation.

Library APIs must not depend on CLI-only types and must not perform direct
process termination. Library functions return typed request and response values
plus semantic errors (`PodbotError`) so host applications can integrate their
own logging, retries, scheduling, and policy controls.

`podbot run` is a CLI adapter over the library-owned `podbot::api::RunRequest`
type. The CLI parses `--repo` and `--branch`, turns them into `RunRequest`, and
then calls the experimental `run_agent(config, request)` orchestration entry
point. Rust embedders can construct the same request without importing
`podbot::cli` or any Clap types.

Within the Podbot binary, execution is intentionally split into two operating
paths:

- `podbot run`: interactive human-operated sessions.
- `podbot host`: protocol-only app server hosting with strict stdout purity.

## Execution flow

The host process (CLI or embedding application) initiates orchestration by
calling the Podbot library. The library then performs container creation,
workspace preparation, and agent execution through seven steps.

<!-- markdownlint-disable MD029 -->

1. **Create outer container** from a pre-configured image containing:

   - `podman`, `fuse-overlayfs`, and `slirp4netns` for the inner engine
   - `git`
   - `claude` and `codex` binaries
   - Node.js runtime for JavaScript-based ACP agents
   - Python 3.10+ for Claude Agent SDK wrappers
   - A helper script for Git authentication via token file

2. **Inject agent credentials and selected environment secrets** into the
   container. Credential families such as `~/.claude` and `~/.codex` are copied
   via Bollard's `upload_to_container` method,[^1] while host environment
   values are passed through an explicit allowlist (`agent.env_allowlist`).
   Bind mounts of home directories are avoided to prevent exposing unrelated
   host state.

3. **Configure Git identity** by reading `user.name` and `user.email` from the
   host and executing `git config --global` within the container.

4. **If `workspace.source = "github_clone"`**, create a GitHub App installation
   access token using Octocrab.[^2] Installation tokens expire after one
   hour.[^3]

5. **If `workspace.source = "github_clone"`**, start a token renewal daemon that
   refreshes the installation token before expiry. Rather than repeatedly
   executing commands or copying files into the container, this daemon writes
   the token to a host-side file and relies on a read-only bind mount for the
   container to observe updates.

6. **Prepare the workspace** according to `workspace.source`:

   - `github_clone`: clone the repository specified by the operator. GitHub
     supports Hypertext Transfer Protocol (HTTP) access using the installation
     token in the form `x-access-token:TOKEN@github.com/owner/repo`.[^3]
     However, embedding tokens in Uniform Resource Locators (URLs) risks
     leaking credentials into process arguments and shell history. A safer
     approach uses `GIT_ASKPASS` with a script that reads from
     `/run/secrets/ghapp_token`. Podbot passes `GIT_ASKPASS` and
     `GIT_TERMINAL_PROMPT=0` through the container exec environment, clones
     from `https://github.com/owner/name.git` without credentials in the URL,
     and verifies that the requested branch is checked out.
   - `host_mount`: bind-mount a host directory (`workspace.host_path`) into the
     container at `workspace.container_path` and set the agent working
     directory to that mounted path. GitHub token acquisition and clone steps
     are skipped unless explicitly requested by the operator.

7. **Start the selected execution path**:

   - **7a. Interactive path (invoked by `podbot run`,
     `agent.mode = "podbot"`):** start the agent in permissive mode with
     terminal attachment:

     - Claude Code: `claude --dangerously-skip-permissions`[^4]
     - Codex CLI: `codex --dangerously-bypass-approvals-and-sandbox`[^5]
   - **7b. Protocol hosting path (invoked by `podbot host`,
     `agent.mode = "codex_app_server"` or `"acp"`):** start a long-lived
     non-TTY server command in the container and proxy protocol streams:

     - Codex App Server (stdio): `codex app-server --listen stdio://`[^7]
     - OpenCode ACP bridge: `opencode acp`[^8]
     - Droid ACP bridge: `droid-acp`[^8]
     - Goose ACP mode (as documented by Goose)[^9]
     - Optional future transport: WebSocket for Codex App Server[^7]

<!-- markdownlint-enable MD029 -->

In app server hosting mode, Podbot's stream contract is strict:

- TTY allocation is disabled (`tty = false`) for protocol exec sessions.
- Podbot stdout is a pure bridge of protocol bytes from container stdout.
- Podbot diagnostics and lifecycle logs are written to stderr only.
- Proxy logic preserves framing without adding prefixes or newline
  transformations, and uses bounded buffering so backpressure remains visible
  to the hosted server.[^7] [^10]
- Protocol proxying uses a dedicated byte-stream path rather than reusing the
  interactive terminal attachment helper. Interactive-only behaviours such as
  resize propagation and local echo forwarding are therefore kept out of hosted
  sessions by construction.
- Daemon `LogOutput::StdIn` records are treated as interactive echo metadata
  and are not forwarded to protocol stdout. This protects stdout purity for
  stdio-framed servers that would misinterpret echoed input bytes as protocol
  output.
- Proxy shutdown ordering is explicit: host stdin is copied into container
  stdin until EOF, EOF triggers flush plus stdin shutdown, container stdout and
  stderr continue forwarding until the daemon stream completes, and only then
  does Podbot inspect the exec exit code. If the container finishes while host
  stdin is still open, Podbot cancels the stdin-forwarding task after a short
  grace period, so shutdown does not hang indefinitely on a live host reader.

### Bounded buffering implementation

Protocol-mode exec sessions use explicitly bounded buffers to ensure
backpressure remains visible to the hosted server:

- **Stdin forwarding**: host stdin is wrapped in a `BufReader` with 64 KiB
  capacity before copying to container stdin. This bounds the maximum memory
  consumed by the stdin path per read cycle and provides backpressure by
  limiting how many bytes can be in flight between host stdin reads and
  container input writes.
- **Container input writes**: the container stdin writer receives
  unbuffered writes from the copy operation. An explicit flush and shutdown
  sequence follows copy completion to signal end-of-input.
- **Output chunk size**: Bollard's `output_capacity` is set to 64 KiB for
  protocol-mode exec sessions, controlling the maximum bytes per `LogOutput`
  chunk delivered by the daemon. This reduces per-chunk overhead for large
  protocol messages while keeping memory bounded per chunk.
- **Output forwarding backpressure**: each output chunk is written with
  `write_all()` followed by `flush()`. If the host stdout writer blocks on
  flush, the output loop yields, the Bollard stream stops being polled, and
  backpressure propagates to the container.

The 64 KiB buffer sizes align with common protocol message sizes (such as JSON
Remote Procedure Call (JSON-RPC) frame buffers) and typical OS pipe buffer
defaults, keeping latency low while preventing unbounded accumulation during
high-throughput scenarios.

The dedicated `podbot host` command is protocol-only. Unlike interactive
operator commands, it must not emit banners, progress lines, or lifecycle
status text to stdout at startup, steady-state, shutdown, or error boundaries.
All such diagnostics must be routed to stderr.

ACP hosting defaults to sandbox-preserving capability masking:

- Podbot rewrites the ACP `initialize` exchange to remove client capabilities
  that would execute on the IDE host (`terminal/*` and `fs/*`).
- Podbot can reject those ACP method calls defensively if an agent still emits
  them.
- An explicit operator override may allow ACP delegation when host-executed
  tools are intentionally desired.

The pure masking unit in `exec/acp_mask.rs` returns a `MaskDecision`; the
private diagnostic helpers in `exec/acp_helpers.rs` belong solely to the
initial-frame reader boundary. The reader emits debug-level events and error
fields for unchanged forwarding without changing the frame, while forwarding
entry points record the decision outcome. These helpers are not a general JSON
codec or logging interface and must not be reused by other protocol handlers.

ACP masking is an implementation requirement, not a documentation preference:

- Podbot must parse the ACP initialization handshake and remove blocked
  capability families before forwarding capability data to the hosted agent.
- The current implementation performs that masking by reading the first
  newline-delimited ACP frame from host stdin, rewriting an `initialize`
  request when `params.clientCapabilities` advertises `terminal` or `fs`, and
  then resuming the normal raw byte proxy for the rest of the session.
- If the first protocol frame is malformed or not an ACP `initialize` request,
  Podbot forwards it unchanged rather than guessing another protocol's
  semantics.
- Podbot enforces a runtime denylist for blocked ACP methods after
  initialization. The denylist matches every method whose name begins with one
  of the blocked capability prefixes (`terminal/` or `fs/`) followed by a
  non-empty operation name, so `terminal/create` and `fs/read_text_file` are
  blocked while a hypothetical unrelated `terminalize` is not. Each blocked
  request produces a synthesized JavaScript Object Notation Remote Procedure
  Call (JSON-RPC) 2.0 error response with the original `id`, the
  application-defined error code `-32001`, the stable message
  `Method blocked by Podbot ACP capability policy`, and a structured
  `data.reason = "podbot_capability_policy"` discriminator so agents can branch
  on `reason` rather than parsing the message string. The error response code
  `-32601 Method not found` is deliberately avoided because the method exists;
  Podbot is refusing to route it. Reserve `-32002` for the future "override
  required" follow-on. Each denial also emits a single `tracing::warn!` line
  with `target = "podbot::acp::policy"` carrying the container identifier, the
  blocked method name, and the request `id` (or `null` for notifications).
- Runtime enforcement runs alongside initialization-time masking through a
  single `CapabilityPolicy::{Disabled, MaskOnly, MaskAndDeny}` opt-in. The
  default is `Disabled`, preserving the byte-transparent `ExecMode::Protocol`
  contract for non-Agentic Control Protocol traffic. `MaskOnly` enables the
  Step 2.6.1 first-frame rewrite without runtime enforcement; `MaskAndDeny`
  activates both behaviours together.
- When `MaskAndDeny` is selected, container stdin has a single owner: a
  dedicated sink task that drains a bounded `tokio::sync::mpsc` channel of
  `WriteCmd::{Forward, Synthesized}` values. Both the host-stdin forwarder and
  the output-direction policy adapter are _senders_. The ordering invariant is
  established by channel construction: the protocol coordinator drops every
  sender after the output stream drains, so the sink processes every queued
  synthesized response before it observes channel close and shuts container
  stdin. There is no explicit shutdown command. The sink tolerates `BrokenPipe`
  from container stdin by logging a single warning and continuing to drain the
  channel, preserving the existing exit-code reporting path.
- The output-direction frame assembler buffers up to 128 kibibytes of
  agent-emitted bytes while searching for a frame's terminating newline. On
  overflow before a newline is observed, the assembler flushes the buffered
  bytes verbatim, sets a one-shot raw-fallback flag, and forwards every
  subsequent chunk unchanged. At end of stream, any residual partial frame is
  **dropped**: an unauthorized partial frame must never reach host stdout. Both
  the overflow fallback and the partial-frame drop record one stderr `warn!`
  per session.
- Permitted frames are forwarded byte-identically. The policy parses to
  decide; it never re-serializes. This preserves any agent-side integrity
  assumptions such as key ordering, whitespace, or embedded hashes, and keeps
  the proxy correct for ACP extensions that depend on byte-stable frames.
- The delegation override must be explicit, disabled by default, and surfaced
  in logs as a trust-boundary change.

### Host-mount path safety policy

`workspace.source = "host_mount"` requires explicit mount-boundary checks:

- Canonicalize `workspace.host_path` before mount creation.
- Reject host paths outside configured allowlisted roots.
- Reject symlink-derived escapes that resolve outside allowed roots.
- Require absolute container target paths for `workspace.container_path`.
- Record resolved mount source and target paths in stderr diagnostics so
  operators can audit effective boundaries.

## Credential injection contract

Credential injection is implemented by
`EngineConnector::upload_credentials_async` and follows a fixed contract:

- The upload target inside the container is `/root`, with credential families
  resolved to `/root/.claude` and `/root/.codex`.
- Source selection is driven by `CredsConfig` toggles:
  `copy_claude` selects `~/.claude`, and `copy_codex` selects `~/.codex`.
- Selected source directories that are missing on the host are skipped instead
  of failing the run.
- When no selected source is present (including when both toggles are
  disabled), credential injection is a successful no-op and no daemon upload is
  attempted.
- Tar headers preserve permission mode metadata from the source filesystem, so
  credential files retain readable permissions expected by agent binaries.
- The result reports expected in-container credential paths in deterministic
  order (`/root/.claude` then `/root/.codex`) for families that were both
  selected and present.

Host-side credential selection and archive construction failures are mapped to
`FilesystemError::IoError`, while Bollard `upload_to_container` failures are
mapped to `ContainerError::UploadFailed` with the target `container_id`.

For app server hosting, environment secret passthrough follows a separate
contract:

- `agent.env_allowlist` names host environment variables that are copied into
  the container process environment.
- Missing allowlisted variables are skipped by default unless marked as
  required by a future validation policy.
- Secret values are never emitted on stdout, and stderr logging must redact
  configured sensitive keys.

## Security model

The design establishes clear trust boundaries.

| Component                                  | Trust level | Socket access     | Notes                                                      |
| ------------------------------------------ | ----------- | ----------------- | ---------------------------------------------------------- |
| Podbot CLI host process                    | High        | Host socket       | Auditable chokepoint when running the binary               |
| Embedding host process with Podbot library | High        | Host socket       | Equivalent authority to the CLI host process when embedded |
| Agent container                            | Low         | Inner socket only | Cannot reach host engine                                   |
| Token daemon                               | High        | None              | Runs on host, writes to runtime directory                  |

_Table 1: Trust levels and socket access by component and delivery mode._

The agent container cannot escalate to host access because:

- It never receives the host Podman or Docker socket.
- Nested containers operate via an inner Podman socket, so any mounts resolve
  within the container filesystem.
- GitHub token refresh occurs outside the container; the agent observes a
  read-only file.

This design does not eliminate all risk. Container isolation depends on kernel
security boundaries. A container escape vulnerability would compromise the host
user account. Virtual machines (VMs) provide stronger isolation guarantees but
at the cost of operational complexity.

For additional hardening, network egress could be restricted to model endpoints
and GitHub. Both Claude Code and Codex documentation note prompt injection
risks when broad network access is enabled.[^4] [^5]

## Error handling boundary

See "Error handling" below for the detailed error boundary description.

## Token management

GitHub App installation tokens present a credential lifecycle challenge: they
expire after one hour and must be refreshed without interrupting the agent.

The token strategy works as follows:

<!-- markdownlint-disable MD029 -->

1. On container creation, the host process establishes a runtime directory at
   `$XDG_RUNTIME_DIR/podbot/<container_id>/`.

2. The host process writes the initial token to `ghapp_token` within this
   directory, with mode `0600` and directory mode `0700`.

3. The container receives a read-only bind mount:
   `<token_path>:/run/secrets/ghapp_token:ro`.

4. The token daemon refreshes the token with a time buffer using Octocrab's
   `installation_token_with_buffer` method,[^2] writing atomically via rename
   from a temporary file.

5. Inside the container, `GIT_ASKPASS` reads the mounted file, ensuring Git
   operations continue working after token refresh.

<!-- markdownlint-enable MD029 -->

```rust,no_run
// Token refresh pseudocode
let octocrab = Octocrab::builder()
    .app(app_id, private_key)
    .build()?;

let installation = octocrab.installation(installation_id);
let token = installation
    .installation_token_with_buffer(Duration::from_secs(300))
    .await?;

// Atomic write: create temporary, then rename
let temp_path = token_path.with_extension("new");
std::fs::write(&temp_path, token.as_str())?;
std::fs::rename(&temp_path, &token_path)?;
```

The token-acquisition adapter returns a Podbot-owned `InstallationAccessToken`
value rather than exposing Octocrab or secrecy types across the boundary. The
value contains the token string for later Git credential delivery plus
non-secret timing metadata: `acquired_at`, `expires_at`, and `refresh_after`.
Octocrab v0.51.0's `installation_token_with_buffer` helper returns only a
`SecretString`, not the raw REST response's `expires_at`, so Podbot derives
conservative metadata from GitHub's documented one-hour token lifetime. The
adapter samples the host clock when acquiring the token, computes
`expires_at = acquired_at + 1 hour`, and computes
`refresh_after = expires_at - expiry_buffer`. Token metadata is rejected if the
expiry time precedes acquisition or if the configured buffer would schedule a
refresh before acquisition. Acquisition also rejects a token with
`GitHubError::TokenExpired` when `expires_at <= now + expiry_buffer`. The
effective `now` is the later of the pre-request clock sample plus monotonic
elapsed time (measured from no later than the acquisition sample) and a fresh
post-request wall-clock sample advanced by the monotonic time from a mark taken
before that sample to a final mark shared with the guard-start measurement, so
neither backwards nor forwards wall-clock adjustments nor a pause before the
final mark can overstate the token's remaining lifetime. The result is a final
sampled time: a pause after the final mark remains possible. The rule is
strict, so an expiry exactly equal to `now + expiry_buffer` is rejected. A
rejection emits a warning with non-secret timing fields and increments the
expiry-rejection metric.

Token values must not be logged, included in formatted errors, or exposed in
debug output. Logs may include only the installation ID, acquisition time,
derived expiry time, refresh time, and buffer duration.

## Crate selection

The implementation relies on three primary crates.

### Bollard

Bollard provides a Docker Application Programming Interface (API) client that
connects to Unix sockets via `DOCKER_HOST` or direct path specification.[^1]
Key methods include:

- `create_container` and `start_container` for lifecycle management
- `upload_to_container` for injecting credentials as tar archives
- `exec` with TTY attachment for interactive sessions and `tty = false` for
  protocol hosting sessions

### Octocrab

Octocrab handles GitHub App authentication and token management.[^2] The
`OctocrabBuilder::app(app_id, key)` constructor establishes App identity, and
the installation method acquires scoped tokens with automatic caching.

#### Private key loading contract

The `github::load_private_key` function reads a PEM-encoded RSA private key
from the filesystem path specified in `GitHubConfig.private_key_path`. It opens
the parent directory using `cap_std::fs_utf8::Dir` with ambient authority,
reads the file, validates the PEM format, and returns an `EncodingKey` (the
`jsonwebtoken` type Octocrab re-exports) suitable for `OctocrabBuilder::app()`.

Only RSA keys are accepted. Octocrab v0.51.0 signs GitHub App JWTs with RS256,
and the GitHub API only supports RS256 for App authentication. Podbot enables
Octocrab's `jwt-aws-lc-rs` feature and takes `jsonwebtoken` only through
Octocrab, with the `aws_lc_rs` backend so JWT signing avoids the deprecated
RustCrypto RSA path flagged by RustSec while keeping PEM parsing support through
`use_pem`. Ed25519 and ECDSA keys are rejected at load time with clear error
messages rather than deferring failure to JWT signing. Supported PEM formats
are PKCS#1 (`RSA PRIVATE KEY`) and PKCS#8 (`PRIVATE KEY`); the latter is
ambiguous across key types, so validation is deferred to
`EncodingKey::from_rsa_pem`.

Errors are reported via `GitHubError::PrivateKeyLoadFailed { path, message }`
with diagnostic messages covering: missing parent directory, unreadable file,
empty file, wrong key type (ECDSA, OpenSSH format), and invalid PEM content.

#### App client construction contract

The `github::build_app_client` function constructs an authenticated Octocrab
client from a GitHub App ID and an RSA private key. It accepts the App ID as a
`u64` rather than `octocrab::models::AppId` to decouple the public interface
from Octocrab types, wrapping the value internally. The function is synchronous
and makes no network calls; credential validation against GitHub occurs later
when the client acquires an installation token (Step 3.2).

Construction requires a Tokio runtime context because Octocrab's builder
internally spawns a Tower `Buffer` background task. The function checks for an
active runtime via `Handle::try_current()` and returns a descriptive error
rather than panicking if none is found. Production code runs inside
`#[tokio::main]`; tests create a runtime explicitly.

Errors are reported via `GitHubError::AuthenticationFailed { message }` for
three cases: missing Tokio runtime, HTTP client initialization failure (for
example, TLS backend failure), or other builder errors. The App ID is not
validated at construction time; GitHub validates it when the client attempts to
acquire a token.

#### Installation token acquisition contract

The `GitHubInstallationTokenClient` trait is the internal port for acquiring a
GitHub App installation access token. Production code implements it on
`OctocrabAppClient`, which converts the configured `installation_id` into
Octocrab's `InstallationId`, calls `installation_token_with_buffer`, and maps
failures into `GitHubError::TokenAcquisitionFailed { message }`.

The public shape at this boundary remains Podbot-owned: callers pass primitive
IDs and `std::time::Duration`, and receive an `InstallationAccessToken` with
accessor methods for the Git token string and scheduling metadata. Octocrab's
client type, installation ID wrapper, and `secrecy::SecretString` stay inside
the GitHub adapter.

The adapter logs token timing through `InstallationAccessToken::log_timing`,
which emits only non-secret timing fields. Token acquisition also records
success/failure counters, a latency histogram, and timeout-specific failure
logs and counters. `InstallationAccessToken` implements `Debug` manually, so
fixture or production token values are redacted.

Podbot enables Octocrab's `tracing` feature so Octocrab's HTTP client spans are
emitted through the application's subscriber. Because Octocrab's retry feature
exposes a `RateLimitMetrics` hook, Podbot installs a zero-state adapter at
client construction time. The adapter logs each rate-limit or retryable
server-response decision and increments a low-cardinality retry-event counter
labelled by operation, event type, and HTTP status class. It does not store
global state or include token values in logs or labels.

### Credential validation contract

The `validate_app_credentials(app_id, private_key_path)` function performs a
network call to GitHub's `GET /app` endpoint to verify that the configured App
ID and private key produce a valid JWT that GitHub accepts. This validation
happens once at startup for commands requiring GitHub access.

The function orchestrates three steps internally: loading the private key,
building the App client, and calling `validate_credentials()` on a
`GitHubAppClient` trait implementation. The trait abstraction enables unit
testing via mock clients without network calls.

On success the function returns `Ok(())`. On failure it returns
`GitHubError::PrivateKeyLoadFailed` if the key cannot be loaded, or
`GitHubError::AuthenticationFailed` if the client cannot be built or GitHub
rejects the credentials.

#### Error classification

When GitHub API validation fails, the implementation classifies HTTP errors by
status code and provides actionable remediation hints. The classification
strategy extracts the HTTP status code directly from `octocrab::Error::GitHub`
via its public `status_code` field and maps it to user-facing messages:

- HTTP 401: credentials rejected (wrong key or suspended App, with hints to
  verify App ID, regenerate the key, and check for clock skew)
- HTTP 403: insufficient permissions (with hint to check App permission
  settings)
- HTTP 404: App not found (with hint to verify the App ID)
- HTTP 5xx: GitHub API unavailable (with hint to check service status and
  retry)
- Other HTTP codes and network errors: unexpected response (with hint to check
  network connectivity and review the raw error message)

All error messages preserve the raw error details for debugging while
presenting classified, actionable guidance first. This design balances
user-friendliness with diagnostic transparency.

### OrthoConfig

OrthoConfig provides layered configuration with predictable precedence: CLI
flags override environment variables, which override configuration files, which
override defaults.[^6] Podbot declares `ortho_config = "0.12.0"` with the
default `serde_json` and `toml` features and requires Rust 1.97.

Podbot does not use the derive-generated loader. `src/config/loader/mod.rs`
composes layers with `MergeComposer`, merges them through
`AppConfig::merge_from_layers`, and keeps its own Clap adapter and typed
environment validation. The generated CLI, documentation IR, agent context,
localization, and subcommand surfaces are out of scope; the
[migration notes](ortho-config-migration-notes.md) record each upstream
migration section.

## Engine connection protocol support

The `EngineConnector` supports multiple endpoint protocols for connecting to
container engines. This section documents the rationale for the protocol
handling design.

### Supported protocols

| Protocol    | Scheme prefix | Bollard method        | Use case                                            |
| ----------- | ------------- | --------------------- | --------------------------------------------------- |
| Unix socket | `unix://`     | `connect_with_socket` | Local Docker/Podman daemon (default on Linux/macOS) |
| Named pipe  | `npipe://`    | `connect_with_socket` | Local Docker on Windows                             |
| TCP         | `tcp://`      | `connect_with_http`   | Remote daemon over network                          |
| HTTP        | `http://`     | `connect_with_http`   | Remote daemon (explicit HTTP)                       |
| HTTPS       | `https://`    | `connect_with_http`   | Remote daemon with TLS                              |
| Bare path   | (none)        | `connect_with_socket` | Convenience shorthand for socket paths              |

_Table 2: Supported connection protocols and their Bollard dispatch._

### TCP-to-HTTP rewriting

Bollard does not natively accept `tcp://` schemes. The `EngineConnector`
rewrites `tcp://` to `http://` before calling `connect_with_http`. This matches
the behaviour of the Docker command-line interface (CLI), which treats `tcp://`
as an alias for `http://`. The rewriting is a simple string replacement
(`tcp://` to `http://`) applied once during connection establishment.

### Lazy versus eager connection

Unix socket and named pipe connections via `connect_with_socket` perform eager
validation: if the socket file does not exist or is inaccessible, the
connection fails immediately with a descriptive error (`SocketNotFound` or
`PermissionDenied`).

TCP/HTTP connections via `connect_with_http` are lazy: Bollard creates the
client configuration synchronously without attempting to reach the remote host.
Failures surface only during the first API call, typically the health check
ping. This means:

- `connect()` always succeeds for TCP/HTTP endpoints.
- Errors are detected during `connect_and_verify()` (health check phase).
- TCP errors produce `ConnectionFailed` or `HealthCheckFailed`, never
  `SocketNotFound` or `PermissionDenied` because there is no filesystem path to
  attribute the error to.

### Bare path normalization

Paths without a scheme prefix are classified by syntax:

- Paths starting with `\\` or `//` are treated as Windows named pipe paths and
  prefixed with `npipe://`.
- All other paths are treated as Unix socket paths and prefixed with `unix://`.

This detection is syntax-based, not platform-based. A path like `//some/path`
is treated as a named pipe even on Unix. This is a deliberate design choice to
support cross-platform testing and configuration portability.

## Configuration

The CLI reads configuration from `~/.config/podbot/config.toml` with
environment and flag overrides. Library consumers must be able to resolve
configuration without requiring CLI parsing types, so configuration loading is
split into:

- A library-facing loader that accepts explicit load options and overrides.
- A CLI adapter that maps parsed flags to those library load options.

The implemented library configuration API is:

- `podbot::config::{ConfigLoadOptions, ConfigOverrides}`: explicit inputs for
  configuration loading.
- `podbot::config::load_config(&ConfigLoadOptions)`: loads configuration using
  the real process environment.
- Deterministic test seam that avoids mutating the process environment via:
`podbot::config::load_config_with_env(&impl mockable::Env, &ConfigLoadOptions)`

Host overrides convert into the sparse JSON layer through
`From<&ConfigOverrides> for serde_json::Value`, with an owned counterpart that
delegates to it. Only fields that carry a value are emitted, `agent.kind` and
`agent.mode` are nested under `agent`, and an empty override set becomes JSON
`null`, which the loader skips. The conversion destructures `ConfigOverrides`
exhaustively, so adding an override field requires a matching mapping before
the crate compiles. Emptiness is derived from the assembled layer, so the
`null` guard cannot drift from the field mapping.

When the `cli` feature is enabled, the CLI adapter uses
`podbot::cli::Cli::config_load_options()` to convert parsed flags into the
library `ConfigLoadOptions`. Library embedders can disable default features to
remove Podbot's CLI surface, but that does not guarantee that the `clap`
dependency disappears entirely. `clap` may still be pulled in transitively via
`ortho_config`, so embedders that must avoid Clap also need to consider
`ortho_config`'s feature set and dependency choices.

Configuration file resolution uses the following order (first match wins):

1. `ConfigLoadOptions.config_path_hint` (for example `--config`), if it exists.
2. `PODBOT_CONFIG_PATH`, unless a config-path hint was supplied.
3. Standard discovery candidates (for example
   `$XDG_CONFIG_HOME/podbot/config.toml` and `~/.podbot.toml`) when discovery
   is enabled.

If a config-path hint is supplied but missing, podbot falls back to discovery
and ignores `PODBOT_CONFIG_PATH` to avoid silently loading an unrelated
configuration via the process environment.

If a config-path hint or `PODBOT_CONFIG_PATH` value exists but its metadata
cannot be inspected, podbot fails the load with a
`failed to inspect configuration path` error. Only a path that does not exist
triggers the fallback to discovery. Treating an inspection failure as absence
could hide permission or path-shape errors and silently load an unrelated file.
The [user's guide](users-guide.md) documents the user-facing behaviour.

Discovery reads the injected environment. `load_config_with_env` snapshots the
discovery inputs (`XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `APPDATA`,
`LOCALAPPDATA`, `HOME`, `USERPROFILE`) from the supplied `mockable::Env`, so a
fake environment cannot fall back to the host's home or XDG locations.
`load_config` uses the process-backed discovery source and keeps the platform
fallbacks. Filesystem probes still use the process working directory; the
injected source is not a filesystem sandbox.

Library configuration enums (for example `AgentKind`) do not derive Clap
traits. The CLI layer defines Clap-facing `*Arg` enums and converts them into
the library model types.

```toml
engine_socket = "unix:///run/user/1000/podman/podman.sock"
image = "ghcr.io/example/podbot-sandbox:latest"

[github]
app_id = 12345
installation_id = 67890
private_key_path = "/home/user/.config/podbot/github-app.pem"

[workspace]
source = "host_mount" # "github_clone" or "host_mount"
base_dir = "/work" # github_clone only
host_path = "/abs/path/to/project" # host_mount only
container_path = "/workspace/project" # defaults to "/workspace"

[creds]
copy_claude = true
copy_codex = true

[sandbox]
privileged = false
mount_dev_fuse = true

[agent]
kind = "codex"
mode = "codex_app_server" # "podbot", "codex_app_server", or "acp"
command = "opencode" # required when kind = "custom"
args = ["acp"] # defaults to [] when omitted
env_allowlist = ["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "FACTORY_API_KEY"]

[mcp] # Model Context Protocol (MCP)
bind_strategy = "host_gateway" # "host_gateway" or "loopback"
idle_timeout_secs = 900
max_message_size_bytes = 1048576
auth_token_policy = "per_workspace" # "per_workspace" or "per_wire"
allowed_origin_policy = "same_origin" # "same_origin" or "any"
```

The `agent.mode` setting defines the execution mode for the agent:

- `podbot`: interactive terminal-attached execution.
- `codex_app_server`: non-TTY server hosting for Codex App Server protocol.
- `acp`: non-TTY server hosting for newline-delimited ACP JSON-RPC.

The `agent.kind` setting supports built-ins (`claude`, `codex`) and `custom`.
Custom mode uses `agent.command` and `agent.args` so new hosted agents can be
introduced without Rust refactors. Podbot now treats `agent.args` as optional
with a default of `[]`, but it requires a non-empty `agent.command` whenever
`agent.kind = "custom"`. Built-in agent kinds reject stray custom launcher
fields, so the effective runtime stays unambiguous. The configuration validator
must enforce legal `(kind, mode)` combinations.

The `workspace.source` setting controls where the agent sees source code:

- `github_clone`: Podbot clones the requested `owner/name` repository directly
  into `workspace.base_dir` inside the container. The path is the workspace
  root, not a parent directory for a nested repository checkout.
- `host_mount`: Podbot bind-mounts `workspace.host_path` at
  `workspace.container_path`, and the mounted host workspace becomes the active
  working directory for the agent.

When `workspace.source = "host_mount"` and `workspace.container_path` is
omitted, Podbot normalizes it to `"/workspace"`.

In `host_mount` mode, GitHub token and clone operations are optional and should
run only when explicitly requested.

### Configuration migration and compatibility

The hosting-mode schema expands historical configuration. Migration behaviour
must remain explicit and testable:

- Existing configurations with only `workspace.base_dir` and
  `agent.mode = "podbot"` must remain valid without edits.
- New fields (`workspace.source`, `workspace.host_path`,
  `workspace.container_path`, `agent.command`, `agent.args`,
  `agent.env_allowlist`) require deterministic defaults.
- Validation must check cross-field combinations (subcommand, `agent.kind`,
  `agent.mode`, and `workspace.source`) and produce semantic errors with
  actionable field names.
- Compatibility tests must cover both legacy configuration files and
  hosting-mode configuration files.

The `sandbox.privileged` setting controls the trade-off between compatibility
and isolation. Privileged mode enables more Podman-in-Podman configurations but
expands the attack surface. The minimal mode mounts only `/dev/fuse` and avoids
the privileged flag.

## Container creation security mapping

`EngineConnector::create_container` translates high-level sandbox settings into
`Bollard` host configuration at container-create time.

- **Privileged profile** (`sandbox.privileged = true`)
  - Sets `HostConfig.Privileged = true`.
  - Leaves capability additions, device mappings, and SELinux security options
    unset so the engine default profile is used.
  - The `sandbox.mount_dev_fuse` and SELinux label mode settings are
    intentionally ignored in privileged mode because the engine grants full
    device access and governs security labelling directly.
- **Minimal profile** (`sandbox.privileged = false`)
  - Sets `HostConfig.Privileged = false`.
  - When `sandbox.selinux_label_mode = "disable_for_container"` (the default),
    applies `SecurityOpt = ["label=disable"]` so rootless nested Podman
    workflows do not fail under strict SELinux labelling. When set to
    `"keep_default"`, the `SecurityOpt` field is left unset and the engine's
    default SELinux policy applies.
  - When `sandbox.mount_dev_fuse = true`, mounts `/dev/fuse` with `rwm`
    permissions and adds `SYS_ADMIN` capability to support `fuse-overlayfs`.
  - When `sandbox.mount_dev_fuse = false`, `/dev/fuse` and capability additions
    are omitted.

Container creation validates that an image is configured. If `image` is missing
or whitespace-only, the operation fails with a semantic
`ConfigError::MissingRequired` for `image`. The image value is taken from the
resolved layered configuration (`AppConfig.image`) at request-construction
time, so this validation happens before any engine create call is attempted.

## Error handling

Podbot defines semantic error enums in `src/error.rs` for configuration,
container, GitHub, and filesystem operations. These enums are aggregated by
`PodbotError`, and modules return `podbot::error::Result<T>` so callers can
match on domain failures. The binary keeps opaque reporting at the boundary by
returning `eyre::Result<()>` from `main` and converting domain errors into
`eyre::Report` only when presenting messages to the operator.

For screen readers: The following diagram summarizes the error types and how
they flow from library modules to the CLI entry point.

```mermaid
classDiagram
    direction TB

    class ConfigError {
        +message: String
        +source: OptionError
    }
    <<enumeration>> ConfigError

    class ContainerError {
        +message: String
        +source: OptionError
    }
    <<enumeration>> ContainerError

    class GitHubError {
        +message: String
        +source: OptionError
    }
    <<enumeration>> GitHubError

    class FilesystemError {
        +message: String
        +path: OptionPathBuf
        +source: OptionError
    }
    <<enumeration>> FilesystemError

    class PodbotError {
        +from_config(error: ConfigError)
        +from_container(error: ContainerError)
        +from_github(error: GitHubError)
        +from_filesystem(error: FilesystemError)
        +display() String
        +source() OptionError
    }

    class ResultAlias {
        +ResultAliasT
    }

    class EyreReport {
        +from_error(error: PodbotError)
    }

    class PodbotLib {
        +public_api_functions_return_ResultAlias()
    }

    class MainCli {
        +main() eyreResultUnit
    }

    class UnitTestsErrorModule {
        +test_error_display()
        +test_from_conversions()
        +test_result_alias_usage()
    }

    class BddTestsErrorHandling {
        +given_invalid_configuration()
        +when_running_cli()
        +then_user_sees_friendly_error_message()
    }

    PodbotError --> ConfigError : wraps
    PodbotError --> ContainerError : wraps
    PodbotError --> GitHubError : wraps
    PodbotError --> FilesystemError : wraps

    ResultAlias --> PodbotError : error_type

    PodbotLib --> ResultAlias : uses

    MainCli --> EyreReport : returns
    MainCli --> PodbotLib : calls

    EyreReport --> PodbotError : constructed_from

    UnitTestsErrorModule --> PodbotError : tests
    UnitTestsErrorModule --> ConfigError : tests
    UnitTestsErrorModule --> ContainerError : tests
    UnitTestsErrorModule --> GitHubError : tests
    UnitTestsErrorModule --> FilesystemError : tests

    BddTestsErrorHandling --> MainCli : drives
    BddTestsErrorHandling --> EyreReport : observes
    BddTestsErrorHandling --> PodbotError : scenarios_cover
```

For screen readers: The following class diagram focuses on engine connection
error classification and how semantic container errors propagate to
`PodbotError`.

```mermaid
classDiagram
    class EngineConnector {
        +connect(socket_str: &str) Result~Docker, PodbotError~
    }

    class ContainerError {
        <<enum>>
        ConnectionFailed
        SocketNotFound
        PermissionDenied
    }

    class ContainerError_ConnectionFailed {
        +message: String
    }

    class ContainerError_SocketNotFound {
        +path: PathBuf
    }

    class ContainerError_PermissionDenied {
        +path: PathBuf
    }

    class PodbotError {
        <<enum or struct>>
        +from(container_error: ContainerError) PodbotError
    }

    class ErrorClassificationHelpers {
        <<module>>
        +extract_socket_path(socket_uri: &str) Option~&Path~
        +classify_io_error_kind(kind: ErrorKind, socket_path: Option~&Path~, error_msg: &str) ContainerError
        +classify_connection_error(bollard_error: &Error, socket_uri: &str) ContainerError
        +io_error_kind_in_chain(error: &Error) Option~ErrorKind~
    }

    class BollardError {
        <<enum>>
        SocketNotFoundError
        IOError
        Other
    }

    class IoError {
        +kind() ErrorKind
        +to_string() String
    }

    class ErrorKind {
        <<enum>>
        PermissionDenied
        NotFound
        Other
    }

    EngineConnector --> ErrorClassificationHelpers : uses
    EngineConnector --> PodbotError : returns
    PodbotError o-- ContainerError
    ContainerError o-- ContainerError_ConnectionFailed
    ContainerError o-- ContainerError_SocketNotFound
    ContainerError o-- ContainerError_PermissionDenied
    ErrorClassificationHelpers --> ContainerError : returns
    ErrorClassificationHelpers --> BollardError : inspects
    ErrorClassificationHelpers --> IoError : inspects
    IoError --> ErrorKind : uses
```

_Figure 2: Engine connection error hierarchy and classification flow._

## CLI interface

The CLI exposes a minimal surface area.

```plaintext
podbot run --repo owner/name --branch branch-name \
  --agent codex|claude|custom [--agent-mode podbot]
podbot host --agent codex|claude|custom \
  --agent-mode codex_app_server|acp
podbot token-daemon
podbot ps
podbot stop <container>
podbot exec <container> [--detach] -- <command...>
```

The `run` subcommand is reserved for interactive sessions. The `host`
subcommand is the dedicated protocol bridge for app server hosting. The
`token-daemon` subcommand can run standalone, potentially as a user systemd
service, to manage token refresh independently of active sessions.

### Interactive exec semantics

`podbot exec` exposes two CLI modes:

- Attached mode (default) wires local stdin/stdout/stderr to the exec session.
- Detached mode (`--detach`) starts the exec session without stream
  attachment and waits for completion.

The engine/library layer also has an internal protocol path (
`ExecMode::Protocol`) used by `podbot host` to proxy bytes between an IDE
client and a containerized app server. Protocol mode keeps stdin/stdout/stderr
attached like interactive exec, but permanently disables TTY allocation so the
byte stream is not corrupted by terminal framing. Because `tty` is always
false, protocol mode never registers a `SIGWINCH` listener and never calls
`resize_exec`.

Pseudo-terminal (TTY) allocation is enabled only for attached CLI exec when
both local stdin and stdout are terminals. Detached exec and protocol exec
always use `tty = false`.

When TTY is enabled, Podbot sends an initial resize to match the current
terminal dimensions. On Unix targets, Podbot then subscribes to `SIGWINCH` and
propagates later window-size changes with daemon `resize_exec` calls. If
terminal dimensions cannot be read (for example, when `stty size` is
unavailable), resize calls are skipped without failing the exec session.

After start, Podbot polls exec inspect until the process exits and then reads
the daemon-reported exit code. If the daemon reports completion without an exit
code, Podbot raises `ContainerError::ExecFailed`. Exit code `0` maps to CLI
success. Non-zero values in `1..=255` are returned directly, negative values
map to `1`, and values above `255` are clamped to `255`.

## Module structure

A suggested organization for maintainability:

```plaintext
src/
├── lib.rs              # Public library entry points and re-exports
├── cli/                # Clap argument definitions (CLI-only adapter layer)
│   ├── mod.rs          # Parse structs, value enums, conversion helpers
│   └── tests.rs        # Unit tests for CLI adapter
├── main.rs             # Thin CLI adapter over library APIs
├── error.rs            # Error types and conversions
├── api/                # Orchestration API: run, host, exec, stop, ps, token daemon
│   ├── mod.rs          # CommandOutcome type, stub functions, re-exports
│   ├── exec.rs         # Exec orchestration (extracted from main.rs)
│   └── tests.rs        # Unit tests for API module
├── config/             # Configuration module (types + loader)
│   ├── mod.rs          # Module docs and re-exports
│   ├── load_options.rs # Library-facing loader options and overrides
│   ├── types.rs        # AppConfig, GitHubConfig, SandboxConfig, AgentConfig
│   ├── loader/          # Layered configuration loading
│   │   ├── mod.rs       # MergeComposer composition and selector policy
│   │   └── discovery.rs # Injected discovery snapshot and sentinel
│   └── tests.rs        # Unit tests for configuration types and loading
├── engine/             # Bollard wrapper: connect, create, upload, exec
├── github.rs           # Octocrab App authentication, token acquisition
├── token_daemon.rs     # Token refresh loop, atomic file writes
├── launch_plan.rs      # LaunchRequest/LaunchPlan normalization and validation
├── run_flow.rs         # Interactive orchestration internals
└── host_flow.rs        # Protocol-hosting orchestration internals
```

The `engine/` module directory (exposed as `podbot::engine`) encapsulates all
Bollard interactions, providing a testable abstraction over container
operations. The `github.rs` module handles Octocrab configuration and token
acquisition without exposing API details to calling code.

Public versus internal intent:

- Stable public library modules: `api/`, `config/` (types and loader
  surfaces), and `error`.
- Optional CLI adapter module: `cli/`, enabled by the `cli` feature for the
  `podbot` binary.
- Hidden compatibility modules: `engine/` and `github/`. These remain
  reachable for tests and short-term compatibility, but they are not part of
  the documented stable embedding boundary.
- Internal library modules (subject to refactor): `run_flow.rs`,
  `host_flow.rs`, `launch_plan.rs`, and `token_daemon.rs`.

### Library API boundary requirements

The stable library boundary should follow these constraints:

- `PodbotError` is the top-level semantic error enum for library consumers. It
  wraps domain-specific error enums (configuration, container, GitHub, and
  filesystem) so callers can branch on failure class. See
  [Error handling](#error-handling).
- Public APIs must use semantic error enums (`PodbotError`) rather than
  `eyre::Report`.
- Public orchestration APIs must not print to stdout or stderr directly.
- Library operations return outcomes as data; only CLI adapters convert those
  outcomes into terminal output and process exits.
- `CommandOutcome` is the typed return value from all orchestration functions.
  `Success` means exit code 0; `CommandExit { code }` carries the non-zero exit
  code for the CLI to map to a process exit code.
- Configuration loaders exposed to library consumers must not require `Cli`
  structs or Clap traits.
- The stable exec surface is
  `podbot::api::{ExecRequest, ExecMode, ExecContext, exec}` rather than
  engine-owned traits or runtime handles.
- `RunRequest` is the stable, library-owned request type for interactive run
  sessions. The current `run_agent` orchestration function remains experimental
  while the full agent lifecycle is still a stub.
- Hook, validation, session, and MCP contracts remain experimental until their
  ADRs and consumer-facing integration notes converge on one request/response
  taxonomy.

### Public library API reference

The following modules form the stable public API surface for library consumers.
Types in these modules are versioned and should not change in breaking ways
without a major version bump.

- `api` is stable for `CommandOutcome`, `ExecRequest`, `ExecMode`,
  `ExecContext`, `RunRequest`, and `exec`.
- `config` is stable for configuration types and loaders, including
  `AppConfig`, `ConfigLoadOptions`, `ConfigOverrides`, `load_config`,
  `load_config_with_env`, `AgentConfig`, `AgentKind`, `AgentMode`,
  `CredsConfig`, `GitHubConfig`, `McpConfig`, `SandboxConfig`,
  `SelinuxLabelMode`, `WorkspaceConfig`, `WorkspaceSource`, and `CommandIntent`.
- `error` is stable for `PodbotError`, `ConfigError`, `ContainerError`,
  `GitHubError`, `FilesystemError`, and `Result<T>`.
- `api` also exposes experimental orchestration functions under
  `feature = "experimental"`: `run_agent`, `list_containers`, `stop_container`,
  and `run_token_daemon`. Their signatures may change before stabilization.
- `engine` and `github` are hidden compatibility surfaces and are not part of
  the supported semver contract for embedders. The unused private `SocketPath`
  endpoint wrapper has been removed rather than retained with dead-code
  expectations.
- `cli` is the Clap adapter for the binary. It is gated behind the `cli` Cargo
  feature; library-only consumers can set `default-features = false` to hide
  module visibility.

### Planned API surfaces

The following API surfaces are documented in this design but not yet
implemented. They will be introduced in the referenced roadmap steps. Library
consumers should not depend on these surfaces until their roadmap steps are
complete.

| Surface                | Roadmap step | Description                          |
| ---------------------- | ------------ | ------------------------------------ |
| `LaunchRequest`/`Plan` | Step 4.5     | Normalized launch contract           |
| Hook models            | Step 4.9     | Hook execution and acknowledgement   |
| Prompt/bundle schemas  | Step 4.8     | Prompt validation and bundle surface |
| MCP wire models        | Step 4.7     | MCP wire provisioning and injection  |
| `HostedSession`        | Step 4.6     | Hosted session control plane         |

Table: Planned API surfaces with roadmap milestones

### Normalized launch contract

To keep mode growth coherent, orchestration should use a normalized launch
contract at the library boundary:

- `LaunchRequest`: requested command family (`interactive` or `hosting`),
  agent metadata, workspace strategy, and credential policy.
- `LaunchPlan`: fully validated and normalized execution plan, including
  resolved command, arguments, environment allowlist, mount plan, and stream
  policy.
- CLI adapters (`run` and `host`) should only map user input into
  `LaunchRequest`; normalization and validation live in the library.

This model keeps `(agent.kind, agent.mode, workspace.source)` handling in one
place and avoids behavioural drift between CLI entry points.

## Gated e2e validation design

Podbot requires a dedicated end-to-end (e2e) validation suite that exercises
real container lifecycle and agent startup behaviour with minimal mocks. This
suite is distinct from the main unit and behavioural test suite:

- Main suite (`make test`) remains fast and deterministic, with no hard
  dependency on a running container daemon or model provider.
- E2E suite runs only when explicitly requested (`make test-e2e`) and in
  Continuous Integration (CI) workflows designed for e2e execution.
- E2E tests live in a separate test module tree and use dedicated fixtures,
  artefact directories, and log capture so failures can be debugged without
  affecting standard test ergonomics.

### Execution model

The e2e harness should drive Podbot through public orchestration entry points,
not internal helper functions, so both CLI and library integration paths can be
validated against the same runtime contracts.

Each e2e scenario provisions disposable runtime paths and uses deterministic
cleanup, with container names or labels scoped to the test run identifier.
Assertions should verify observable outcomes (container running state, process
exit status, and recorded logs) rather than internal implementation details.

### Isolation and concurrency contract

To avoid collisions across concurrent local and CI runs, every e2e invocation
must mint a unique `run_id` and scope all mutable artefacts to that value.

The suite should enforce:

- Container naming format:
  `podbot-e2e-<run_id>-<scenario_slug>-<sequence>`.
- Required container labels:
  `podbot.e2e=true`, `podbot.e2e.run_id=<run_id>`,
  `podbot.e2e.scenario=<scenario_slug>`.
- Runtime path scoping:
  `<runtime_root>/<run_id>/<scenario_slug>/...`.
- Cleanup by run-scoped labels and paths only, never by broad global patterns.

This contract lets multiple runs execute safely in parallel while preserving
deterministic cleanup and post-failure diagnostics.

### Preflight contract and assistive remediation

Before running any e2e scenario, the suite should run a preflight phase that
verifies required runtime capabilities and reports actionable remediation when
a check fails.

Preflight checks should include at least:

- Host container engine reachability and permissions.
- Availability of the configured sandbox image and required binaries in that
  image for the selected scenario.
- Nested-container prerequisites (`/dev/fuse`, security profile, and inner
  Podman availability) for nested-container scenarios.
- Vidai Mock availability and endpoint reachability for Codex mock-provider
  scenarios.

Failures should not return opaque "environment not ready" messages. Each
failure must include:

- The failed check name.
- Observed state (for example, missing binary, socket path, or unreachable
  endpoint).
- A concrete remedy list with command-oriented guidance.

Preflight output should use a consistent, machine-parseable format so CI logs
and local runs can surface the same remediation hints.

Use a versioned JSON Lines contract (`application/x-ndjson`), one object per
check:

```json
{
  "schema_version": "1",
  "event": "preflight_check",
  "run_id": "20260301T120102Z-ab12cd",
  "check": "engine_socket_reachable",
  "status": "fail",
  "observed": "permission denied: unix:///var/run/docker.sock",
  "remedies": [
    "sudo usermod -aG docker $USER",
    "newgrp docker",
    "systemctl --user start podman.socket"
  ]
}
```

Required fields are `schema_version`, `event`, `run_id`, `check`, `status`,
`observed`, and `remedies`. `status` must be one of `pass`, `warn`, or `fail`.
Checks that cannot be resolved in-process should fail fast before container
creation starts.

### Required scenarios

1. **Outer container startup with mock agent stub**

   - Start a sandbox container using a mock agent implemented as a shell
     script stub.
   - Assert that the outer container reaches a running state and the agent stub
     process executes as expected.

2. **Nested container startup inside sandbox with mock agent stub**

   - Start the same outer sandbox container shape.
   - Execute a nested container operation from inside the sandbox via the inner
     Podman service (for example, `podman run --rm ...`).
   - Assert nested container creation succeeds and remains isolated from the
     host socket boundary.

3. **Codex startup with Vidai Mock provider**

   - Start Vidai Mock as an OpenAI-compatible local inference endpoint.[^12]
   - Configure Codex in the sandbox to target that mock endpoint and use a
     non-production API key value.
   - Assert Codex startup, request/response exchange, and exit handling work
     against the mock provider without reaching external inference services.

### Trigger and CI policy

E2E execution is intentionally gated:

- Not part of default `make test`.
- Available through a dedicated on-demand target (for example,
  `make test-e2e`).
- Executed in CI via a dedicated workflow/job that is triggered explicitly
  (manual dispatch or explicit workflow call), so regular lint/unit gates stay
  fast while e2e confidence remains reproducible and auditable.
- Preflight failures are reported with assistive remediation messages in both
  local on-demand runs and CI logs.

## Container image requirements

The sandbox image must support nested Podman execution. Required components:

- `/dev/fuse` access for `fuse-overlayfs` storage driver
- User namespace support and `slirp4netns` for rootless networking
- Appropriate capabilities or security options depending on Security-Enhanced
  Linux (SELinux) policy

The image should pre-install:

- Git and a `GIT_ASKPASS` helper script that reads `/run/secrets/ghapp_token`
- Claude Code and Codex CLI binaries
- Node.js runtime for OpenCode and Droid ACP bridge processes[^8]
- Python 3.10+ for Claude Agent SDK-based wrappers[^11]
- Optional pre-installed extra agents (`opencode`, `droid-acp`, `goose`) or a
  documented installation mechanism with version pinning

## Threat model summary

The design accepts that the agent can damage the designated workspace and make
network requests from within the sandbox. The design prevents the agent from:

- Accessing the host container socket
- Mounting arbitrary host paths via nested containers
- Observing or modifying credentials beyond the scoped installation token
- Persisting changes outside the designated workspace (container filesystem by
  default, or an explicitly mounted host workspace in `host_mount` mode)

The residual risk is kernel-level container escape. Operators requiring
stronger guarantees should consider VM-based isolation.

In `host_mount` mode, the mounted host workspace is explicitly within the
agent's write boundary by operator choice. The containment goal shifts from
"cannot touch host files" to "cannot touch anything outside the designated
workspace and cannot access the host container engine socket". ACP capability
masking is required to preserve this boundary when hosting ACP agents.[^10]

______________________________________________________________________

[^1]: Bollard Docker struct documentation:
<https://docs.rs/bollard/latest/bollard/struct.Docker.html>

[^2]: Octocrab builder and installation token documentation:
<https://docs.rs/octocrab/latest/octocrab/struct.OctocrabBuilder.html>

[^3]: GitHub App installation authentication:
<https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/authenticating-as-a-github-app-installation>

[^4]: Claude Code best practices, including permissive mode:
<https://www.anthropic.com/engineering/claude-code-best-practices>

[^5]: Codex CLI security documentation:
<https://developers.openai.com/codex/security/>

[^6]: OrthoConfig repository:
<https://github.com/leynos/ortho-config>

[^7]: Codex App Server protocol and transport contract:
<https://raw.githubusercontent.com/openai/codex/main/codex-rs/app-server/README.md>

[^8]: OpenCode ACP support, including `opencode acp` and `droid-acp`:
<https://opencode.ai/docs/acp/>

[^9]: Goose ACP clients guide:
<https://block.github.io/goose/docs/guides/acp-clients/>

[^10]: Agent Client Protocol transport and capability contracts:
<https://agentclientprotocol.com/protocol/transports>
<https://agentclientprotocol.com/protocol/file-system>
<https://agentclientprotocol.com/protocol/terminals>

[^11]: Claude Agent SDK for Python:
<https://github.com/anthropics/claude-agent-sdk-python>

[^12]: Vidai Mock documentation for local OpenAI-compatible provider setup:
<https://vidai.uk/docs/mock/intro/>
