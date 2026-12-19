# Migration guide

This guide records changes that callers may need to act on when moving between
Podbot releases. Changes to the experimental surface are additive unless a
release note says otherwise; the stable API contract still follows the rules in
the [users' guide](users-guide.md).

## 0.2.0

### Opt-in diagnostic logging

The CLI now installs an opt-in `tracing` subscriber. Set `PODBOT_LOG` to
`error`, `warn`, `info`, `debug`, or `trace` to write structured diagnostics to
standard error; leave it unset, empty, or `off` for the default quiet
behaviour. Diagnostics never use standard output, so attached container
protocol traffic is unaffected. The library never installs a subscriber, so
embedders keep ownership of their diagnostics pipeline. See the
[diagnostic logging section](users-guide.md#diagnostic-logging) of the users'
guide for details.

### Experimental orchestration functions replace the const stubs

The three experimental stub entry points were zero-argument `const fn` values
that always returned success. They are now ordinary functions that perform
engine and filesystem work and take the configuration they need:

- `list_containers` takes `&AppConfig` and returns
  `Result<Vec<ContainerSummary>, PodbotError>`.
- `stop_container` takes `&AppConfig` and the container identifier, returning
  `Result<CommandOutcome, PodbotError>`.
- `run_token_daemon` takes `&AppConfig`, the container identifier, and a
  `DaemonShutdown`, returning `Result<CommandOutcome, PodbotError>`.

The `experimental` feature also adds
`podbot::api::run_agent(config: &AppConfig, request: &RunRequest) ->
Result<CommandOutcome, PodbotError>`.
These functions connect to the container engine and, where relevant, read or
write the host token store, so none of them is `const` or compile-time
evaluable. The old const-context example no longer compiles; call the functions
with a loaded `AppConfig` instead:

```rust
use podbot::api::{ContainerSummary, list_containers};
use podbot::config::AppConfig;

fn list_managed(
    config: &AppConfig,
) -> Result<Vec<ContainerSummary>, podbot::error::PodbotError> {
    list_containers(config)
}
```

The change is breaking for callers that used the stubs' zero-argument
signatures or `const` evaluation. See the
[experimental API section](users-guide.md#experimental-api) of the users' guide
for the full contracts.

### Experimental CLI commands require the feature

In a default build (without `--features experimental`), the `podbot run`,
`podbot token-daemon`, `podbot ps`, and `podbot stop` subcommands still parse
but return a `ConfigError::InvalidValue` feature-gate error naming the
`command` field (`the <command> command requires feature = "experimental"`).
Build the binary with `--features experimental` to use them:

```bash
cargo install --path . --features experimental
```

See the [CLI subcommands section](users-guide.md#subcommands) of the users'
guide for details.

## References

- [Users' guide](users-guide.md)
- [Developer's guide](developers-guide.md)
