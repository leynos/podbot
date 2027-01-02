# Podbot 0.2.0 migration guide

This guide records the changes between Podbot 0.1.0 and the next minor release,
0.2.0, that can affect source builds, configuration discovery, or library
embedders.

## Rust 1.97 or later

The minimum supported Rust version moves from 1.88 to 1.97. A new dependant
resolves the newest dependencies, and `octocrab` builds with `cargo_metadata`,
whose `cargo-platform` 0.3.5 requires Rust 1.97. Source builds on Rust 1.96 and
earlier are not supported, so upgrade the toolchain before building. The
[user's guide](users-guide.md) and [developer's guide](developers-guide.md)
state the same floor.

## Configuration discovery

- An empty `XDG_CONFIG_HOME`, `APPDATA`, or `LOCALAPPDATA` value is treated as
  unset. It no longer contributes a working-directory-relative candidate, so a
  configuration file beside the current directory is not loaded through an
  empty environment base. Unset values and all documented discovery locations
  behave as before.
- An injected load through `podbot::config::load_config_with_env` does not add
  the implicit `/etc/xdg` system directory when its environment leaves
  `XDG_CONFIG_DIRS` absent or empty. Explicit non-empty system lists, including
  caller-supplied directories, still contribute. The process-backed
  `podbot::config::load_config` keeps its platform home and
  configuration-directory fallbacks.
- Changed from 0.1.0: a `--config` path or `PODBOT_CONFIG_PATH` value whose
  metadata cannot be inspected, for example because its parent directory denies
  search permission, now fails the load with a
  `failed to inspect configuration path` error. It no longer falls back to
  automatic discovery.

## Opt-in diagnostic logging

The CLI now installs an opt-in `tracing` subscriber. Set `PODBOT_LOG` to
`error`, `warn`, `info`, `debug`, or `trace` to write structured diagnostics to
standard error; leave it unset, empty, or `off` for the default quiet
behaviour. Diagnostics never use standard output, so attached container
protocol traffic is unaffected. The library never installs a subscriber, so
embedders keep ownership of their diagnostics pipeline. See the
[diagnostic logging section](users-guide.md#diagnostic-logging) of the users'
guide.

## Installation token expiry buffer

`podbot::github::acquire_installation_token_with_client` and
`OctocrabAppClient::acquire_installation_token` now reject acquired tokens
whose expiry is at or within the configured refresh buffer. After the token
request, the guard applies the strict `expires_at <= now + expiry_buffer` rule
using a conservative post-request time and returns `GitHubError::TokenExpired`
(message `installation token expired`) when the token is too close to expiry.
Callers that previously received a token inside the buffer must now handle this
error.

Because Podbot derives a token's expiry as one hour after acquisition, a
3,600-second buffer passes metadata construction and then the guard rejects
every acquired token with `TokenExpired`. A buffer larger than 3,600 seconds
fails earlier during metadata construction with
`GitHubError::TokenAcquisitionFailed` because the refresh time would precede
acquisition. Use a buffer below the one-hour token lifetime, such as 300
seconds.

Expiry rejections also emit a warning with non-secret timing fields and
increment the `podbot.github.installation_token.expiry_rejections.total`
counter. The acquisition counter continues to report the Octocrab call outcome.
See the [users' guide](users-guide.md#installation-token-acquisition) for
user-facing behaviour.

## Discovery overlay output

Generated discovery metadata, configuration keys, environment variable names,
CLI flags, and localization outputs are unchanged. Arrays supplied through the
raw `merge_value` overlay still replace lower-layer arrays rather than
appending to them.

## Upgrade steps

1. Upgrade the Rust toolchain to 1.97 or later.
2. Audit configuration directories that relied on an empty XDG or Windows
   environment base, and name the intended directory explicitly.
3. Embedders that pass a synthetic environment to `load_config_with_env`
   should add an explicit `XDG_CONFIG_DIRS` value if they want system
   directories searched.
4. Fix the permissions of any selected configuration path or its parent
   directory that cannot be inspected, or remove the selector, so the load no
   longer fails with a configuration path inspection error.
5. For installation-token acquisition with a buffer at or above the one-hour
   token lifetime, lower the buffer below 3,600 seconds and handle
   `GitHubError::TokenExpired` for tokens whose remaining lifetime falls within
   the configured buffer. Buffers above 3,600 seconds fail metadata
   construction with `GitHubError::TokenAcquisitionFailed`.

See the [Podbot design](podbot-design.md#configuration) for the rationale
behind the injected-discovery boundary.
