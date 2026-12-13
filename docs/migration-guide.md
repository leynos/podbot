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

### Experimental stubs are `const fn`

The three experimental stub entry points are now `const fn`:

- `podbot::api::list_containers()`
- `podbot::api::stop_container(container)`
- `podbot::api::run_token_daemon(container_id)`

The change is additive. The stubs still return the same constant success
outcome, and no call site needs to change. Code that prefers compile-time
evaluation may now use them in a `const` context:

```rust
use podbot::api::{CommandOutcome, list_containers};

fn stub_is_const_evaluable() {
    const STUB_OUTCOME: Result<CommandOutcome, podbot::error::PodbotError> =
        list_containers();

    assert!(STUB_OUTCOME.is_ok());
}
```

The binary's experimental forwarding wrappers are `const` as well, so they
behave the same way when used directly.

## References

- [Users' guide](users-guide.md)
- [Developer's guide](developers-guide.md)
