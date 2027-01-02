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

### Installation token expiry buffer

`podbot::github::acquire_installation_token_with_client` and
`OctocrabAppClient::acquire_installation_token` now reject acquired tokens
whose expiry is at or within the configured refresh buffer. After the token
request, the guard compares the token's remaining lifetime with the strict
`expires_at <= now + expiry_buffer` rule using a conservative post-request
time, and returns `GitHubError::TokenExpired` (message
`installation token expired`) when the token is too close to expiry. Callers
that previously received a token inside the buffer must now handle this error.

Because Podbot derives a token's expiry as one hour after acquisition, a
3,600-second buffer passes metadata construction and then the guard rejects
every acquired token with `TokenExpired`. A buffer larger than 3,600 seconds
fails earlier during metadata construction with
`GitHubError::TokenAcquisitionFailed` because the refresh time would precede
acquisition. Use a buffer below the one-hour token lifetime, such as 300
seconds.

Expiry rejections also emit a warning with non-secret timing fields and
increment the `podbot.github.installation_token.expiry_rejections.total`
counter, while the acquisition counter continues to report the Octocrab call
outcome. See the [users' guide](users-guide.md#installation-token-acquisition)
and the [developer's guide](developers-guide.md) for details.

## References

- [Users' guide](users-guide.md)
- [Developer's guide](developers-guide.md)
