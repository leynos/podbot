# `podbot` user's guide

`podbot` is a sandboxed execution environment for AI coding agents. It provides
a secure container-based sandbox for running AI coding assistants such as
Claude Code and Codex, treating the host container engine as high-trust
infrastructure while the agent container operates in a low-trust playpen.

> **Looking for OrthoConfig?** The imported OrthoConfig release guides keep
> their original relative `users-guide.md` links. If one of those links brought
> you here, the intended document is the
> [OrthoConfig user's guide](ortho-config-users-guide.md).

## Installation

Podbot requires Rust 1.89 or later. The
[0.2.0 migration guide](podbot-0.2.0-migration-guide.md) records the
requirements that changed since the previous release.

Build and install from source. On Linux, the repository's `.cargo/config.toml`
selects the `mold` linker, so `mold` must be on `PATH` before you build from a
checkout.

```bash
cargo install --path .
```

Embed as a library without the CLI surface:

```toml
podbot = { version = "0.1.0", default-features = false }
```

## Quick start

Run an AI agent against a GitHub repository:

```bash
podbot run --repo owner/name --branch feature-branch
```

## Command-line interface (CLI)

### Global options

| Option            | Description                            |
| ----------------- | -------------------------------------- |
| `--config PATH`   | Path to a custom configuration file    |
| `--engine-socket` | Container engine socket path or URL    |
| `--image`         | Container image to use for the sandbox |

### Subcommands

The `run`, `token-daemon`, `ps`, and `stop` subcommands are experimental. They
are compiled only when the binary is built with the `experimental` Cargo
feature:

```bash
cargo install --path . --features experimental
```

A default build still lists the subcommands but returns a feature-gate
configuration error when they are invoked.

#### `run`

Run an AI agent in a sandboxed container.

```bash
podbot run --repo owner/name --branch main --agent claude
```

The CLI converts `--repo` and `--branch` into `podbot::api::RunRequest` before
dispatching to the library orchestration boundary. Rust embedders can construct
the same request directly without using CLI parse types.

| Option         | Required | Default         | Description                                          |
| -------------- | -------- | --------------- | ---------------------------------------------------- |
| `--repo`       | Yes      | -               | Repository in owner/name format                      |
| `--branch`     | Yes      | -               | Branch to check out                                  |
| `--agent`      | No       | Config/defaults | Agent type: `claude`, `codex`, or `custom`           |
| `--agent-mode` | No       | Config/defaults | Agent mode; `run` accepts only `podbot` semantically |

A clone workspace requires complete GitHub App credentials (`github.app_id`,
`github.installation_id`, and `github.private_key_path`). Podbot refuses to run
without them, before any container work starts. The sandbox container is
stopped and removed when the agent exits, whether the run succeeded or failed.

A host-mounted workspace (`workspace.source = "host_mount"`) is mounted
read-write at the configured container path. Path canonicalization, symlink
escape checks, and allowlisted mount roots are not yet enforced; see roadmap
item 4.2.2 before relying on host mounts for untrusted paths.

#### `host`

Host an app-server protocol for a long-lived agent runtime.

This subcommand is temporarily unavailable in the current release. If you run
`podbot host`, Podbot will return an error rather than starting a hosted
session. Use `podbot run` or the library exec API for now; the release notes
will call out when hosted mode becomes available.

When hosted mode uses Agentic Control Protocol (ACP), podbot masks `terminal/*`
and `fs/*` capabilities from the initial ACP `initialize` request before
forwarding it to the sandboxed agent. After initialization, podbot also
enforces a runtime denylist on agent-emitted requests in those capability
families. If the hosted agent attempts a method such as `terminal/create` or
`fs/read_text_file`, podbot refuses to forward the request and returns a
JSON-RPC 2.0 error response carrying the original request `id`, error code
`-32001`, message `Method blocked by Podbot ACP capability policy`, and a
structured `data.reason = "podbot_capability_policy"` field so the agent can
branch on `reason` programmatically. Each denial also produces a single warning
line on podbot's stderr with the target `podbot::acp::policy`, the container
identifier, the blocked method name, and the request `id` (or `null` for
notifications). Permitted methods pass through byte-for-byte. Both the
initialization-time masking and the runtime denylist apply only to the
protocol/library path used by hosted mode and ACP until `podbot host` is
implemented; the operator override to opt back in to host-side delegation is
tracked in roadmap Step 2.6.3.

| Option         | Required | Default         | Description                                |
| -------------- | -------- | --------------- | ------------------------------------------ |
| `--agent`      | No       | Config/defaults | Agent type: `claude`, `codex`, or `custom` |
| `--agent-mode` | No       | Config/defaults | Hosted mode: `codex_app_server` or `acp`   |

#### `token-daemon`

Run the GitHub token refresh daemon for a container.

```bash
podbot token-daemon <container-id>
```

The daemon requires complete GitHub App credentials (`app_id`,
`installation_id`, and `private_key_path`). It inspects the container and
refuses one that is unmanaged or whose token mount is not a validated podbot
store. It writes refreshed tokens to the mounted session directory
`$XDG_RUNTIME_DIR/podbot/<container-name>/ghapp_token`, where
`<container-name>` is the container's own name (for a session started by
`podbot run`, `podbot-<session-id>`), not the engine ID. It stops when the
container is removed and removes the session directory only once the container
has gone; stopping the daemon while the container still runs leaves the mounted
file in place. Press Ctrl-C or send `SIGTERM` to stop it; token values are
never logged. An inspection error other than "container not found" does not
count as removal, so a transient engine problem never deletes a live session's
token.

#### `ps`

List running podbot containers.

```bash
podbot ps
```

Only containers carrying the `io.podbot.managed=true` label are listed, newest
first. Each row shows the container name, image, state, and the repository and
branch recorded at creation time.

#### `stop`

Stop a running container.

```bash
podbot stop <container>
```

Podbot inspects the container before stopping it and refuses containers it does
not own, so a mistyped identifier cannot stop an unrelated workload. Stopping a
container that is already stopped succeeds.

#### `exec`

Execute a command in a running container.

```bash
podbot exec <container> -- command arg1 arg2
```

Use attached mode by default, or detached mode with `--detach`:

```bash
# Attached mode (default): streams are forwarded to the local terminal
podbot exec <container> -- sh -lc "echo hello"

# Detached mode: no stream attachment, but podbot still waits for completion
podbot exec --detach <container> -- sh -lc "exit 7"
```

Execution behaviour:

- Attached mode forwards stdin/stdout/stderr between the local terminal and the
  container exec session.
- Detached mode does not attach streams and always uses `tty = false`.
- Protocol mode (`ExecMode::Protocol`) connects streams like attached mode but
  permanently disables TTY allocation. This mode is used internally by the
  hosting subsystem to proxy protocol bytes without TTY framing corruption.
  Library consumers can use it for non-TTY attached execution where stdout must
  remain a pure byte stream. In protocol mode, podbot forwards host stdin to
  container stdin, container stdout to host stdout, and container stderr to
  host stderr without terminal framing or interactive echo injection. Protocol
  mode uses bounded buffering (64 KiB buffers for stdin forwarding and output
  chunks) so hosted protocols can apply backpressure; if the host stdout writer
  blocks, the proxy yields and backpressure propagates to the container.
  `ExecMode::Protocol` preserves raw byte-forwards on the default path, so
  podbot does not alter the first `initialize` frame there and forwards it
  unchanged. ACP initialize-request rewriting occurs only on the hosted ACP
  path for opt-in hosting; it is not a general `ExecMode::Protocol` guarantee.
- TTY allocation is enabled only when attached mode is selected and both local
  stdin and stdout are terminals.
- When TTY is enabled, podbot sends an initial resize to the daemon. On Unix
  targets, podbot also listens for `SIGWINCH` and propagates window-size
  changes. Detached mode, protocol mode, or attached mode with TTY disabled do
  not register a resize listener. podbot reads terminal size using `stty size`;
  if that command is unavailable or returns unexpected output, resize
  propagation is skipped and execution continues.
- Protocol mode ignores daemon `StdIn` echo records, so stdout contains only
  bytes that originated from container stdout or console output. When host
  stdin reaches EOF, podbot flushes and closes container stdin before waiting
  for the command to finish.
- podbot polls exec status until the command exits, then uses the daemon exit
  code as the CLI outcome. Exit code `0` returns success. Non-zero values in the
  `1..=255` range are returned directly, negative values are mapped to `1`,
  and values above `255` are clamped to `255`.
- If the daemon reports completion without an exit code, podbot returns an exec
  failure instead of guessing the result.

## Configuration

Configuration can be provided via:

1. Command-line arguments (highest precedence)
2. Environment variables
3. Configuration file
4. Built-in defaults (lowest precedence)

### Configuration file

Configuration files are discovered in the following order (first match wins):

1. Path specified via `--config` CLI argument
2. Path specified via `PODBOT_CONFIG_PATH` environment variable
3. The XDG Base Directory Specification configuration directory
   (`$XDG_CONFIG_HOME/podbot/config.toml`, typically
   `~/.config/podbot/config.toml`)
4. `~/.podbot.toml` (dotfile in home directory)

If `--config` is provided, `PODBOT_CONFIG_PATH` is ignored. If the `--config`
path does not exist, podbot falls back only to the remaining file-based
discovery locations (`$XDG_CONFIG_HOME/podbot/config.toml` and
`~/.podbot.toml`) and does not consult `PODBOT_CONFIG_PATH`.

If a `--config` path or `PODBOT_CONFIG_PATH` value cannot be inspected, for
example because its parent directory denies search permission, podbot fails the
load with a `failed to inspect configuration path` error. It does not fall back
to automatic discovery.

An empty `XDG_CONFIG_HOME` (or an empty `APPDATA`/`LOCALAPPDATA` on Windows) is
treated as unset. It never resolves to a path relative to the current working
directory, so podbot does not load `./podbot/config.toml` merely because the
variable is present but empty.

**Note:** GitHub App credentials (`app_id`, `installation_id`,
`private_key_path`) are validated only when GitHub operations are performed.
Commands like `podbot ps` or `podbot stop` do not require GitHub configuration.

```toml
# Container engine socket (Podman or Docker)
# Unix socket (default for local daemons):
engine_socket = "unix:///run/user/1000/podman/podman.sock"
# TCP endpoint (for remote daemons):
# engine_socket = "tcp://docker.example.com:2375"

# Container image for the sandbox
image = "ghcr.io/example/podbot-sandbox:latest"

[github]
# GitHub App credentials (optional, for private repositories)
app_id = 12345
installation_id = 67890
private_key_path = "/home/user/.config/podbot/github-app.pem"

[sandbox]
# Run the container in privileged mode (less secure, more compatible)
privileged = false
# Mount /dev/fuse for fuse-overlayfs support (required for inner Podman)
mount_dev_fuse = true
# SELinux label handling: "disable_for_container" or "keep_default"
selinux_label_mode = "disable_for_container"

[agent]
# Default agent type: "claude", "codex", or "custom"
kind = "claude"
# Execution mode for the agent: "podbot", "codex_app_server", or "acp"
mode = "podbot"
# Custom launcher command (required when kind = "custom")
command = "opencode"
# Additional launcher arguments (defaults to [])
args = ["acp"]
# Environment variables copied from the host (defaults to [])
env_allowlist = ["OPENAI_API_KEY", "ANTHROPIC_API_KEY"]

[workspace]
# Workspace source: "github_clone" or "host_mount"
source = "github_clone"

# Exact clone destination for github_clone workspaces
base_dir = "/work"
# Host path mounted into the sandbox when source = "host_mount"
host_path = "/abs/path/to/project"
# Container path for the mount; defaults to "/workspace" in host_mount mode
container_path = "/workspace/project"

[creds]
# Copy credentials from the host into the container
copy_claude = true
copy_codex = true

[mcp]
# HTTP bridge reachability strategy for hosted MCP servers
bind_strategy = "host_gateway"
# Idle timeout in seconds for hosted MCP bridges
idle_timeout_secs = 900
# Maximum message size in bytes
max_message_size_bytes = 1048576
# Token issuance policy: "per_workspace" or "per_wire"
auth_token_policy = "per_workspace"
# Allowed-origin policy: "same_origin" or "any"
allowed_origin_policy = "same_origin"
```

Semantic validation rules:

- `podbot run` accepts only `agent.mode = "podbot"`.
- `podbot host` remains temporarily disabled in this release, even though the
  configuration model still reserves `agent.mode = "codex_app_server"` and
  `"acp"` for the hosted protocol path.
- `agent.kind = "custom"` requires a non-empty `agent.command`.
- Built-in agent kinds reject `agent.command` and `agent.args`.
- `workspace.source = "host_mount"` requires `workspace.host_path` and
  defaults `workspace.container_path` to `"/workspace"` when omitted.
- `workspace.source = "github_clone"` rejects host-mount-only fields.

For `podbot run`, `--repo` must use GitHub `owner/name` form, such as
`leynos/podbot`. The `--branch` flag is required and has no default; Podbot
does not guess the default branch. When `workspace.source = "github_clone"`,
Podbot clones that repository directly into `workspace.base_dir` inside the
container and treats that path as the workspace root.

For `github_clone` runs, Podbot gives the agent `GIT_ASKPASS` pointing at the
bundled helper so its Git commands use the refreshed installation token. That
default is not applied when the run has no token store (`host_mount`), or when
`GIT_ASKPASS` is already named in `agent.env_allowlist`; in those cases the
operator's own Git credential setup is left untouched.

A clone run also needs a container engine on the same host as Podbot: the
GitHub token is written to a host directory that the engine bind-mounts into
the sandbox, and a remote engine resolves that path in its own filesystem.
Podbot therefore refuses `github_clone` against a `tcp://`, `http://`, or
`https://` endpoint rather than starting a sandbox whose token never appears.
Use a local socket, or `workspace.source = "host_mount"` with a remote engine.

### Private key file requirements

The `private_key_path` field must point to a PEM-encoded RSA private key.
GitHub App authentication uses the RS256 algorithm exclusively, so only RSA
keys are supported.

Accepted formats:

- **PKCS#1:** header `-----BEGIN RSA PRIVATE KEY-----`
- **PKCS#8:** header `-----BEGIN PRIVATE KEY-----` (must contain an RSA key)

To generate a suitable key:

```bash
openssl genrsa -out github-app.pem 2048
```

Common error messages when loading the key:

| Message                                             | Cause                                                                          |
| --------------------------------------------------- | ------------------------------------------------------------------------------ |
| "file is empty"                                     | The key file exists but contains no data.                                      |
| "failed to read file"                               | The file does not exist or cannot be read.                                     |
| "the file appears to contain an ECDSA key"          | An EC key was provided instead of RSA.                                         |
| "the file appears to contain an OpenSSH-format key" | An OpenSSH key was provided; convert with `ssh-keygen -p -m pem -f <keyfile>`. |
| "invalid RSA private key"                           | The file contents are not valid PEM-encoded RSA data.                          |

### Credential validation errors

After loading the private key successfully, podbot validates the credentials
against the GitHub API by making an authenticated request to `GET /app`. If
this validation fails, podbot classifies the failure mode and provides
actionable error messages with remediation hints:

| Message fragment                            | Cause and remediation                                                                                                                                                            |
| ------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| "credentials rejected (HTTP 401)"           | The private key does not match the App, or the App has been suspended. Verify the App ID and regenerate the private key from the GitHub App settings page. Check for clock skew. |
| "insufficient permissions (HTTP 403)"       | The App lacks required permissions. Check the App's permission settings in GitHub.                                                                                               |
| "App not found (HTTP 404)"                  | The App ID is incorrect or the App has been deleted. Verify that `github.app_id` is correct.                                                                                     |
| "GitHub API unavailable (HTTP 5xx)"         | GitHub is experiencing an outage or maintenance. Check <https://www.githubstatus.com> for service status. Retry after the service recovers.                                      |
| "failed to validate GitHub App credentials" | A network error occurred or the API returned an unexpected status. Check network connectivity and DNS resolution. Review the detailed error message for the specific cause.      |

### Installation token acquisition

For `workspace.source = "github_clone"`, podbot acquires a short-lived GitHub
App installation access token on the host before later clone and fetch work.
The token is scoped by the GitHub App installation and expires after about one
hour. Podbot keeps the GitHub App private key on the host; later token-file
work will expose only the short-lived installation token to the sandbox.

Token acquisition uses a refresh buffer so podbot can schedule renewal before
expiry. The token string is available to Git credential delivery, but logs and
debug output include only non-secret timing metadata such as acquisition time,
derived expiry time, refresh time, and buffer duration.

Common token acquisition errors:

- `"failed to acquire installation token"`: GitHub rejected token acquisition,
  the installation ID is wrong, the App installation is unavailable, or the
  network failed.
- `"invalid token expiry buffer"`: the configured buffer could not be converted
  for the GitHub client. Use a smaller positive buffer.

### Environment variables

All configuration options can be set via environment variables using the
`PODBOT_` prefix:

| Variable                            | Configuration key            |
| ----------------------------------- | ---------------------------- |
| `PODBOT_ENGINE_SOCKET`              | `engine_socket`              |
| `PODBOT_IMAGE`                      | `image`                      |
| `PODBOT_GITHUB_APP_ID`              | `github.app_id`              |
| `PODBOT_GITHUB_INSTALLATION_ID`     | `github.installation_id`     |
| `PODBOT_GITHUB_PRIVATE_KEY_PATH`    | `github.private_key_path`    |
| `PODBOT_SANDBOX_PRIVILEGED`         | `sandbox.privileged`         |
| `PODBOT_SANDBOX_MOUNT_DEV_FUSE`     | `sandbox.mount_dev_fuse`     |
| `PODBOT_SANDBOX_SELINUX_LABEL_MODE` | `sandbox.selinux_label_mode` |
| `PODBOT_AGENT_KIND`                 | `agent.kind`                 |
| `PODBOT_AGENT_MODE`                 | `agent.mode`                 |
| `PODBOT_AGENT_COMMAND`              | `agent.command`              |
| `PODBOT_AGENT_ARGS`                 | `agent.args`                 |
| `PODBOT_AGENT_ENV_ALLOWLIST`        | `agent.env_allowlist`        |
| `PODBOT_WORKSPACE_SOURCE`           | `workspace.source`           |
| `PODBOT_WORKSPACE_BASE_DIR`         | `workspace.base_dir`         |
| `PODBOT_WORKSPACE_HOST_PATH`        | `workspace.host_path`        |
| `PODBOT_WORKSPACE_CONTAINER_PATH`   | `workspace.container_path`   |
| `PODBOT_CREDS_COPY_CLAUDE`          | `creds.copy_claude`          |
| `PODBOT_CREDS_COPY_CODEX`           | `creds.copy_codex`           |
| `PODBOT_MCP_BIND_STRATEGY`          | `mcp.bind_strategy`          |
| `PODBOT_MCP_IDLE_TIMEOUT_SECS`      | `mcp.idle_timeout_secs`      |
| `PODBOT_MCP_MAX_MESSAGE_SIZE_BYTES` | `mcp.max_message_size_bytes` |
| `PODBOT_MCP_AUTH_TOKEN_POLICY`      | `mcp.auth_token_policy`      |
| `PODBOT_MCP_ALLOWED_ORIGIN_POLICY`  | `mcp.allowed_origin_policy`  |

`PODBOT_AGENT_ARGS` and `PODBOT_AGENT_ENV_ALLOWLIST` use comma-separated values.

### Diagnostic logging

Set `PODBOT_LOG` to `error`, `warn`, `info`, `debug`, or `trace` to write
structured diagnostics to standard error. The CLI installs a tracing subscriber
only when the variable is set. Leave it unset, empty, or set to `off` for the
default quiet behaviour. Diagnostics never use standard output, so attached
container protocol traffic is unaffected. For example,
`PODBOT_LOG=debug podbot exec ...` reports the configuration discovery source
and, when the attached session skips resize, why terminal-size detection
produced no dimensions.

### Container engine socket

The socket endpoint for connecting to Docker or Podman is resolved in the
following order (first match wins):

1. `--engine-socket` CLI argument
2. `engine_socket` in configuration file
3. `PODBOT_ENGINE_SOCKET` environment variable
4. `DOCKER_HOST` environment variable
5. `CONTAINER_HOST` environment variable
6. `PODMAN_HOST` environment variable
7. Platform default (`unix:///var/run/docker.sock` on Unix,
   `npipe:////./pipe/docker_engine` on Windows)

This allows podbot to integrate with existing Docker and Podman environments
without additional configuration. When `DOCKER_HOST` or `PODMAN_HOST` is
already set for container tooling, podbot will automatically use that endpoint.

### TCP endpoint support

In addition to Unix sockets and Windows named pipes, podbot supports TCP
connections to remote container engines. This is useful when the Docker or
Podman daemon is running on a different host or is configured to listen on a
TCP port.

**Supported TCP endpoint formats:**

| Format              | Example                           | Notes                             |
| ------------------- | --------------------------------- | --------------------------------- |
| `tcp://host:port`   | `tcp://192.168.1.100:2375`        | Rewritten internally to `http://` |
| `http://host:port`  | `http://docker.example.com:2375`  | Used directly                     |
| `https://host:port` | `https://docker.example.com:2376` | TLS-encrypted connection          |

**Configuration examples:**

Via CLI argument:

```bash
podbot run --engine-socket tcp://remotehost:2375 --repo owner/name --branch main
```

Via environment variable:

```bash
export DOCKER_HOST=tcp://192.168.1.100:2375
podbot run --repo owner/name --branch main
```

Via configuration file:

```toml
engine_socket = "tcp://docker.example.com:2375"
```

**TCP-specific troubleshooting:**

| Error                                                      | Cause                                             | Resolution                                                                                       |
| ---------------------------------------------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------ |
| `failed to connect to container engine: <message>`         | TCP endpoint unreachable or daemon not listening  | Verify the remote host is reachable and the daemon is configured to listen on the specified port |
| `container engine health check failed: <message>`          | Connection established but daemon did not respond | Verify the daemon is healthy: `curl http://remotehost:2375/v1.40/_ping`                          |
| `container engine health check timed out after 10 seconds` | Network latency or daemon overloaded              | Check network connectivity and daemon load                                                       |

**Security note:** TCP connections without TLS (`tcp://` and `http://`)
transmit data unencrypted. Use `https://` with TLS certificates for production
environments. Consult the Docker or Podman documentation for configuring TLS.

### Engine health check

When connecting to a container engine, podbot performs a health check to verify
the engine is responsive. This confirms the engine is operational, not just
that the socket is reachable.

**Health check behaviour:**

- A ping request is sent to the engine after establishing the connection
- The check times out after 10 seconds if the engine does not respond
- If the health check fails, podbot reports a clear error message

**Possible error messages:**

| Error                                                      | Cause                                                    |
| ---------------------------------------------------------- | -------------------------------------------------------- |
| `container engine health check failed: <message>`          | The engine did not respond correctly to the ping request |
| `container engine health check timed out after 10 seconds` | The engine took too long to respond                      |

### Connection error troubleshooting

When podbot cannot connect to the container engine, it provides actionable
error messages to help diagnose the issue.

**Possible connection errors:**

| Error                                                       | Cause                                                    | Resolution                                                                                                                                                                                              |
| ----------------------------------------------------------- | -------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `permission denied accessing container socket: <path>`      | User lacks permission to access the Docker/Podman socket | Add user to the docker group: `sudo usermod -aG docker $USER && newgrp docker`. For Podman, use the rootless socket at `/run/user/$UID/podman/podman.sock` (where user ID (UID) identifies the account) |
| `container engine socket not found: <path>`                 | Socket file does not exist; daemon not running           | Start the daemon: Docker: `sudo systemctl start docker`. Podman: `systemctl --user start podman.socket`                                                                                                 |
| `failed to connect to container engine: connection refused` | Daemon not accepting connections                         | Restart the daemon service and check its status                                                                                                                                                         |

**Common permission scenarios:**

- **Docker on Linux**: By default, the Docker socket (`/var/run/docker.sock`)
   is owned by the `docker` group. Add the current user to this group:

   ```bash
   sudo usermod -aG docker $USER
   newgrp docker  # Apply group membership without logging out
   ```

- **Rootless Podman**: Use the user-level socket instead of the system socket:

   ```bash
   # Start the user socket
   systemctl --user start podman.socket

   # Configure podbot to use it
   export PODBOT_ENGINE_SOCKET="unix:///run/user/$(id -u)/podman/podman.sock"
   ```

- **Podman with sudo**: If using the system Podman socket, ensure the socket
   service is running:

   ```bash
   sudo systemctl start podman.socket
   ```

### Sandbox configuration

The `[sandbox]` section controls the security and compatibility trade-offs for
the container environment.

| Setting              | Default                   | Description                                  |
| -------------------- | ------------------------- | -------------------------------------------- |
| `privileged`         | `false`                   | Run container in privileged mode             |
| `mount_dev_fuse`     | `true`                    | Mount `/dev/fuse` for fuse-overlayfs support |
| `selinux_label_mode` | `"disable_for_container"` | SELinux label handling mode                  |

**Minimal mode** (default): `privileged = false`, `mount_dev_fuse = true`

This is the recommended configuration for most users. It provides:

- Better security isolation by avoiding the privileged flag
- Support for inner Podman via fuse-overlayfs
- Compatibility with most Podman-in-Podman workflows

**Privileged mode**: `privileged = true`

Enable privileged mode only when minimal mode does not work for the target
environment. Privileged mode:

- Provides maximum compatibility with nested container operations
- Expands the container's attack surface significantly
- Should be avoided unless specifically required
- Ignores `mount_dev_fuse` because the engine grants full device access in
  privileged mode

**Disabling /dev/fuse**: `mount_dev_fuse = false`

The `/dev/fuse` mount is required for fuse-overlayfs, which enables inner
Podman to function correctly. Disable this only when the agent container does
not need nested container support.

**SELinux label mode**: `selinux_label_mode`

Controls how SELinux labels are applied to the container process:

- `"disable_for_container"` (default): Applies
  `SecurityOpt = ["label=disable"]` so rootless nested Podman workflows do not
  fail under strict SELinux labelling. This is the recommended setting for most
  environments.
- `"keep_default"`: Leaves SELinux labelling at engine defaults. Use this
  when the host SELinux policy is already configured to permit nested container
  operations, or when SELinux enforcement is disabled system-wide.

In privileged mode, this setting is ignored because the engine governs security
labelling directly.

### Container creation behaviour

When podbot creates a sandbox container, it applies the following host security
settings:

- `privileged = true`: sets `HostConfig.Privileged = true` and uses engine
  defaults for capabilities, devices, and SELinux options. The `mount_dev_fuse`
  and `selinux_label_mode` settings are ignored.
- `privileged = false` with the default `selinux_label_mode`: sets
  `HostConfig.Privileged = false` and applies `SecurityOpt = ["label=disable"]`.
- `privileged = false` and `selinux_label_mode = "keep_default"`: sets
  `HostConfig.Privileged = false` without adding `SecurityOpt`, leaving SELinux
  labelling at engine defaults.
- `mount_dev_fuse = true` (in non-privileged mode): additionally maps
  `/dev/fuse` and adds `SYS_ADMIN` capability so `fuse-overlayfs` can run.
- `mount_dev_fuse = false` (in non-privileged mode): skips `/dev/fuse`
  mapping and capability additions.

Container creation requires `image` to be configured. If it is missing or
whitespace-only, podbot returns:

```text
missing required configuration: image
```

Podbot resolves this image from layered configuration precedence (`--image`,
then `PODBOT_IMAGE`, then file/default values). Validation occurs before the
engine create call, so no container-create request is sent when the resolved
image is empty.

### Credential injection behaviour

At sandbox startup, podbot can copy host agent credentials into the container
filesystem using a tar upload to `/root`.

- `creds.copy_claude = true` selects `~/.claude`.
- `creds.copy_codex = true` selects `~/.codex`.
- Selected directories that are missing are skipped.
- If nothing is selected or present, credential injection succeeds as a no-op
  and no upload request is sent.
- Host-side selection or archive-build failures are reported as
  `FilesystemError::IoError`.
- Daemon upload failures are reported as `ContainerError::UploadFailed`.

When credentials are uploaded, expected container paths are:

- `/root/.claude` for Claude credentials.
- `/root/.codex` for Codex credentials.

Permission bits from source files and directories are preserved in the uploaded
tar entries.

Verification notes:

1. Start a sandbox with the desired `copy_claude` and `copy_codex` settings.
2. Check which directories exist in the container:

   ```bash
   podbot exec <container> -- ls -la /root
   ```

3. Compare permission bits for a representative file between host and
   container, for example, with `stat` on each side.

## Security model

Podbot's security model is based on capability-based containment:

1. **Host socket isolation**: The Rust command-line interface (CLI) holds
   the host Podman/Docker socket. The agent container never receives access to
   this socket.

2. **Nested containers**: The agent container can run an inner Podman service
   for any nested container operations, isolated from the host.

3. **Filesystem capabilities**: The `cap-std` crate provides capabilities-
   oriented filesystem access, preventing path traversal attacks.

4. **Credential injection**: Host credentials (Claude, Codex) are copied into
   the container at startup rather than mounted, preventing runtime credential
   exfiltration.

## Error handling

Podbot uses semantic error types internally for conditions that callers might
inspect, retry, or map to specific responses:

- `ConfigError`: Configuration loading and validation errors
- `ContainerError`: Container engine and lifecycle errors
- `GitHubError`: GitHub App authentication errors
- `FilesystemError`: Filesystem operation errors

At the application boundary, these are converted to human-readable error
reports using `eyre`.

## Library API

Podbot can be embedded as a Rust library dependency in addition to its use as a
CLI tool. The `podbot::api` module exposes orchestration functions that accept
library-owned types and return typed outcomes without printing to stdout/stderr
or calling `std::process::exit`.

The supported stable embedding boundary is:

- `podbot::api`
- `podbot::config`
- `podbot::error`

The `cli` module is optional behind the `cli` feature. Hidden compatibility
modules such as `engine` and `GitHub` integration shims are not part of the
supported semver contract for embedders.

### Configuration loading

`podbot::config::load_config(&ConfigLoadOptions)` uses the real process
environment and keeps the platform home-directory fallbacks. Embedders and
tests that must avoid process-wide state call
`podbot::config::load_config_with_env(&impl mockable::Env, &ConfigLoadOptions)`:
it reads both the `PODBOT_*` value layer and the discovery inputs
(`XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `APPDATA`, `LOCALAPPDATA`, `HOME`, and
`USERPROFILE`) from the supplied environment. A fake environment with no home
or XDG inputs therefore cannot read the host user's configuration. When
`XDG_CONFIG_DIRS` is absent or empty, an injected load does not add the implicit
`/etc/xdg` system directory that the process-backed `load_config` may consult.
Discovery still probes the filesystem, including the process working directory;
the injected environment is not a filesystem sandbox.

### Available API items

| Item                                         | Description                         |
| -------------------------------------------- | ----------------------------------- |
| `podbot::api::exec(config, request)`         | Execute in a container              |
| `podbot::api::ExecContext::connect(…)`       | Reuse runtime and engine state      |
| `podbot::api::RunRequest::new(repo, branch)` | Build the library-owned run request |
| `podbot::api::RepositoryRef`                 | Validate repository `owner/name`    |
| `podbot::api::BranchName`                    | Validate a branch value             |
| `podbot::api::WorkspacePath`                 | Validate a workspace path           |

Table: Podbot API functions for executing and connecting to containers.

### Return type

The stable execution entry points `podbot::api::exec(config, request)` and
`podbot::api::ExecContext::exec(request)` return
`podbot::error::Result<CommandOutcome>`:

- `CommandOutcome::Success` indicates a zero exit code.
- `CommandOutcome::CommandExit { code }` carries the non-zero exit code
  reported by the container engine.

`podbot::api::ExecContext::connect(…)` returns
`podbot::error::Result<ExecContext>`, which embedders can cache and reuse for
repeated exec calls.

For repeated exec calls, embedders can cache engine state:

```rust,no_run
use podbot::api::{ExecContext, ExecRequest};
use podbot::config::AppConfig;

fn run_many_commands(runtime: &tokio::runtime::Handle) -> Result<(), podbot::error::PodbotError> {
    let config = AppConfig::default();
    let context = ExecContext::connect(&config, runtime)?;
    let request = ExecRequest::new("my-container", vec![String::from("echo")])?;
    let _ = context.exec(&request)?;
    Ok(())
}
```

### Example usage

```rust,no_run
use podbot::api::{CommandOutcome, ExecMode, ExecRequest, exec};
use podbot::config::AppConfig;

fn run_command() -> Result<(), podbot::error::PodbotError> {
    let config = AppConfig::default();
    let request = ExecRequest::new(
        "my-container",
        vec![String::from("echo"), String::from("hello")],
    )?
    .with_mode(ExecMode::Attached)
    .with_tty(false);

    match exec(&config, &request)? {
        CommandOutcome::Success => println!("Command succeeded"),
        CommandOutcome::CommandExit { code } => {
            println!("Command exited with code {code}");
        }
    }

    Ok(())
}
```

### Git identity configuration

`configure_container_git_identity` remains available as a compatibility helper,
but it is not part of the stable embedding contract described here because its
parameters and results depend on internal engine-owned traits and types.
Library embedders should treat it as an internal shim rather than a semver
stable API.

### Repository cloning

`clone_repository_into_workspace` is available via the `internal` Cargo feature
and is not part of the stable embedding contract. Stable embedders interact
with repository cloning exclusively through the validated value types:
`RepositoryRef::parse`, `BranchName::parse`, and `WorkspacePath::parse`.
Validation failures surface as `ConfigError`; clone or branch verification
failures surface as `ContainerError::ExecFailed`.

### Library embedding

Podbot can be used as a library dependency without the CLI adapter layer. The
`cli` Cargo feature controls the visibility of the `podbot::cli` module, which
contains Clap parse types. This feature is enabled by default.

To depend on Podbot as a library without the CLI types:

```toml
[dependencies]
podbot = { version = "0.1.0", default-features = false }
```

With this configuration, the `podbot::cli` module is not compiled, and the
consumer can use the library without interacting with Clap types directly.

**Note:** The `clap` crate remains a transitive dependency through
`ortho_config` at present, so it is still pulled into the dependency tree. The
feature flag controls module visibility, not the `clap` dependency itself.

#### Stable modules

The following modules are part of the stable public API:

- `podbot::api` — orchestration types and exec entry points (`exec`,
  `ExecContext`, `ExecRequest`, `ExecMode`, `RunRequest`, `CommandOutcome`)
- `podbot::config` — configuration types and loaders (`AppConfig`,
  `ConfigLoadOptions`, `load_config`)
- `podbot::error` — semantic error hierarchy (`PodbotError`, `ConfigError`,
  `ContainerError`)

#### Internal modules

The following modules are only exported when the crate is built with
`feature = "internal"` or for podbot's own crate tests. They are not available
to normal embedders and are not part of the supported semver contract:

- `podbot::engine` — container engine types and traits
- `podbot::github` — GitHub App authentication types

#### Adapter modules

The following modules are public but gated behind Cargo features:

- `podbot::cli` — Clap parse types (requires the `cli` feature, enabled by
  default)

### Experimental API

The following functions remain available under `podbot::api`, but they are not
part of the stable semver contract described in this guide. Podbot reserves the
`experimental` Cargo feature for unstable library surfaces, so these entry
points are available only when that feature is enabled.

- `podbot::api::run_agent(config, request)` — runs the agent lifecycle for a
  `RunRequest`: it creates the sandbox container, injects credentials, prepares
  the workspace, refreshes the GitHub App token, and launches the agent with an
  attached terminal.
- `podbot::api::stop_container(config, container)` — stops a running
  podbot-managed container, refusing containers podbot does not own.
- `podbot::api::list_containers(config)` — lists running podbot-managed
  containers as `ContainerSummary` records.
- `podbot::api::run_token_daemon(config, container_id, shutdown)` — refreshes
  installation tokens for a running container until `shutdown` fires.

Enable the experimental entry points with this dependency declaration:

```toml
[dependencies]
podbot = { version = "0.1.0", features = ["experimental"] }
```

These three entry points perform engine and filesystem work, so they are
ordinary functions: they are not `const fn` and take the application config
they need. `list_containers` requires the config to connect to the engine, and
`stop_container` and `run_token_daemon` require it for the engine and GitHub
settings respectively. The stable API contract is unchanged. The
[migration guide](migration-guide.md#020) records the change for callers who
track the experimental surface across releases.

### `run_agent`

> **Experimental:** This function is not part of the stable API contract.
> Enable `feature = "experimental"` before importing this function.

```rust,no_run
use podbot::api::{RunRequest, run_agent};
use podbot::config::AppConfig;

fn start_agent() -> Result<(), podbot::error::PodbotError> {
    let config = AppConfig::default();
    let request = RunRequest::new("owner/name", "main")?;
    run_agent(&config, &request)?;
    Ok(())
}
```

`run_agent(config: &AppConfig, request: &RunRequest)` validates the request and
the GitHub credential fields in `AppConfig` before any engine work starts.
GitHub App runs require `app_id`, `installation_id`, and `private_key_path`;
the function returns a `PodbotError` if validation fails. Call this function
when you want to embed the full agent orchestration path rather than issuing
individual exec commands.

The lifecycle creates and starts a container labelled `io.podbot.managed=true`,
uploads the selected credential families, configures Git identity, mounts the
workspace, and clones the repository when the workspace source is
`github_clone`. For clone-based workspaces the function writes an installation
token to `$XDG_RUNTIME_DIR/podbot/<container-name>/ghapp_token` and refreshes
it in the background for the lifetime of the agent session.

The agent runs with an attached TTY. A zero exit code maps to
`CommandOutcome::Success`; any other code maps to
`CommandOutcome::CommandExit`. The container is stopped and removed on success
and on every failure path, and the host token directory is always removed.

### `run_token_daemon`

> **Experimental:** This function is not part of the stable API contract.
> Enable `feature = "experimental"` before importing this function.

```rust,no_run
use podbot::api::{DaemonShutdown, run_token_daemon};
use podbot::config::AppConfig;

fn start_token_refresh(
    config: &AppConfig,
    container_id: &str,
) -> Result<(), podbot::error::PodbotError> {
    let shutdown = DaemonShutdown::new();
    run_token_daemon(config, container_id, shutdown)?;
    Ok(())
}
```

`run_token_daemon` takes the application config, the container identifier, and a
`DaemonShutdown` handle. It refreshes installation tokens for the named
container. Supply the container identifier or name as returned by the container
engine. The daemon inspects the container, refuses an unmanaged one or a token
mount that is writable or outside the podbot store root, and writes each token
to the mounted host directory (`<XDG_RUNTIME_DIR>/podbot/<session>/`), the same
directory `podbot run` mounts. It stops when `shutdown` fires, when the
container is removed, or when token acquisition exhausts its bounded retry
budget. The token directory is removed only once its container has gone; while
the container runs, its session owns the mounted file.

## Development

### Running tests

```bash
make test
```

The default command tests all workspace targets with all features enabled. Set
`TEST_FLAGS` to choose another supported target or feature selection;
`BUILD_JOBS` controls Cargo's build parallelism. `RUST_FLAGS` is forwarded to
Rust as `RUSTFLAGS` and defaults to `-D warnings`.

The run deadline defaults to 1800 seconds. Set `TEST_TIMEOUT` when invoking
Make, or `PODBOT_TEST_TIMEOUT` in the environment. A timeout returns status
124; an interrupt returns 128 plus the signal number. On a timeout or
interrupt, the runner reports its owned process tree and cleans up only that
tree. See the
[developer's guide](developers-guide.md#23-supported-test-orchestration) for
the phase layout and diagnostic details.

### Running lints

```bash
make lint
```

### Checking formatting

```bash
make check-fmt
```

### Running all checks

```bash
make all
```

For maintainer-only feature-gate verification and behavioural test
infrastructure guidance, see
[developers-guide.md](developers-guide.md#103-feature-gate-verification).

## OrthoConfig section routes

The imported OrthoConfig guides link to section anchors in `users-guide.md`
without changing their bytes. These routes forward each anchor to the matching
OrthoConfig section.

<!-- markdownlint-disable MD033 -->

<a id="build-the-first-layered-cli"></a>

- [`build-the-first-layered-cli`][build-the-first-layered-cli]
<a id="choose-locales"></a>
- [`choose-locales`][choose-locales]
<a id="collect-bridge-cache-metrics"></a>
- [`collect-bridge-cache-metrics`][collect-bridge-cache-metrics]
<a id="declare-how-a-command-renders-its-output"></a>
- [`declare-how-a-command-renders-its-output`][declare-how-a-command-renders-its-output]
<a id="declare-structured-output-and-exit-classes"></a>
- [`declare-structured-output-and-exit-classes`][declare-structured-output-and-exit-classes]
<a id="derive-based-template"></a>
- [`derive-based-template`][derive-based-template]
<a id="export-identifier-artefacts-for-tooling"></a>
- [`export-identifier-artefacts-for-tooling`][export-identifier-artefacts-for-tooling]
<a id="give-each-subcommand-its-own-settings"></a>
- [`give-each-subcommand-its-own-settings`][give-each-subcommand-its-own-settings]
<a id="give-one-environment-field-its-own-value-parser"></a>
- [`give-one-environment-field-its-own-value-parser`][give-one-environment-field-its-own-value-parser]
<a id="handle-every-load_first-outcome"></a>
- [`handle-every-load_first-outcome`][handle-every-load_first-outcome]
<a id="inject-sources-into-a-subcommand"></a>
- [`inject-sources-into-a-subcommand`][inject-sources-into-a-subcommand]
<a id="keep-profile-values-out-of-generated-documentation"></a>
- [`keep-profile-values-out-of-generated-documentation`][keep-profile-values-out-of-generated-documentation]
<a id="merge-nested-environment-variables"></a>
- [`merge-nested-environment-variables`][merge-nested-environment-variables]
<a id="recover-from-missing-required-values"></a>
- [`recover-from-missing-required-values`][recover-from-missing-required-values]
<a id="remove-unicode-isolation-marks-from-localized-output"></a>
- [`remove-unicode-isolation-marks-from-localized-output`][remove-unicode-isolation-marks-from-localized-output]
<a id="report-requirements-inside-nested-types"></a>
- [`report-requirements-inside-nested-types`][report-requirements-inside-nested-types]
<a id="resolve-discovery-and-merging-without-process-state"></a>
- [`resolve-discovery-and-merging-without-process-state`][resolve-discovery-and-merging-without-process-state]
<a id="run-test-subprocesses-under-a-deadline"></a>
- [`run-test-subprocesses-under-a-deadline`][run-test-subprocesses-under-a-deadline]
<a id="switch-a-boolean-off-from-the-command-line"></a>
- [`switch-a-boolean-off-from-the-command-line`][switch-a-boolean-off-from-the-command-line]
<a id="switch-between-named-profiles"></a>
- [`switch-between-named-profiles`][switch-between-named-profiles]
<a id="test-discovery-without-changing-the-process-environment"></a>
- [`test-discovery-without-changing-the-process-environment`][test-discovery-without-changing-the-process-environment]
<a id="use-one-environment-and-inject-the-working-directory"></a>
- [`use-one-environment-and-inject-the-working-directory`][use-one-environment-and-inject-the-working-directory]
<a id="use-the-generated-message-identifiers"></a>
- [`use-the-generated-message-identifiers`][use-the-generated-message-identifiers]
<a id="validate-skill-manifests-against-commands"></a>
- [`validate-skill-manifests-against-commands`][validate-skill-manifests-against-commands]

<a id="declare-behaviour-metadata-for-agents"></a>

- [`declare-behaviour-metadata-for-agents`][declare-behaviour-metadata-for-agents]
<a id="cargo-external-subcommand-entry-points"></a>
- [`cargo-external-subcommand-entry-points`][cargo-external-subcommand-entry-points]
<a id="choose-the-file-discovery-source"></a>
- [`choose-the-file-discovery-source`][choose-the-file-discovery-source]
<a id="agent-native-policy-checking"></a>
- [`agent-native-policy-checking`][agent-native-policy-checking]
<a id="control-which-configuration-files-become-layers"></a>
- [`control-which-configuration-files-become-layers`][control-which-configuration-files-become-layers]

<!-- markdownlint-enable MD033 -->

[build-the-first-layered-cli]:
  ortho-config-users-guide.md#build-the-first-layered-cli
[choose-locales]:
  ortho-config-users-guide.md#choose-locales
[collect-bridge-cache-metrics]:
  ortho-config-users-guide.md#collect-bridge-cache-metrics
[declare-how-a-command-renders-its-output]:
  ortho-config-users-guide.md#declare-how-a-command-renders-its-output
[declare-structured-output-and-exit-classes]:
  ortho-config-users-guide.md#declare-structured-output-and-exit-classes
[derive-based-template]:
  ortho-config-users-guide.md#derive-based-template
[export-identifier-artefacts-for-tooling]:
  ortho-config-users-guide.md#export-identifier-artefacts-for-tooling
[give-each-subcommand-its-own-settings]:
  ortho-config-users-guide.md#give-each-subcommand-its-own-settings
[give-one-environment-field-its-own-value-parser]:
  ortho-config-users-guide.md#give-one-environment-field-its-own-value-parser
[handle-every-load_first-outcome]:
  ortho-config-users-guide.md#handle-every-load_first-outcome
[inject-sources-into-a-subcommand]:
  ortho-config-users-guide.md#inject-sources-into-a-subcommand
[keep-profile-values-out-of-generated-documentation]:
  ortho-config-users-guide.md#keep-profile-values-out-of-generated-documentation
[merge-nested-environment-variables]:
  ortho-config-users-guide.md#merge-nested-environment-variables
[recover-from-missing-required-values]:
  ortho-config-users-guide.md#recover-from-missing-required-values
[remove-unicode-isolation-marks-from-localized-output]:
  ortho-config-users-guide.md#remove-unicode-isolation-marks-from-localized-output
[report-requirements-inside-nested-types]:
  ortho-config-users-guide.md#report-requirements-inside-nested-types
[resolve-discovery-and-merging-without-process-state]:
  ortho-config-users-guide.md#resolve-discovery-and-merging-without-process-state
[run-test-subprocesses-under-a-deadline]:
  ortho-config-users-guide.md#run-test-subprocesses-under-a-deadline
[switch-a-boolean-off-from-the-command-line]:
  ortho-config-users-guide.md#switch-a-boolean-off-from-the-command-line
[switch-between-named-profiles]:
  ortho-config-users-guide.md#switch-between-named-profiles
[test-discovery-without-changing-the-process-environment]:
  ortho-config-users-guide.md#test-discovery-without-changing-the-process-environment
[use-one-environment-and-inject-the-working-directory]:
  ortho-config-users-guide.md#use-one-environment-and-inject-the-working-directory
[use-the-generated-message-identifiers]:
  ortho-config-users-guide.md#use-the-generated-message-identifiers
[validate-skill-manifests-against-commands]:
  ortho-config-users-guide.md#validate-skill-manifests-against-commands

[declare-behaviour-metadata-for-agents]:
  ortho-config-users-guide.md#declare-behaviour-metadata-for-agents
[cargo-external-subcommand-entry-points]:
  ortho-config-users-guide.md#cargo-external-subcommand-entry-points
[choose-the-file-discovery-source]:
  ortho-config-users-guide.md#choose-the-file-discovery-source
[agent-native-policy-checking]:
  ortho-config-users-guide.md#agent-native-policy-checking
[control-which-configuration-files-become-layers]:
  ortho-config-users-guide.md#control-which-configuration-files-become-layers
