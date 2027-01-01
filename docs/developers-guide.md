# Developer's guide

This guide is for maintainers and contributors working on the Podbot codebase.
It covers build and test workflows, subsystem architecture, and the
implementation contracts that code changes must preserve. For design rationale,
constraints, and intended evolution, see [podbot-design.md](podbot-design.md).
For user-facing behaviour and configuration reference, see
[users-guide.md](users-guide.md).

## 1. Normative references

- [AGENTS.md](../AGENTS.md): commit gating, code style, and Rust-specific
  guidance.
- [documentation-style-guide.md](documentation-style-guide.md): spelling,
  formatting, and document type conventions.
- [podbot-design.md](podbot-design.md): architecture, security model,
  error handling, and design rationale.

## 2. Build, test, and lint

All quality gates must pass before committing. The canonical targets are:

| Target              | Command                                                                     | Purpose                                                            |
| ------------------- | --------------------------------------------------------------------------- | ------------------------------------------------------------------ |
| `make check-fmt`    | `cargo fmt --workspace -- --check`, then `mdtablefix --check`               | Verify Rust and Markdown formatting                                |
| `make fmt`          | `cargo fmt --workspace`, `mdtablefix --in-place`, `markdownlint-cli2 --fix` | Apply Rust and Markdown formatting fixes                           |
| `make lint`         | `cargo clippy --workspace --all-targets --all-features -- -D warnings`      | Lint with all warnings denied                                      |
| `make test`         | `uv run --no-project --python 3.14 python scripts/test_runner.py`           | Run the full test suite through the supervised runner              |
| `make typecheck`    | `cargo check --workspace --all-targets --all-features`                      | Type-check the workspace                                           |
| `make audit`        | `cargo metadata --no-deps --format-version 1 \| python3 -c ...`             | Derive workspace root with `python3`; run `cargo audit` once there |
| `make markdownlint` | markdownlint-cli                                                            | Validate Markdown files                                            |
| `make nixie`        | Mermaid diagram validator                                                   | Validate diagrams in Markdown                                      |

_Table 1: Quality gates and corresponding commands._

Run long commands through `tee` and `set -o pipefail` so truncated output can
be reviewed from the log file.

### 2.1. Security audit ignores

Security audit jobs may set `CARGO_AUDIT_IGNORES=RUSTSEC-2023-0071`. This
ignore rule covers SQLx's transitive MySQL RSA password-authentication
advisory. Podbot does not use SQLx or MySQL at runtime; the advisory enters the
graph through tooling dependencies rather than an application database path.
Keep the ignore scoped to `RUSTSEC-2023-0071`, and remove it if SQLx leaves the
tool dependency graph or if Podbot adds a MySQL runtime integration.

### 2.2. Private Cargo test-runner process supervision

The runner's architecture and constraints are recorded in the
[supervised Cargo test-runner design](cargo-test-runner-design.md).

The private process supervisor owns only the subprocess tree launched by one
`scripts/test_runner.py` invocation. Reuse it only for metadata and Cargo
phases and direct test harnesses; it is not a general process manager. It
cleans only its own descendants, never kills unrelated processes, and never
deletes cache locks. On bounded failure, it reports lock and process
diagnostics. `test_runner_diagnostic_collection.py` owns clock, toolchain,
procfs, and lock-file observations and emits reports only when invoked by
`ProcessSupervisor` for stalled commands or terminal cleanup.
`test_runner_diagnostics.py` formats only the captured data it receives. Its
`redact_diagnostic_text()` helper is the single redaction policy for arbitrary
command and selected toolchain/environment values shown by the `--supervise`
banner and stall report, including lock-path labels, diagnostic collection
failures, and process-launch errors. Runner-generated exception text must also
pass through it at the argument-parser error method and the top-level and
nested artefact-selection error handlers. The parser redacts only its printed
error text; arguments after `--` remain unchanged for Cargo. It removes known
values from secret-named environment entries, credential fields, and URL paths,
then bounds each value. Keep it composed at these runner-controlled print
boundaries; it is not a general logging filter or a filter for forwarded Cargo
and test-process output. Raw lock paths remain available for filesystem
observation and lock matching. Captured stderr first has complete environment
secret values removed before per-line normalization, so multiline values cannot
leak fragments while the original line boundaries remain available to the
reporter. The sccache log reader retains its separate selection and
sanitization contract in `report_sccache_errors.py`.

`OwnedProcessTree.refresh()` explicitly reads procfs and updates tracked state,
returning an immutable `ProcessTreeSnapshot`. Snapshot queries use only that
captured state; they perform no further I/O or mutation. The private
`test_runner_terminal.py` module owns the pure `signal_terminal_state()` and
`has_leaked_descendants()` predicates used by `ProcessSupervisor`. The
supervisor retains signal-before-deadline-before-descendant-cleanup precedence
when combining them.

The private `test_runner_cargo_messages.py` module owns Cargo JSON-line
decoding. `test_runner_cargo.py` re-exports its parser for existing runner
callers and retains executable selection and runtime-environment restoration.
The parser remains a runner-local helper rather than a general Cargo API.

Windows has no standard-library binding for Job Objects, so the required
`ctypes` interop is confined to `scripts/test_runner_windows_process.py`. The
module remains importable across platforms; `create()` loads Windows libraries
only when `os.name == "nt"`.

When `RUSTC_WRAPPER` names sccache, the phased runner calls the shared
`start_configured_sccache` helper before entering `ProcessSupervisor`. The
`--supervise` entry point routes through
`test_runner_supervise.supervise_command`, which calls that helper before
entering `ProcessSupervisor`. The helper sets `SCCACHE_IDLE_TIMEOUT=0` and
best-effort starts the configured wrapper. Disabling idle shutdown prevents
later phases from auto-starting a server that the supervisor could adopt into
its owned tree. A missing or unresponsive wrapper does not fail the run.

Cargo planning keeps package selection, package-local feature reachability and
metadata conversion, target filtering, and nested-target registry validation as
separate, narrow concerns. Test planning composes their private helpers; they
are not general Cargo APIs. The process-completion helper remains scoped to
`ProcessSupervisor`'s monitoring loop and preserves cleanup order.

`TestRunnerContext` carries the Cargo command, working directory, environment,
and supervisor for one runner invocation. Its runner consumers are
`scripts/test_runner.py`, `scripts/test_runner_cargo.py`, `run_test_plan`,
`_run_cargo_test`, `run_nested_target`, and `_run_json_build`; the test plan
owns target and feature selection. Do not retain the context between
invocations or expose it to application code.

`CommandRequest` carries one child command from a runner phase to the
supervisor. `StreamCapture` and `ProcessTreeRoot` stay within process I/O and
cleanup; `StallReportContext` represents one diagnostic snapshot.
`ProcessLaunchRequest` is a lower-level immutable record grouping only one
launch's argv, cwd, environment, stdout/stderr pipe choices, and suspended flag.
`ProcessSupervisor` constructs it for each launch; keep it specific to Popen
inputs, not as a general command/request abstraction.
`test_runner_subreaper.py` owns the Linux process-wide child-subreaper
controls; use them only to scope orphan adoption to supervised test cleanup.
`TargetArgumentContext` is local to `test_runner_target_arguments.py`, which
expands Cargo selectors after target selection. `_CargoOptionToken` is local to
Cargo option parsing. `test_runner_phases.py` sequences ordinary tests,
doctests, and nested targets; its fail-fast loop serves only ordinary package
and registered nested-target phases, while filter helpers serve the ordinary
and compile-only Cargo commands. `test_runner_nested.py` owns the JSON build
and direct launch for registered nested-Cargo targets. Its `run_nested_target`
entry point is called only by the phase orchestrator. These records and module
interfaces have no application call sites.

### 2.3. Supported test orchestration

Use `make test` for the supported test path. Its default `TEST_FLAGS` are
`--all-targets --all-features`; set `TEST_FLAGS` to choose another supported
feature or target selection. The Make target forwards `RUST_FLAGS` as
`RUSTFLAGS` (defaulting to `-D warnings`) and forwards `BUILD_JOBS` to Cargo.
The runner invokes Python through `uv run --no-project --python 3.14`.

The runner executes ordinary Cargo test phases first. It separately builds
registered trybuild targets (`cli_feature_gating` and `compile_contract`) with
Cargo's `--no-run` mode, waits for that Cargo process to exit, then executes
the exact harness artefact. This keeps nested-Cargo work outside the lifetime
of the parent build process, including the no-default-features CLI boundary
test. Doctests remain a separate phase, and empty phases are reported as
skipped.

`make test` runs the runner twice unless `TEST_FLAGS` narrows the selection.
The first call (`WARM_FLAGS` in the Makefile) selects only the registered
trybuild targets the full pass reaches, with the pass's own build flags
(`RUST_FLAGS`, `BUILD_JOBS` and the features and other options of `TEST_FLAGS`,
without its target selectors), so the trybuild build trees under
`target/tests/trybuild` are filled before the full run. Selectors combine as
the runner combines them: a broad selector (`--all-targets`, `--tests`) reaches
both harnesses whatever sits beside it; otherwise a named `--test NAME` or
`--test=NAME` reaches what it names (a name with a glob character, `*`, `?` or
`[`, may match either harness, so both are warmed; a name that matches neither
has no warm-up); otherwise a narrow selector (`--doc`, `--lib`, `--bin(s)`,
`--example(s)`, `--bench(es)`) reaches neither, so the run is once, as asked,
with no warm-up; a feature-only selection such as `--features internal` reaches
both. Arguments after a `--` are for the test binary and are never read as
selectors or forwarded to the warm-up. Each runner call has its own
`--timeout`, so the cold build of those trees is not charged to the full run's
deadline. The warm-up is preparation only: if it fails, the full run still
follows and reports the failure itself, so `--no-fail-fast` keeps its meaning.
Keep the two calls' flags in step. The UI tests need the provisioned exact MSRV
toolchain and refuse a workspace rustc wrapper, so unset
`RUSTC_WORKSPACE_WRAPPER` when running them locally.

The two UI verification consumers, `compile_contract` and `cli_feature_gating`,
share only the synchronous boundary in
`tests/test_utils/ui_verification/mod.rs`. This helper owns compiler selection
and verification flags; it must not become a general environment or process
API. Its private option-specific parser helpers are used only within this
boundary to preserve argument consumption order and reject unknown values.
`flags.rs` owns `FlagToken`, which validates literal syntax when each caller
option or split value is consumed; compact suffixes inherit that validation. Its
`CompactOption` enum names the finite compact-option grammar, keeping prefix
recognition separate from value policy. Only the verification flag parser may
construct or consume these types; they must not become general CLI parsers or
bypass first-error ordering by validating all tokens in advance. Its private
profile-key predicate belongs only to the same environment boundary; it
recognizes Cargo's exact profile prefix and backend suffix. Callers register
fixtures inside its closure and pass their own
`concat!(module_path!(), "::name")`; the helper re-executes that test alone in
a child copy of the test binary, started with `Command::env`, and the child
constructs and drops `trybuild::TestCases`. The parent's environment is never
changed. The private fixed-executable constructor and injected-reader builder in
`scope_tests.rs` serve only the sibling UI scope and boundary contracts; they
must not resolve tooling or absorb assertions. The private `run_registration`
composition seam is used by the child path of `run_cases` and the lifecycle
contract only; its factory, registration callback and explicit destruction must
run in that order.

The boundary creates one `mockable::DefaultEnv` reader per synchronous run, and
passes it by reference to its private routing and flag helpers. Fixed-key reads
use `Env::raw`, preserving the distinction between a missing variable, a
Unicode value, and a non-Unicode native value, including its payload; flag
handling retains its existing named-error behaviour for the last case. The
private `has_workspace_wrapper` query applies only the policy for
`RUSTC_WORKSPACE_WRAPPER` and is used by this boundary and its sibling policy
tests. It is not a general environment adapter. Policy tests inject a mock
reader instead of changing the process environment. These helpers follow the
ownership limits for shared test utilities in
[section 8.2.4](#824-shared-integration-test-utilities). Profile-backend
rejection still enumerates the process variables, passed in as an iterator; the
fixed-key reader does not replace that separate requirement.

UI children use the package minimum supported Rust version (MSRV), currently
1.89, and LLVM, even when the parent harness uses a development nightly. The
root toolchain file pins a dated nightly for ordinary setup, including CI,
coverage and audit, so the minimum is a separate install: run
`rustup toolchain install 1.89.0` before running either consumer. The private
UI boundary converts a two-part `Cargo.toml` MSRV to its minimum patch (`1.89`
becomes `1.89.0`); an explicit patch stays unchanged. It does not select the
caller's toolchain or the latest installed patch. The same exact selector
drives Rustup executable resolution, Cargo validation, and nested
`RUSTUP_TOOLCHAIN`, avoiding tracking-channel refreshes when the toolchain is
already installed. This conversion belongs only to the two UI consumers and
must not become a general toolchain-selection API. The boundary resolves Cargo
and rustc through Rustup and explicitly replaces the parent's `CARGO`, `RUSTC`
and `RUSTUP_TOOLCHAIN` selections. Unit-separated encoded flags override
Cargo's ambient configuration, retaining trybuild's diagnostic flags. Only the
known development acceleration flags and warning policy are removed; compatible
coverage instrumentation, coverage configuration and path remapping are
retained. Unknown or unstable flag forms fail with an actionable error.

The coverage wrapper, its private context, admission wrapper and
`LLVM_PROFILE_FILE` remain unchanged. The boundary also supports the known
legacy non-wrapper LLVM coverage flags. It rejects non-LLVM profile backend
overrides rather than silently accepting a conflicting route. An injected
workspace compiler wrapper is refused until its compiler-selection topology is
qualified; the existing coverage and admission wrapper chain is preserved.
Authored UI fixtures and diagnostic expectations are byte-exact; toolchain
migration must not regenerate them to conceal a routing regression.

Default and plural target selection respects each target's `required-features`
against the package defaults and requested feature flags. Explicitly named
targets retain Cargo's own missing-feature error. Feature resolution is private
to the runner's target-selection module and does not change dependency feature
resolution.

Within that traversal, the private package-local activation filter is scoped to
`_enabled_features`; it ignores `dep:` and slash-qualified dependency
activations. Defaults and explicitly requested package features enter the
enabled set through their existing paths.

In `test_runner_cargo.py`, `_artefact_target_and_profile` is shared only by
test-artefact selection and binary environment restoration; each caller keeps
its own policy checks. `_set_executable_profile_environment` is called only by
`create_test_runtime_environment`, after binary registration and before
dynamic-library path reconstruction. That function reconstructs environment
values without filesystem mutation; `run_nested_target` explicitly calls
`ensure_test_runtime_tmpdir` before launching the nested harness.

In `report_sccache_errors.py`, `_preceding_line_start` is private to
`_line_window` and owns only its backward offset scan, including the
start-of-text boundary guard. Keep it out of diagnostic selection and
sanitization logic.

Explicit singular target selectors retain feature-gated matches so Cargo can
report its normal error. A private selector helper applies that exception only
within `_unique_selected_targets`; plural category selectors continue to filter
against enabled features.

Each runner call has one bounded deadline, so a `make test` that runs the
trybuild warm-up first can take up to twice the value, each call against its
own budget. Set `TEST_TIMEOUT` as a Make variable, or `PODBOT_TEST_TIMEOUT` in
the environment; the default is 1800 seconds. The cold trybuild build measured
in this repository's CI is far below it (the warm-up call took about 454 s). A
timeout exits with status 124. An interrupt exits with 128 plus the signal
number. Periodic and terminal diagnostics include the command, process ancestry
and elapsed time, toolchain details, and recognized Cargo cache or target-lock
owners and waiters. On timeout or interruption the runner cleans up and reaps
only its owned process tree. Read the report before retrying; it distinguishes
an owned parent/descendant lock cycle from ordinary external contention where
the platform exposes the lock data. Let unrelated Cargo work finish before
retrying. Do not delete Cargo lock files, use a separate `CARGO_HOME`, or
terminate unrelated processes. These diagnostics describe the observed process
and lock state; they do not establish a Cargo-internal cause.

Use
`uv run --no-project --python 3.14 python scripts/test_runner.py
--supervise --timeout 180 -- <command>`
for a bounded investigation of a legacy command that needs the same
process-tree cleanup and lock diagnostics. This mode runs the supplied command
directly; it does not split Cargo test phases. See
[the issue 188 investigation](cargo-package-cache-investigation.md) for the
bounded Rust 1.88 attempt and its limitations.

CI runs `cargo fetch --locked` as its own step after the lint steps and before
the `make test` steps. Its purpose is to prepare every locked dependency for
the tests that start their own nested Cargo. A nested Cargo that resolves cold
can wait on another repository's build for the package-cache lock, so the fetch
moves every download into one step with no test waiting. It needs a valid,
committed `Cargo.lock` and network access to any dependency the runner has not
cached. `make test` does not fetch: the runner honours `--offline` and
`--frozen` in `TEST_FLAGS`, and a bare fetch before it would ignore both. The
fetch sits outside `TEST_TIMEOUT` and is bounded by the CI job's own time
limit. The estate lint rule `nested-cargo-offline-tests` checks the step.

### 2.4. Coverage action boundary

The pull-request coverage step uses shared-actions
[`generate-coverage`](https://github.com/leynos/shared-actions/tree/main/.github/actions/generate-coverage)
at the full commit SHA the workflow names, which Dependabot moves. The
workflow supplies `features: internal` and `use-cargo-nextest: 'false'`; the
action's Rust runner invokes `cargo llvm-cov`. `all-targets` defaults to false;
enabling it adds benches, examples, and every test target. The `doctests` input
also defaults to false and runs `cargo test --doc --workspace` when enabled.
Neither input is set by the workflow, so the current selection does not include
every test target or the registered `compile_contract` target. The action
remains outside the repository test runner, and its current selection does not
run the nested compile-contract tests.

The workflow sets `RUN_RUST_CARGO_WAIT_TIMEOUT` to 1800 seconds. The action's
watchdog terminates the Cargo process it started; its implementation does not
provide the repository runner's process-tree supervision. Reassess this
boundary if the action's target selection broadens. The sources are
[`action.yml`](https://github.com/leynos/shared-actions/blob/main/.github/actions/generate-coverage/action.yml),
[`scripts/run_rust.py`](https://github.com/leynos/shared-actions/blob/main/.github/actions/generate-coverage/scripts/run_rust.py),
and
[`scripts/_cargo_runner.py`](https://github.com/leynos/shared-actions/blob/main/.github/actions/generate-coverage/scripts/_cargo_runner.py).

The sccache diagnostic contract tests keep their cache-job parsing helper local
to `test_sccache_diagnostic_contracts.py`. Only the paired setup and diagnostic
contracts call it; it parses a selected workflow and returns its coverage job
steps, rather than acting as a general workflow test helper.

### 2.5. Development build standard

`.cargo/config.toml` holds the estate's development build defaults, so a bare
`cargo build` gets them. The `mold` linker is the default on Linux, in a
Linux-only target table; `mold` must be on `PATH` (CI installs it through
`install-mold` on `setup-rust`). The repository pins the dated nightly in
`rust-toolchain.toml`, so the parallel `rustc` frontend (`-Zthreads=8`) applies
beside the linker, and `[unstable] embed-metadata = false` is set.

Assigning `RUSTFLAGS` replaces every `rustflags` source in the configuration, so
`make test` and `make typecheck` add both flags through `STANDARD_RUSTFLAGS`.
Coverage builds take the platform linker. The Whitaker route takes no
repository development flags.

`scripts/tests/make_dry_run.py` owns `dry_run_recipe`, the one helper that
dry-runs a Make gate target (`make --dry-run`) and normalizes its output.
`test_command_contracts.py` calls it for the `make test` runner contract and
`test_build_standard_contracts.py` calls it for the host-controlled `make test`
and `make typecheck` contracts. A contract module that needs to read what
another gate target would run should reuse it rather than spawn `make` itself,
so the normalization stays in one place.

#### 2.5.1. Cranelift

Exception: Cranelift is not the development-profile backend. Measured on
`nightly-2026-11-13` on 2026-11-13, with the whole suite run under Cranelift
(`make test` with the backend selected through the environment): the `podbot`
lib test binary aborts with "fatal runtime error: failed to initiate panic,
error 5, aborting", because a panic under Cranelift cannot unwind. The panic is
a genuine `resume_unwind` in `src/engine/connection/exec/runtime_helpers.rs`,
so the suite stops there. The same run showed no build-time benefit that would
justify the exception's removal (all measures within -7% to +6%, inside noise
under load). Revisit if Cranelift gains panic unwinding or that helper stops
unwinding, and re-measure the whole suite then. The release is not affected: no
release workflow builds this repository.

### 2.6. Dependabot updates

The GitHub Actions entry in `.github/dependabot.yml` covers the repository root
and tracked local composite actions through `/.github/actions/*`. It groups
`leynos/shared-actions*` references separately, then groups other GitHub
Actions updates for minor and patch releases. It opens at most five pull
requests, applies the `dependencies` and `github-actions` labels, checks daily,
and uses a seven-day default cooldown. Keep this file as the source of truth
when changing the update scope or cadence.

### 2.7. CI runner telemetry

The `build-test` job starts `ci-telemetry-start` after checkout and ends with
`ci-telemetry-finish`. Between them a sampler records cores in use, peak
memory, free disk and compiler-cache statistics. The finish step prints one
`DF12_CI_TELEMETRY` line, which is the evidence for choosing the runner size.
Both steps carry `continue-on-error`, so a measurement cannot fail the required
check. Keep the finish step last, so that it sees the whole job.

## 3. Repository layout (exec subsystem)

The exec subsystem lives under `src/engine/connection/exec/` and implements
container command execution across three modes.

```plaintext
src/engine/connection/exec/
+-- mod.rs               # Dispatch, ExecRequest/ExecResult types,
|                        #   ContainerExecClient trait, ExecMode enum,
|                        #   PROTOCOL_OUTPUT_CAPACITY constant
+-- cancel.rs            # CancelToken and cancellation-aware exec_with_cancel
+-- protocol.rs          # Protocol proxy loops, stdin forwarding,
|                        #   Stdout Purity Contract, STDIN_BUFFER_CAPACITY,
|                        #   STDIN_SETTLE_TIMEOUT, ProtocolProxyIo
+-- acp_mask.rs          # Pure ACP initialize-frame masking decisions;
|                        #   removes blocked terminal/fs clientCapabilities
|                        #   and returns bytes plus outcome without logging
|                        #   or metrics
+-- acp_helpers.rs       # Bounded first-frame reader and forwarding entry
|                        #   points; emits container-scoped DEBUG
|                        #   diagnostics and the acp_initial_frame span for
|                        #   frames read from host stdin
+-- acp_metrics.rs       # Bounded per-decision counters for ACP
|                        #   initial-frame masking outcomes
+-- acp_policy.rs        # Pure ACP runtime policy; method-family matching,
|                        #   denylist decisions, and synthesized JSON-RPC
|                        #   blocked-method error payload construction
+-- acp_frame.rs         # Newline-delimited ACP output assembler; preserves
|                        #   permitted frames byte-identically, applies the
|                        #   runtime policy per completed frame, and enters
|                        #   raw fallback on MAX_RUNTIME_FRAME_BYTES overflow
+-- acp_runtime.rs       # Runtime enforcement adapter and container-stdin
|                        #   sink; owns bounded WriteCmd mpsc plumbing,
|                        #   synthesized denial responses, and tracing
|                        #   diagnostics for denials and fallback events
+-- attached.rs          # Attached-mode session, terminal resize,
|                        #   SIGWINCH handling, stdin echo forwarding
+-- terminal.rs          # Terminal size detection (stty), resize helpers,
|                        #   TerminalSizeProvider trait
+-- helpers.rs           # Shared exec-option builders and validation
|                        #   helpers (build_create_exec_options,
|                        #   build_start_exec_options, validate_command,
|                        #   validate_required_field, error mappers)
+-- host_io.rs           # Host-stdio boundary helpers; default_host_stdin
|                        #   returns tokio::io::stdin() in production and
|                        #   tokio::io::empty() in tests. The
|                        #   PODBOT_DISABLE_STDIN_FORWARDING_FOR_TESTS
|                        #   override is resolved once by session options
|                        #   at the engine composition boundary
+-- session.rs           # ExecSessionOptions struct and
|                        #   protocol_session_options helper; controls
|                        #   per-call session knobs (stdin forwarding
|                        #   disable seam for tests via
|                        #   with_protocol_stdin_forwarding_disabled(bool);
|                        #   from_composition() resolves the integration
|                        #   override once; ACP enforcement policy selection
|                        #   via with_capability_policy(CapabilityPolicy))
+-- runtime_helpers.rs   # Blocking runtime helpers for synchronous exec
|                        #   wrappers; block_on_runtime drives the supplied
|                        #   handle directly outside a runtime, uses
|                        #   block_in_place only when both caller and handle
|                        #   are multi-thread, and otherwise polls on a fresh
|                        #   current-thread runtime on a scoped thread; that
|                        #   runtime shuts down in the background so an
|                        #   abandoned blocking stdout write cannot hold the
|                        #   caller; exec_failed constructs
|                        #   ContainerError::ExecFailed with container ID
|                        #   and message
+-- tests.rs             # Test module root
+-- tests/
    +-- protocol_proxy_bdd.rs         # BDD Gherkin scenarios
    +-- proxy_helpers/
    |   +-- mod.rs                    # Test helper root
    |   +-- lifecycle_purity.rs       # Stdout purity regression tests
    |   +-- forwarding.rs            # stdin/stdout forwarding tests
    |   +-- routing.rs               # Output routing (StdOut/StdErr/StdIn)
    |   +-- error_mapping.rs         # Error propagation tests
    |   +-- validation_tests.rs      # Request validation tests
    +-- detached_helpers.rs          # Detached mode test helpers
    +-- lifecycle_helpers.rs         # Shared lifecycle fixtures
    +-- protocol_helpers.rs          # Protocol-specific test helpers
    +-- protocol_acp_tests.rs         # Unit and shared BDD fixture helpers
    |                                 #   for ACP capability masking;
    |                                 #   RecordingInputWriter, frame
    |                                 #   builders, run_forwarding harness,
    |                                 #   and pub(super) BDD fixtures
    +-- protocol_acp_bdd_tests.rs     # rstest-bdd BDD scenarios for ACP
    |                                 #   capability masking (masked
    |                                 #   initialize, malformed pass-through,
    |                                 #   unblocked pass-through, default-
    |                                 #   options pass-through)
    +-- protocol_acp_forwarding_tests.rs  # Forwarding path tests: rewrite
                                          #   enabled/disabled flag, oversized
                                          #   frame timeout safety
    +-- protocol_acp_mask_decision_tests.rs  # Pure mask decision outcome and
    |                                        #   no-observability-side-effect
    |                                        #   tests
    +-- protocol_acp_observability_tests.rs  # Scoped tracing and metrics
    |                                        #   contract tests for initial-
    |                                        #   frame masking decisions and
    |                                        #   both async entry-point spans
    +-- protocol_acp_property_tests.rs       # proptest boundary, outcome,
    |                                        #   remainder, and chunk-splitting
    |                                        #   invariants
    +-- protocol_acp_serialization_observability_tests.rs  # Injected
    |                                                      #   serializer
    |                                                      #   failure
    |                                                      #   coverage at
    |                                                      #   both forwarding
    |                                                      #   boundaries
    +-- protocol_acp_session_observability_tests.rs  # Session-level wiring
                                                     #   container-id capture
                                                     #   tests for both routes
```

### 3.1. Execution modes

| Mode     | Enum variant         | TTY         | Streams   | Resize | Use case                                          |
| -------- | -------------------- | ----------- | --------- | ------ | ------------------------------------------------- |
| Attached | `ExecMode::Attached` | Conditional | Forwarded | Yes    | Interactive terminal sessions (`podbot exec`)     |
| Detached | `ExecMode::Detached` | No          | None      | No     | Fire-and-forget commands (`podbot exec --detach`) |
| Protocol | `ExecMode::Protocol` | No          | Forwarded | No     | Byte-preserving proxy (`podbot host`)             |

_Table 2: Execution modes and their behavioural properties._

Attached mode enables TTY only when both local stdin and stdout are terminals.
Protocol mode permanently disables TTY, so the byte stream is not corrupted by
terminal framing.

### 3.2. Key types

- **`ExecRequest`**: validated parameters for an exec session (container
  identifier (ID), command, environment, mode, TTY flag).
- **`ExecResult`**: outcome carrying the daemon-assigned exec ID and exit
  code.
- **`ContainerExecClient`**: trait abstracting Bollard exec Application
  Programming Interface (API) calls for unit testability.
- **`ProtocolProxyIo<HostStdin, HostStdout, HostStderr>`**: generic
  host-IO bundle injected into the protocol proxy for testing.
- **`ExecContext`**: stable public embedding handle created via
  `ExecContext::connect(config, runtime_handle)`; caches the resolved engine
  connector so embedders can issue repeated `ExecContext::exec(&request)` calls
  without reconnecting on each invocation. Lives in `src/api/exec.rs`.
- **`ExecSessionOptions`**: internal (crate-visible) knob struct used by test
  harnesses to disable protocol stdin forwarding without modifying production
  code paths. Constructed via `ExecSessionOptions::new()` and configured with
  `with_protocol_stdin_forwarding_disabled(bool)`. Lives in
  `src/engine/connection/exec/session.rs`.

The `host_io::stdin_forwarding_disabled_with_env` query reads
`PODBOT_DISABLE_STDIN_FORWARDING_FOR_TESTS` through the existing
`mockable::Env` dependency. `ExecSessionOptions::from_composition` supplies
`DefaultEnv` once, when `EngineConnector::exec_async` builds its session
options, and carries the resulting boolean through the attached and protocol
options; the host-IO helpers and the protocol settle path consume only that
explicit policy and never read the environment. Only the exact ASCII value `1`
disables forwarding; an absent key, a non-Unicode value, or any other value
keeps it enabled. Unit-test builds resolve no override and retain the empty
default reader.

This environment seam belongs only at the engine composition boundary that
resolves the session options. Reuse the existing `Env` dependency there; do not
introduce a generic engine-wide environment adapter or add callers without
review. Lossless native `OsString` adapters remain a separate
[Concordat #157](https://github.com/leynos/concordat/issues/157) concern; this
seam does not waive that requirement.

Production-path stdin regressions belong to the existing interactive-exec BDD
test root and its private `stdin_forwarding` helper. Each attached or protocol
case runs the same test executable as a child with the forwarding flag set to
`1` or `0`; `Command.env` selects the child case and supplies the flag without
mutating the parent process environment. The child receives piped marker input
and end-of-file, then calls the non-test `EngineConnector::exec_async` path
with the existing mocked daemon and captured input. Enabled forwarding must
deliver the marker before the handshake completes; disabled forwarding must
complete without waiting for it. Bound the child from the parent and fail if
the selected case is ignored or runs zero tests. Keep this harness private to
interactive-exec regressions, reusing its mock scaffolding and the existing
`Env` boundary; do not add a production engine hook, public API, or runner.

In-process integration tests never set that variable. Tests must not read or
change the process-wide environment or working directory, because shared state
forces the runner to serialize them; `clippy.toml` disallows `std::env::var`,
`var_os`, `vars`, `vars_os`, `set_var`, `remove_var`, `set_current_dir` and
`temp_env`'s entry points, and a site that cannot yet migrate carries a reasoned
`#[expect(clippy::disallowed_methods, reason = "...")]`. `mockable::Env` is
the injected reader; a harness that legitimately needs the host's own
variables, such as the sandbox end-to-end composition root, passes
`DefaultEnv`. The subprocess parent/child markers can only travel through
`Command::env` because libtest rejects unknown arguments; each child checks its
marker through that same injected `DefaultEnv` reader.

The one sanctioned `#[expect(clippy::disallowed_methods)]` site is
`tests/test_utils/ui_verification/mod.rs::ambient_environment`. The UI route
guard must reject unsupported profile backends across the complete inherited
environment, including non-Unicode entries that `mockable::Env` cannot
represent, so that boundary reads a lossless native `vars_os` snapshot
directly. Do not reuse it as a general environment source.

Mocked-daemon tests that must not read the harness's stdin call the hidden,
`internal`-feature `EngineConnector::exec_without_host_stdin` (through
`exec_with_client_for_tests`), which selects an empty host reader through the
private exec-session options. Configuration tests inject a `mockable::Env`. The
UI verification harness runs trybuild in a child copy of the test binary
started with `Command::env`, because trybuild reads the inherited environment.
The sandbox end-to-end helpers no longer mutate the process environment:
`testcontainers` still has no public client-injection seam, so each scenario
re-runs its own libtest case in a child process whose `DOCKER_HOST` is supplied
with `Command::env`. The feature's selector step names the libtest case, the
parent skips via the `@allow_skipped` feature tag, and the child runs only that
selected test with the inherited variable. The parent accepts the run only when
the exact selected test line, a clean one-test summary, and the completion
marker are present.

For screen readers: The following class diagram summarizes the stable exec
Application Programming Interface (API) request and outcome types, the cached
`ExecContext` embedding handle, and the internal test seam used to drive exec
through an injected engine client.

```mermaid
classDiagram
    direction LR

    class ExecMode {
        <<enumeration>>
        +Attached
        +Detached
        +Protocol
    }

    class ExecRequest {
        String container
        Vec~String~ command
        ExecMode mode
        bool tty
        +new(container, command) Result~ExecRequest, PodbotError~
        +with_mode(mode) ExecRequest
        +with_tty(tty) ExecRequest
    }

    class ExecContext {
        +connect(config, runtime_handle) Result~ExecContext, PodbotError~
        +exec(request) Result~CommandOutcome, PodbotError~
    }

    class ExecApi {
        +exec(config, request) Result~CommandOutcome, PodbotError~
        ~exec_with_client(connector, runtime_handle, request) Result~CommandOutcome, PodbotError~
        -create_runtime() Result~tokio::runtime::Runtime, PodbotError~
    }

    class AppConfig {
        +Option~String~ engine_socket
        +GitHubConfig github
    }

    class GitHubConfig {
        +Option~u64~ app_id
        +Option~u64~ installation_id
        +Option~Utf8PathBuf~ private_key_path
        +validate() Result~(), PodbotError~
    }

    class CommandOutcome {
        <<enumeration>>
        +Success
        +CommandExit
        +code i64
    }

    class PodbotError

    class ContainerExecClient {
        <<interface>>
    }

    class EngineConnector

    ExecRequest --> ExecMode : uses
    ExecContext ..> ExecRequest : executes
    ExecContext ..> ContainerExecClient : delegates through
    ExecApi ..> ExecRequest : parameter
    ExecApi ..> ExecContext : constructs
    ExecApi ..> AppConfig : parameter
    ExecApi ..> CommandOutcome : result
    ExecApi ..> PodbotError : error
    ExecApi ..> ContainerExecClient : internal test seam
    AppConfig --> GitHubConfig : contains
    EngineConnector ..> ContainerExecClient : drives
```

_Figure 1: Stable exec API types and the internal test seam for injected engine
clients._

## 4. Stdout purity contract

The protocol proxy must never write bytes to host stdout that did not originate
from container stdout or console output. The authoritative definition lives in
the module-level doc comment of `src/engine/connection/exec/protocol.rs`.

The contract requires:

- No banners, progress indicators, or status messages on stdout.
- No diagnostic output or error messages on stdout (route to stderr).
- No echoed stdin bytes (`LogOutput::StdIn` is silently dropped).
- No framing, escaping, or encoding of the byte stream.

### 4.1. Enforcement by construction

The function `run_protocol_session_with_io_async` accepts injected host-IO
handles via `ProtocolProxyIo` and only writes to host stdout in
`handle_log_output_chunk` for `LogOutput::StdOut` and `LogOutput::Console`
messages. All other code paths route to stderr or return errors without
touching stdout.

### 4.2. Enforcement by test

The `tests/proxy_helpers/lifecycle_purity.rs` module contains regression tests
covering:

- Startup purity (no bytes before proxied data).
- Steady-state purity with mixed stream types.
- Shutdown purity (no bytes after proxied data).
- Error-path purity (no stdout contamination on daemon stream failure).
- Stdin echo suppression (`LogOutput::StdIn` records are not forwarded).
- Zero stdout bytes when the daemon produces no stdout output.

These tests use `RecordingWriter` test doubles to capture bytes written to each
stream and assert that only expected content appears on stdout.

### 4.3. Contrast with attached mode

Attached mode intentionally echoes `LogOutput::StdIn` records to stdout for
interactive terminal feedback. Protocol mode must not do this because
stdio-framed servers would misinterpret echoed input bytes as protocol output.

## 5. Bounded buffering

Protocol-mode exec sessions use explicitly bounded buffers so backpressure
remains visible to the hosted server. All buffer sizes are set to 64 KiB
(65,536 bytes).

### 5.1. Constants

| Constant                   | Location      | Value    | Purpose                                                   |
| -------------------------- | ------------- | -------- | --------------------------------------------------------- |
| `STDIN_BUFFER_CAPACITY`    | `protocol.rs` | 65,536 B | `BufReader` capacity for host stdin reads                 |
| `PROTOCOL_OUTPUT_CAPACITY` | `mod.rs`      | 65,536 B | Bollard `output_capacity` per `LogOutput` chunk           |
| `STDIN_SETTLE_TIMEOUT`     | `protocol.rs` | 50 ms    | Grace period before aborting stdin forwarding at shutdown |

_Table 3: Bounded buffering constants for protocol-mode exec sessions._

The 64 KiB size aligns with common JSON Remote Procedure Call (JSON-RPC) frame
buffers and typical operating system (OS) pipe buffer defaults.

### 5.2. Stdin forwarding path

Host stdin is wrapped in a `BufReader` with `STDIN_BUFFER_CAPACITY` before
being copied to the container stdin writer via `tokio::io::copy`. This bounds
the maximum memory consumed per read cycle and provides backpressure by
limiting how many bytes can be in flight between host stdin reads and container
input writes.

The container stdin writer receives unbuffered writes from the copy operation.
Each write is followed by an explicit flush on the container input stream after
the copy completes, plus a shutdown call to signal end-of-input.

### 5.3. Output forwarding path

Bollard's `output_capacity` is set to `PROTOCOL_OUTPUT_CAPACITY` for
protocol-mode sessions via `build_start_exec_options`. This controls the
maximum bytes per `LogOutput` chunk delivered by the daemon, reducing per-chunk
overhead for large protocol messages.

Each output chunk is forwarded with `write_all()` followed by `flush()`. If the
host stdout writer blocks on flush, the output loop yields, the Bollard stream
stops being polled, and backpressure propagates to the container.

Non-protocol modes (attached and detached) leave `output_capacity` as `None`,
using Bollard's default 8 KiB chunk size.

### 5.4. Backpressure chain

For screen readers: The following diagram shows how backpressure propagates
from the host stdout consumer back to the container process.

```mermaid
flowchart LR
    A["Container process stdout"] -->|"LogOutput chunk<br/>(max 64 KiB)"| B["Bollard stream"]
    B -->|"write_all + flush"| C["Host stdout writer"]
    C -->|"blocks on flush"| D["Output loop yields"]
    D -->|"stream not polled"| B
```

_Figure 2: Backpressure propagation from host stdout to container._

## 6. Stdin forwarding lifecycle

Protocol-mode stdin forwarding runs as a spawned Tokio task
(`spawn_stdin_forwarding_task`). The lifecycle is:

1. Task reads from host stdin via `BufReader` and copies to container
   input.
2. On host stdin end-of-file (EOF), the copy completes, the task
   flushes and shuts down the container input writer.
3. If the container output stream completes while host stdin is still
   open, the output loop finishes first.
4. `settle_stdin_forwarding_task` waits up to `STDIN_SETTLE_TIMEOUT`
   (50 ms) for the stdin task to complete.
5. If the timeout expires, the task is aborted via
   `abort_stdin_forwarding_task` and an `ExecFailed` error is returned.
6. If the task completes within the timeout, its result is classified:
   `Ok(Ok(()))` is success, `Ok(Err(_))` is an IO forwarding failure, and
   `Err(cancelled)` is treated as success (expected during abort).

## 7. Adding a new exec mode

When adding a new execution mode:

1. Add the variant to `ExecMode` in `mod.rs`.
2. Update `is_attached()` and `is_protocol()` predicates as needed.
3. Add a match arm in `exec_async_with_terminal_size_provider`.
4. Decide whether `build_start_exec_options` should set
   `output_capacity` for the new mode.
5. Add tests covering the new mode's stream routing, buffering, and
   TTY behaviour.
6. Update `podbot-design.md` and this guide.

## 8. Testing conventions

### 8.1. Test organization

- Unit tests live in `tests.rs` submodules colocated with production
  code.
- Behaviour-Driven Development (BDD) scenarios use Gherkin-style naming
  in `protocol_proxy_bdd.rs`.
- Shared fixtures and helpers are grouped with their owning test domain.
  Reusable integration-test utilities live under `tests/test_utils/` and
  `tests/test_support/`.

### 8.2. Test doubles

- `RecordingWriter`: captures bytes written to a stream for assertion.
- `ProtocolProxyIo::new(stdin, stdout, stderr)`: injects host-IO
  handles so tests can supply in-memory readers and writers.
- `run_session_with_options(container_id, options, host_stdin_bytes, output_frame)`:
  shared ACP session harness that takes `ExecSessionOptions`, converts them
  through the production `protocol_session_options` seam, and drives the
  session through `run_protocol_session_with_io_async`. It returns
  `io::Result<CapturedSessionIo>`, where `CapturedSessionIo` contains the
  captured host-stdout and container-stdin bytes. An empty `output_frame`
  supplies no daemon output. Setup and session failures are propagated as
  `io::Error` values.
- `run_policy_session(container_id, policy, host_stdin_bytes, output_frame)`:
  shared ACP policy-session harness for protocol tests. It delegates to
  `run_session_with_options` with `CapabilityPolicy`-only `ExecSessionOptions`.
  It returns `io::Result<CapturedSessionIo>`, where `CapturedSessionIo`
  contains the captured host-stdout and container-stdin bytes. Setup and
  session failures are propagated as `io::Error` values.
- `run_session`: runs one protocol session with the runtime, stdin bytes,
  output stream, container input, and stdout and stderr writers. It returns
  `io::Result<SessionOutcome>`. The outer `io::Error` reports harness setup or
  protocol-request construction failure; `SessionOutcome` remains the inner
  session result.
- `run_routing_session(runtime, output)`: routing-test wrapper around
  `run_session` that returns
  `io::Result<(SessionOutcome, Arc<Mutex<Vec<u8>>>, Arc<Mutex<Vec<u8>>>)>` for
  the session outcome and captured stdout and stderr bytes.
- `run_lifecycle_session(runtime, stdin_bytes, output)`: convenience wrapper
  around `run_session` for protocol-proxy lifecycle tests that only inspect
  stdout. It borrows a `Runtime` whose fixture verdict the test body owns, and
  returns `io::Result<(SessionOutcome, Arc<Mutex<Vec<u8>>>)>` for the session
  outcome and captured stdout bytes. The outer `io::Error` reports harness
  setup or protocol-request construction failure, kept apart from the session
  result so a broken arrangement cannot pose as an expected session failure.
- `ContainerExecClient` mock implementations for unit testing without a
  live daemon.

#### 8.2.1. Agentic Control Protocol (ACP) initialization rewrite contract

When protocol tests wrap `run_session` with `RecordingWriter` handles, they
must preserve the Agentic Control Protocol (ACP) initialization rewrite
contract: inspect only the first newline-delimited frame, rewrite only ACP
`initialize` requests whose `params.clientCapabilities` contain blocked
`terminal` and/or `fs` entries, and remove those capability families before the
frame reaches the container. If masking leaves `params.clientCapabilities` (or
`clientCapabilities`) empty, drop the entire `clientCapabilities` object.
Preserve the original line endings, and let malformed or non-ACP frames pass
through unchanged.

Private initial-frame diagnostics remain scoped to `acp_helpers.rs`:
`log_frame_deserialization_failure`, `log_unmaskable_frame`, and
`log_frame_serialization_failure` record, respectively, the existing DEBUG
messages “ACP frame JSON deserialization failed; forwarding unchanged”, “ACP
frame is not a maskable initialize request; forwarding unchanged”, and “ACP
frame JSON serialization failed after masking; forwarding unchanged”. Every
initial-frame debug event also carries a `container_id = %container_id`
structured field threaded from the protocol session through both stdin
forwarding routes. Only the deserialization and serialization events carry
`error = %error`; no event logs frame payloads.

The pure masking functions in `acp_mask.rs`, `mask_acp_initialize_frame` and
`mask_acp_initialize_frame_with_serializer`, return a `MaskDecision` containing
the bytes to forward, the `InitialFrameOutcome`, and any parsing or
serialization failure detail. They do not emit logs or metrics, and neither
takes `container_id`: the logging helpers alone accept the identifier.
`read_and_mask_initial_acp_frame` is the reader boundary that converts the pure
decision into diagnostics through those logging helpers and returns the
decision to its forwarding caller. The deserialization and unmaskable
diagnostics are exercised through `read_and_mask_initial_acp_frame` under
`#[tracing_test::traced_test]`, which installs one process-global subscriber
before any callsite initializes so parallel tests cannot race the
callsite-interest cache. The serialization failure path is exercised through
the narrow serializer seams: the pure masker accepts a serializer through
`mask_acp_initialize_frame_with_serializer`, and the forwarding boundaries
expose `forward_initial_acp_frame_with_serializer` and
`send_masked_initialize_frame_with_serializer` so tests can inject
`serde_json::Error::io(...)` while still exercising the span, diagnostic, and
counter. Production passes `serde_json::to_vec`. On each failure branch, the
decision retains the original bytes unchanged, including whitespace and line
endings, so a serialization failure never forwards partial rewritten bytes.
These helpers belong to this initial-frame masker, not general JSON or logging
interfaces.

##### ACP initialization observability contract

Each inspected first frame produces exactly one decision counter increment. The
counter is named `podbot.acp.initialize_frames.total` and carries two
low-cardinality labels: `operation = "acp_initialize"` and `outcome`. The
recording helper lives in `acp_metrics.rs`, which never installs a recorder and
never labels metrics with `container_id` or error text. Outcome recording
happens at each forwarding boundary: `forward_initial_acp_frame_async` and
`send_masked_initialize_frame` accept an explicit `OutcomeRecorder` callback,
invoke it once with the decision outcome, and receive
`acp_metrics::record_initial_frame_outcome` in production. That helper is the
only place that calls `metrics::counter!`; the shared reader emits diagnostics
without counting, so the direct-writer route
(`forward_host_stdin_to_exec_async`) and the channel route
(`forward_host_stdin_to_channel`) produce identical outcomes.

| Outcome label            | Decision recorded                                             |
| ------------------------ | ------------------------------------------------------------- |
| `masked`                 | A maskable initialize frame was rewritten before forwarding   |
| `deserialization_failed` | Frame JSON parsing failed; original bytes forwarded           |
| `serialization_failed`   | Rewritten frame serialization failed; original bytes retained |
| `not_maskable`           | Frame was not a maskable initialize request                   |
| `oversized`              | `MAX_FIRST_FRAME_BYTES` reached without a newline; fallback   |
| `eof_before_newline`     | Host stdin reached EOF before the limit, with no newline      |

_Table 4: Bounded ACP initial-frame outcome labels._

The bounded reader stops as soon as `MAX_FIRST_FRAME_BYTES` bytes are buffered
without a newline and forwards those bytes unchanged without waiting for EOF.
An exact-limit frame followed by EOF is therefore recorded as `oversized`, not
`eof_before_newline`; `eof_before_newline` requires observing EOF before the
limit is reached.

Both async initial-frame entry points, `forward_initial_acp_frame_async` and
`send_masked_initialize_frame`, carry a DEBUG-level tracing span named
`acp_initial_frame` built with `#[tracing::instrument]`. The annotation uses
`skip_all` and declares `fields(container_id = %container_id)`. `skip_all`
keeps byte buffers and I/O handles out of span fields and avoids adding `Debug`
bounds; the span is attached on each poll by the instrument macro rather than
through manual `Span::enter()` guards. `acp_observability_support.rs`
(re-exported by `acp_test_support.rs`) provides a mutex-backed `MakeWriter`, a
DEBUG fmt dispatch without ANSI colour or timestamps using
`FmtSpan::NEW | FmtSpan::CLOSE`, a future wrapper built on
`WithSubscriber::with_subscriber`, and an every-poll
`metrics::with_local_recorder` wrapper over the shared `RecordingMetrics`.
Helper-level observability tests await wrapped futures directly. Session-level
wiring tests in `protocol_acp_session_observability_tests.rs` drive
`run_protocol_session_with_io_async` through both `MaskOnly` and `MaskAndDeny`
with a request container identifier distinct from `TEST_CONTAINER_ID`; because
stdin forwarding runs in a spawned task, those tests hold the scoped dispatcher
and local recorder guards across a current-thread runtime's `block_on` rather
than relying on per-poll guards or process-global state. Property tests in
`protocol_acp_property_tests.rs` cover frame lengths from zero through
`MAX_FIRST_FRAME_BYTES + 32`, arbitrary newline positions or absence, and
arbitrary chunk splits across the full input, including near-limit cuts. They
assert unchanged non-maskable bytes, preserved unread remainder bytes, the exact
`oversized` boundary, and one counter event per decision. Injected
serialization failures are exercised at both forwarding boundaries in
`protocol_acp_serialization_observability_tests.rs`.

#### 8.2.2. ACP runtime denylist enforcement contract

Step 2.6.2 layers a runtime denylist on top of the initialization-time mask.
The implementation is split into five sibling modules under
`src/engine/connection/exec/`:

- `acp_mask.rs` (Step 2.6.1) owns pure first-frame `initialize` masking
  decisions and the shared `split_frame_line_ending` helper.
- `acp_helpers.rs` owns the bounded first-frame reader, its DEBUG diagnostics,
  and the `read_and_mask_initial_acp_frame` and async forwarding entry points.
- `acp_policy.rs` is purely synchronous and depends on neither `tokio`
  nor `tracing`. It exports the `MethodFamily`, `MethodDenylist`,
  `FrameDecision`, `evaluate_agent_outbound_frame`, and
  `build_method_blocked_error` types and functions.
- `acp_frame.rs` is the streaming newline-bounded assembler with the
  128 kibibyte `MAX_RUNTIME_FRAME_BYTES` ceiling. It returns
  `(Vec<FrameOutput>, Option<FallbackReason>)` per chunk so the adapter can act
  on per-chunk fallback events. Permitted frames are returned byte-identical;
  the assembler never re-serializes them.
- `acp_runtime.rs` is the only ACP module that owns
  `tokio::sync::mpsc` and `tracing`. It exposes the bounded sink task
  `run_container_stdin_sink` (capacity `SINK_CHANNEL_CAPACITY = 16`), the
  `WriteCmd` enum (`Forward`, `Synthesized`), and the `OutboundPolicyAdapter`
  that translates assembler output into host stdout writes (permitted) or
  sink-channel sends (synthesized error responses) plus `tracing::warn!` denial
  lines. The sink terminates on channel close after every sender has been
  dropped; there is no explicit shutdown command.

Selection between the byte-transparent and enforcement paths happens through
`CapabilityPolicy::{Disabled, MaskOnly, MaskAndDeny}` on
`session::ExecSessionOptions`. `Disabled` is the default and matches the
original `ExecMode::Protocol` contract. `MaskOnly` enables only the first-frame
rewrite. `MaskAndDeny` activates the runtime adapter, the sink task, and the
channel-based stdin forwarder.

When tests need to drive the runtime adapter directly, they should mirror the
pattern in `acp_runtime_tests.rs` and `acp_runtime_bdd_tests.rs`: build the
assembler with `MethodDenylist::default_families()`, wire it to a bounded
`tokio::sync::mpsc` channel, run scenarios with a `RecordingWriter`-style host
stdout double, and drain the channel after dropping all senders to assert both
directions (byte-identical permitted forwards on host stdout and synthesized
error frames on container stdin). Synthesized JSON-RPC error responses use code
`-32001` and the `data.reason = "podbot_capability_policy"` discriminator;
assertions should compare on parsed structure, not on byte equality, since key
ordering inside the JSON is not stable.

The policy I/O adapter signature is intentionally narrow:

- `OutboundPolicyAdapter::new(assembler, sender, container_id)` receives the
  frame assembler, a bounded `mpsc::Sender<WriteCmd>`, and the container ID
  used in diagnostics.
- `handle_chunk(&mut self, chunk, host_stdout)` is the error-returning method.
  It writes permitted bytes to `host_stdout`, queues synthesized errors on the
  sink channel, and returns `io::Result<()>` for host-stdout write failures.
- `finish(&mut self)` is the end-of-stream method. It reports any residual
  partial-frame drop through diagnostics and deliberately returns `()`, because
  no further I/O is attempted after stream exit.

#### 8.2.3. ACP runtime observability contract

The initial-frame masking metric and DEBUG span contract lives in §8.2.1. Step
2.6.2 ships stderr and `tracing::warn!` diagnostics for each denied ACP method
attempt. Metrics and span-based tracing instrumentation are deferred to Step
2.6.3 or the production rollout before `MaskAndDeny` is enabled by default or
selected through a user-facing override. The metric names below capture the
intended contract for that later work, so the adapter, host command, and
dashboards converge on one shape when it lands:

- `podbot_acp_policy_state`: gauge labelled by `policy` (`disabled`,
  `mask_only`, or `mask_and_deny`), set once when the protocol session starts
  and cleared when it ends.
- `podbot_acp_blocked_method_attempts_total`: counter labelled by
  `method_family` and `has_request_id`, incremented for every
  `FrameDecision::BlockRequest` and `FrameDecision::BlockNotification`.
- `podbot_acp_writecmd_queue_depth`: gauge labelled by `outcome`, sampled
  around sends into the bounded `WriteCmd` channel so operators can see
  sustained backpressure before synthesized errors are delayed.
- `podbot_acp_writecmd_send_failures_total`: counter labelled by
  `command_kind`, incremented when the sink channel closes before a forwarded
  or synthesized frame can be queued.
- `podbot_acp_frame_buffer_overflows_total`: counter without labels,
  incremented when `OutboundFrameAssembler` enters raw fallback because
  `MAX_RUNTIME_FRAME_BYTES` is exceeded before a newline.
- `podbot_acp_partial_frames_dropped_total`: counter without labels,
  incremented when end-of-stream drops a residual partial frame that could not
  be classified safely.

When that instrumentation is introduced, every ACP runtime session should also
attach a tracing span that carries the container ID, the selected
`CapabilityPolicy`, the `SINK_CHANNEL_CAPACITY` value, and the runtime frame
limit. Denial events, send failures, buffer overflow events, and partial-frame
drops should be emitted inside that span so logs and metrics can be correlated
during incident analysis.

#### 8.2.4. Shared integration-test utilities

Reusable integration-test support has explicit ownership boundaries:

- `tests/test_utils/mod.rs` owns cross-crate integration utilities, including
  the API-to-engine exec bridge and the shared Docker socket-selection policy.
  An integration-test crate opts in by declaring `mod test_utils;`; production
  modules must not depend on this directory.
- `tests/test_utils/exec_client_mock.rs` owns the exported
  `define_exec_client_mock!` macro. The macro is for behavioural test crates
  under `tests/` that need contract-level `ContainerExecClient` doubles. It
  expands into the invoking module, so each suite owns its generated mock and
  expectation builders. Callers must provide the documented engine future types,
  `ContainerExecClient`, `StepResult`, and `ExecMode` in scope. Compose the
  generated create, resize, and inspect builders with a suite-owned start-exec
  builder; start-exec expectations remain local because the suites assert
  different daemon options.
- `tests/test_support/mod.rs` owns configuration-loader integration support.
  `temp_config_path(content)` writes a temporary TOML file and returns
  `io::Result<(NamedTempFile, Utf8PathBuf)>`; callers must retain the returned
  `NamedTempFile` for as long as the path is used and should propagate the
  result rather than duplicate temporary-file setup.
- `src/engine/connection/exec/acp_test_support.rs` owns the test-only ACP
  session harness and its recording writer and frame builders. ACP protocol
  tests compose `run_policy_session` with their policy and input/output frames,
  then assert on the returned captured streams. BDD scenarios and other tests
  that need full `ExecSessionOptions` compose `run_session_with_options`
  instead; `run_policy_session` delegates to it. Keep policy-session setup in
  this harness and keep scenario-specific assertions in the calling test module.
- `src/engine/connection/exec/acp_observability_support.rs` owns the scoped
  tracing and metrics capture primitives (log buffer writer, dispatch builders,
  and metrics wrapper). `acp_test_support.rs` re-exports them and keeps the
  formatted-output field assertions so observability tests share one import
  surface.
- `src/engine/connection/exec/acp_adversarial_support.rs` owns the scripted
  stdin reader, observed reader wrapper, probe writer, single-poll helper, and
  bounded eventual-drop wait used by ACP cancellation, IO-failure, and
  shutdown-race tests. These doubles are for deterministic suspension,
  checkpoint ordering, and resource observation only; use the session harness
  for wiring production coordinator paths.

These helpers are test seams, not additional production APIs. New shared
helpers should be added to the narrowest owning support module and composed by
callers without moving domain-specific assertions into the shared layer.

### 8.3. Parameterized tests

Use `#[rstest(...)]` to eliminate duplicated test cases. Group related
parameters in structs when the parameter list exceeds three items. For example:

```rust
#[rstest]
#[case(401, "Bad credentials", &["credentials rejected", "regenerate"])]
#[case(403, "Forbidden", &["insufficient permissions", "settings"])]
fn classify_error_messages(
    #[case] status: u16,
    #[case] message: &str,
    #[case] expected_substrings: &[&str],
) {
    let msg = classify_by_status(status, message);
    for expected in expected_substrings {
        assert!(msg.contains(expected), "expected '{expected}' in: {msg}");
    }
}
```

This reduces duplication whilst preserving independent test case execution and
clear failure diagnostics.

### 8.4. Configuration loading and discovery isolation

`podbot::config::load_config` reads the process environment and keeps the
platform home and configuration-directory fallbacks.
`podbot::config::load_config_with_env(&impl mockable::Env, ...)` reads both the
`PODBOT_*` value layer and the discovery inputs from the supplied environment.

The injected loader snapshots six discovery inputs into a `MapEnv`:
`XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `APPDATA`, `LOCALAPPDATA`, `HOME`, and
`USERPROFILE`. On Unix and Redox it replaces the implicit `/etc/xdg` fallback
with `INJECTED_XDG_CONFIG_DIRS_SENTINEL` from `src/config/loader/discovery.rs`
when the captured list is absent or empty. Explicit non-empty lists are
preserved.

Configuration tests must call `load_config_with_env`; tests must not call
`load_config`, because it reads the host home and user configuration. Discovery
still probes the filesystem and the process working directory, so the injected
source is not a filesystem sandbox. Fixtures shared by the discovery
integration tests live in `tests/load_config_discovery_helpers/`.

New `ConfigOverrides` fields must be mapped in the
`From<&ConfigOverrides> for serde_json::Value` implementation in
`src/config/load_options.rs`. The conversion destructures the struct
exhaustively, turning an unmapped field into a compile error rather than a
silently dropped override. `ConfigOverrides::is_empty` destructures the same
fields exhaustively, and the conversion derives its `null` result from the
assembled layer, so the guard cannot diverge from the mapping.

See [podbot-design.md, Configuration](podbot-design.md#configuration) for the
design rationale.

### 8.5. OrthoConfig section routes

The imported OrthoConfig guides link to section anchors in
`developers-guide.md` without changing their bytes. These routes forward each
anchor to the matching upstream section.

<!-- markdownlint-disable MD033 -->

<a id="development-build-standard"></a>

- [`development-build-standard`][ortho-config-build-standard]
<a id="the-manual-requirement-schema-contract"></a>
- [`the-manual-requirement-schema-contract`][ortho-config-schema-contract]

<!-- markdownlint-enable MD033 -->

[ortho-config-build-standard]:
  https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/developers-guide.md#development-build-standard
[ortho-config-schema-contract]:
  https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/developers-guide.md#the-manual-requirement-schema-contract

## 9. Error handling boundary

The exec subsystem maps failures to `PodbotError` via the `exec_failed` helper,
which produces `ContainerError::ExecFailed { container_id, message }`. Callers
receive semantic errors they can inspect and handle. The CLI boundary converts
these to `eyre::Report` for operator-facing display.

### 9.1. Orchestration contracts

The experimental orchestration functions are implemented in `src/api` and
delegate to engine and GitHub ports. They never print to stdout or stderr and
return `PodbotResult<CommandOutcome>`.

#### `run_agent`

`run_agent(config: &AppConfig, request: &RunRequest)` runs the full agent
lifecycle. The request carries the library-owned `podbot run` repository and
branch inputs, so embedders can construct the same operation without importing
CLI or Clap types.

1. Inputs are validated before any engine or network work. `run.repository`
   must use `owner/name` format, `run.branch` must not contain whitespace, and
   GitHub credentials must be complete when the workspace source requires a
   token. The agent launcher is also built here, so an unsupported `agent.mode`
   or a custom agent without an executable fails before a sandbox exists. A
   clone run whose resolved engine endpoint is remote (`tcp://`, `http://`, or
   `https://`) is refused: the token store is written on the client host, and a
   remote engine would resolve the bind-mount source in its own filesystem.
   Validation failures return `ConfigError` variants.
2. `build_run_plan` derives the session identifier, container name, ownership
   labels, workspace path, and token-store location. A clone run uses
   `workspace.base_dir` verbatim as the clone destination. The session
   identifier combines the process ID, clock nanoseconds, and a process-local
   counter, so two runs in one process never share a token store.
3. When a token is required, the first installation token is acquired and
   written to the host token store before the container starts.
4. The container is created and started. A start failure removes the container
   before returning the error.
5. Inside the container, the runner uploads allowlisted host credentials,
   configures the Git identity, and clones the repository when
   `workspace.source` is `GithubClone`. Each preparation step honours the token
   daemon's cancellation token, so a refresh failure releases a pending upload,
   `git config`, clone, or branch-verification request.
6. The agent command is executed with an attached TTY. Exit code 0 maps to
   `CommandOutcome::Success`; any other code maps to
   `CommandOutcome::CommandExit { code }`.
7. While the agent runs, a scoped token-refresh thread renews the mounted
   token. The thread is signalled to stop when the agent exits.
8. Teardown always runs: the container is stopped and removed, and the host
   token store is cleaned up. Teardown and cleanup failures are combined with
   the primary result so the first error is preserved.

Every public entry point that owns a Tokio runtime (`exec`, `run_agent`,
`list_containers`, `stop_container`, `run_token_daemon`) runs its whole body on
a scoped thread when the caller already has a runtime active, because Tokio
panics when a runtime is dropped inside an async context.

Host-mounted workspaces (`workspace.source = "host_mount"`) remain available to
`run_agent`, but path canonicalization, symlink-escape checks, and allowlisted
mount roots are not yet enforced. Roadmap item 4.2.2 owns that work; the
read-write mount `run_agent` builds is the same one the `exec` API already
exposed, and the users' guide warns against host mounts for untrusted paths
until the checks exist.

The CLI adapter records `podbot.run_agent.validation.total` and
`podbot.run_agent.validation.duration_seconds` around the `run_agent` API call.
Both metrics are labelled with `operation` and `status` (`success` or
`failure`) so operational side effects stay at the process boundary.

#### `list_containers` and `stop_container`

`list_containers(config: &AppConfig)` lists containers carrying the
`io.podbot.managed=true` label and maps engine records into `ContainerSummary`,
ordered newest first. `stop_container(config, container)` rejects blank
identifiers, inspects the container, refuses containers without the managed
label (`ContainerError::NotManaged`), and treats an already-stopped container
as success. Both functions have `*_with_client` variants that accept an injected
`ContainerLifecycleClient` and runtime handle for tests.

#### `run_token_daemon`

`run_token_daemon(config, container_id, shutdown)` validates the container
identifier and GitHub credentials, inspects the container, and refuses one that
is unmanaged or whose token mount is not a validated podbot store
(`<XDG_RUNTIME_DIR>/podbot/<session>`); a managed host-mount container that
mounts its workspace there cannot redirect token writes into operator data. It
keys the store by that mounted host directory, uses the immutable container ID
for liveness checks, runs the shared refresh loop until `shutdown` fires, the
container disappears, or token acquisition fails closed, and removes the store
only once the container has gone. Every write — including the initial token —
is preceded by a liveness check. Liveness is sampled on a scoped thread and
published as a flag, so a stalled inspection cannot block the refresh loop's
shutdown or deadline. Only an explicit `NotFound` counts as removal; any other
inspection failure is reported and treated as "still present". The CLI adapter
owns signal handling and triggers `shutdown` on `SIGINT` (Ctrl-C) and
`SIGTERM`; the library installs no signal listeners of its own.

#### Live end-to-end coverage

`run_agent` is covered by contract tests that inject every port, not by a
testcontainers scenario. The production entry point reads `HOME` and attaches
the calling process's terminal, so a live scenario would copy the operator's
real `~/.claude` and `~/.codex` credentials into a test container and bind the
test harness's stdin and stdout. The container lifecycle, token store, and
teardown paths are exercised through the injected `ContainerLifecycleClient`,
`ContainerExecClient`, and `GitHubInstallationTokenClient` doubles instead.

The run-level suite is split by responsibility: `run_tests.rs` maps the outcome
and teardown on success, start failure, and non-zero exit;
`token_mount_tests.rs` covers a missing, empty, and unrelated token mount
(`ConfigError::MissingRequired` for `container.token_mount`, no exec, one
teardown, store removed); `daemon_tests.rs` covers a daemon failure, stop
recovery, and store cleanup; and `daemon_success_tests.rs` covers the live
daemon success path within a bounded wait, the initial token write before
container start, non-zero exit mapping, and an initial acquisition failure
before any container exists.

At the binary boundary, `tests/fake_engine_e2e.rs` runs the real `podbot`
executable against a Unix-socket Docker API double in
`tests/fake_engine_helpers/`. It exercises `podbot ps` (managed ordering and
empty state), `podbot stop` (managed stop and unmanaged refusal), `podbot run`
on a host-mounted workspace with credential copying disabled (create, start,
attached exec over an HTTP upgrade, exec inspection, and teardown, plus
non-zero exit-code propagation), and the token daemon's unmanaged and
missing-mount refusal paths. A full token refresh or cleanup cycle through the
binary still needs a GitHub transport double because Octocrab's base URI is
fixed in the production client.

### 9.2. Orchestration support types and ports

The experimental orchestration paths share the internal support types below.
They are crate-visible engine or GitHub surfaces rather than stable library
API; their Cargo feature gates follow §10.

#### Cancellation

- **`CancelToken`** (`src/engine/connection/exec/cancel.rs`) is a clone-able,
  one-shot cancellation request built from an `Arc<AtomicBool>` and an
  `Arc<Notify>`. `CancelToken::new` and `CancelToken::cancel` are gated by
  `#[cfg(any(feature = "internal", feature = "experimental", test))]`;
  `is_cancelled` and the async `cancelled` method stay ungated because the
  internal exec helpers hold them.
- **`ExecSessionOptions::with_cancel_token(Option<CancelToken>)`**
  (`src/engine/connection/exec/session.rs`, same gate) attaches the token to an
  exec session. Every stallable await in the session — create, start, initial
  terminal resize, attached host output writes, and exit inspection — races the
  token, so cancellation returns `ContainerError::ExecFailed` without waiting
  for the engine. A host write that Tokio already moved onto the blocking pool
  cannot hold the caller because the bridging runtime shuts down in the
  background.
- **`EngineConnector::exec_with_cancel(runtime, client, request, cancel)`**
  (`exec/cancel.rs`, same gate) is the synchronous entry point that wraps
  `exec_async_with_options` with the token attached.
- **`clone_repository_into_workspace_with_cancel(runtime, client, request, cancel)`**
  (`src/engine/connection/repository_clone/mod.rs`) runs the clone and branch
  verification with that cancellation. Passing `cancel: None` preserves the
  uncancellable `clone_repository_into_workspace` behaviour. Cancellation
  releases only the host-side wait; it does not establish that the in-container
  Git process has stopped. Both functions are re-exported from `crate::engine`
  under `#[cfg(any(feature = "internal", test))]` and from the
  `experimental`-only re-export block.
- **`EngineConnector::upload_credentials_async_with_cancel`**
  (`src/engine/connection/upload_credentials/mod.rs`, same gate) races a
  pending daemon upload against the token and returns
  `ContainerError::UploadFailed` with a cancellation message. The existing
  uncancellable upload helpers are unchanged.
- **`GitIdentityExecutor::with_cancel`**
  (`src/engine/connection/git_identity/container_configurator.rs`, same gate)
  attaches the token to each `git config` exec. The crate-internal
  `api::configure_container_git_identity_with_cancel` exposes the same choice to
  `run_agent`; a live token preserves the uncancelled configuration path.

#### Container creation and bind mounts

- **`CreateContainerRequest`**
  (`src/engine/connection/create_container/request.rs`) is the validated
  builder for one container creation: image, optional name, command,
  environment entries in `KEY=value` form, ordered labels, bind mounts, working
  directory, and `ContainerSecurityOptions`. Its image must be non-blank;
  `with_working_dir` requires an absolute path without surrounding whitespace
  or NUL bytes. `Debug` redacts the environment entries because they can carry
  credentials. `CreateContainerRequest::from_app_config` sources the image and
  sandbox security profile from `AppConfig`.
- The module split keeps `request.rs` for builder validation,
  `bind_mount.rs` for mount value validation, `body.rs` for translating the
  request into a Bollard `ContainerCreateBody` and create options, and `mod.rs`
  for the `ContainerCreator` port and connector helpers.
- **`BindMount`** (`create_container/bind_mount.rs`) pairs an absolute host
  `source` and container `target` with a read-only flag. `new`, `read_only`, and
  `read_write` reject empty, relative, whitespace-padded, or NUL-containing
  paths with `ConfigError::InvalidValue` on `mount.source` or `mount.target`;
  the reason distinguishes an absolute-path failure, surrounding whitespace,
  and NUL bytes. Valid paths are preserved exactly.

#### Ownership labels

`src/engine/connection/labels.rs` defines the label contract shared by
creation, listing, and stop:

- `MANAGED_LABEL_KEY` = `io.podbot.managed`, `MANAGED_LABEL_VALUE` = `true`
- `SESSION_LABEL_KEY` = `io.podbot.session`
- `REPOSITORY_LABEL_KEY` = `io.podbot.repository`
- `BRANCH_LABEL_KEY` = `io.podbot.branch`
- `ownership_labels(session_id, repository, branch)` returns the managed pair
  followed by the session, repository, and branch pairs in that fixed order.
- `is_managed(labels)` requires the managed key to carry exactly `true`;
  `label_value(labels, key)` reads one value; `managed_label()` returns the
  managed pair; and `managed_label_filter()` renders the engine list filter
  string `io.podbot.managed=true`.

#### Token store and daemon shutdown

- **`TokenStore`** (`src/github/token_store/mod.rs`) owns the host-side layout
  `<XDG_RUNTIME_DIR>/podbot/<session_id>/ghapp_token`.
  `from_env(env, session_id)` resolves the runtime directory and validates the
  session identifier as one safe path segment; `at_mounted_dir(env, mounted)`
  adopts a directory only when it is an absolute direct child of
  `<XDG_RUNTIME_DIR>/podbot` with a safe session name; `write_token(token)`
  stages to a temporary file with mode `0600` inside a `0700` session directory
  and renames it atomically; and `cleanup()` removes the session directory
  recursively, treating a missing store as success. Token values are never
  logged.
- **`DaemonShutdown`** (`src/github/token_daemon/mod.rs`) is a clone-able,
  watch-backed handle. `subscribe()` yields a `DaemonShutdownSignal` awaited by
  `run_daemon`, `run_daemon_with_watcher`, and `run_daemon_with_token`;
  `shutdown()` ends the refresh loop promptly, including during a retry wait or
  an in-flight token request, and `is_shutdown()` reports the state. The CLI
  adapter owns signal handling and calls `shutdown()` on `SIGINT` and
  `SIGTERM`; the library installs no signal listener of its own.

## 10. Cargo feature gating

The `cli` feature (enabled by default) gates the `podbot::cli` module and the
`podbot` binary target. Library embedders that do not need the command-line
interface should disable it:

```toml
[dependencies]
podbot = { version = "...", default-features = false }
```

The binary target in `Cargo.toml` carries `required-features = ["cli"]`, so
`cargo build` without the `cli` feature will skip the binary and produce only
the library crate. Disabling the feature also removes `podbot::cli` from the
library surface.

That feature gate does not guarantee that the `clap` crate disappears from the
dependency graph entirely. Other dependencies may still pull `clap`
transitively. At the time of writing, `ortho_config` remains one such path, so
the guarantee is about Podbot's CLI module and binary, not global absence of
`clap`.

The `experimental` feature now gates real, non-stable orchestration surfaces.
It enables experimental API entry points such as `podbot::api::run_agent`,
`podbot::api::list_containers`, `podbot::api::stop_container`, and
`podbot::api::run_token_daemon`, together with the matching CLI command paths
that delegate to those APIs.

Within the engine, `experimental` also compiles and re-exports the
create-container, git-identity, ownership-label, lifecycle, repository-clone,
and credential-upload modules, along with `CancelToken`,
`ExecSessionOptions::with_cancel_token`, `EngineConnector::exec_with_cancel`,
`clone_repository_into_workspace_with_cancel`, and the blocking runtime handle
used by the API. The `health_check` module remains limited to `internal` and
test builds, and `src/engine` stays a hidden compatibility boundary rather than
part of the stable API.

### 10.1. Feature matrix

| Feature        | Default | Enables                                                                                                                                                                                          |
| -------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `cli`          | Yes     | `clap` and optional `tracing-subscriber` dependencies; `podbot::cli`; `PODBOT_LOG` (§10.5)                                                                                                       |
| `experimental` | No      | Experimental orchestration API and CLI command paths; engine create-container, git-identity, labels, lifecycle, repository-clone, and upload-credentials modules with their cancellation support |

### 10.2. Adding a new feature-gated item

1. Declare the feature in `Cargo.toml` under `[features]`.
2. Gate the module or dependency with `#[cfg(feature = "your-feature")]` or
   `optional = true` plus `your-feature = ["dep:your-dep"]`.
3. Add or update the compile-contract proof in `tests/compile_contract.rs`
   using fixtures under `tests/ui/`, which is the canonical harness for
   feature-gating and public-surface compile checks.
4. Update this table.

### 10.3. Feature gate verification

The `cli` Cargo feature gates the `podbot::cli` module and the `podbot` binary
target. When modifying library code, verify that the crate compiles without the
CLI feature to ensure the library boundary remains self-contained:

```bash
cargo check --no-default-features
```

This confirms that library consumers who depend on podbot with
`default-features = false` will not encounter compilation errors caused by
unconditional imports of CLI types. The full feature matrix tested during
development is:

| Command                             | What it verifies                                              |
| ----------------------------------- | ------------------------------------------------------------- |
| `cargo check --no-default-features` | Library compiles without CLI                                  |
| `cargo check --all-features`        | Everything compiles together                                  |
| `make test`                         | Supervised runner; defaults to `--all-targets --all-features` |

### 10.4. Feature gate maintenance

When adding new public modules or dependencies:

- If the module is part of the stable library boundary (`api`, `config`,
  `error`), it must compile without the `cli` feature.
- If the module depends on `clap` or other CLI-only crates, gate it behind
  `#[cfg(feature = "cli")]` in `src/lib.rs` and mark the dependency as
  `optional = true` in `Cargo.toml`.
- Run `cargo check --no-default-features` after any change to the public
  module structure to verify the boundary is intact.

### 10.5. CLI diagnostic logging

The `cli` feature also enables the optional `tracing-subscriber` dependency.
`src/main.rs` installs a subscriber from `PODBOT_LOG` at startup and writes
diagnostics to standard error; unset, empty, or `off` values leave tracing
disabled. The library never installs a global subscriber, so embedding
applications keep ownership of their own diagnostics pipeline.

## 11. Stable public library boundary

The semver-stable surface for library embedders is limited to three modules:

| Module           | Contents                                               |
| ---------------- | ------------------------------------------------------ |
| `podbot::api`    | `exec`, `ExecRequest`, `ExecMode`, `ExecContext`,      |
|                  | `RunRequest`, `CommandOutcome`, `RepositoryRef`,       |
|                  | `BranchName`,                                          |
|                  | `WorkspacePath`                                        |
| `podbot::config` | `AppConfig`, `GitHubConfig`, and related configuration |
|                  | types                                                  |
| `podbot::error`  | `PodbotError`, `Result<T>`, error variant enums        |

Embedders must not import `podbot::cli`, `podbot::engine`, or `podbot::github`.
Those modules are annotated with `#[doc(hidden)]` or gated behind feature flags
and carry no stability guarantee. Engine-owned traits, connector types, and
runtime handles are not part of the semver-stable API surface.

For the design rationale and full constraint set, see
[docs/execplans/5-3-1-stabilize-public-library-boundaries.md](execplans/5-3-1-stabilize-public-library-boundaries.md)
and Architecture Decision Record (ADR) 001
([adrs/adr-0001-define-the-stable-public-library-boundary.md](adrs/adr-0001-define-the-stable-public-library-boundary.md)).

### 11.1. Adding a new stable item

1. Add the item to `src/api/`, `src/config/`, or `src/error/`.
2. Re-export it from `src/api/mod.rs` (or the appropriate stable module).
3. Add or update documentation in `docs/users-guide.md`.
4. Update the table in this section.
5. Do not re-export engine, GitHub, or CLI internals from stable modules.

### 11.2. Experimental items

Items not yet ready for stable embedding must be gated behind the
`experimental` Cargo feature. Use `tests/compile_contract.rs` together with
`tests/ui/` fixtures to prove the gated surface compiles only when intended. Do
not expose them via the three stable modules without a corresponding ADR update.

The experimental orchestration entry points `list_containers`,
`stop_container`, and `run_token_daemon` are ordinary functions performing
engine and filesystem work, so they are not `const fn`. The binary's forwarding
wrappers pass configuration through to them and are likewise not
const-evaluable. `src/engine` remains a hidden compatibility boundary: the
unused internal `SocketPath` wrapper was removed from it without changing the
exported API.

See [podbot-design.md, Error handling](podbot-design.md#error-handling) for the
full error hierarchy.

## 12. GitHub error classification module

The GitHub App credential validation system uses a layered error classification
architecture to transform HTTP status codes and error messages into actionable
user-facing diagnostics.

### 12.1. Module structure

Error classification logic is separated into `src/github/classify.rs` to keep
the main `src/github/mod.rs` file under the 400-line budget. The classify
module provides:

- `classify_github_api_error(error: &octocrab::Error) -> GitHubError` — entry
  point called by `OctocrabAppClient::validate_credentials` via a borrowing
  `map_err` closure
- `classify_by_status(code: u16, full_error: &str) -> String` — maps HTTP
  status codes to error messages with remediation hints
- `is_rate_limited(message: &str) -> bool` — distinguishes rate-limit 403s
  from permission 403s using case-insensitive substring matching

### 12.2. Visibility and testing

The classification functions use Rust's visibility controls to maintain a clean
public API surface:

- `classify_github_api_error` is `pub(super)` — visible only within the
  `github` module
- `classify_by_status` is `pub(crate)` — visible within the podbot crate for
  unit tests but not part of the public library API
- `is_rate_limited` is private (`fn`) — implementation detail

Integration tests (in `tests/`) are outside the crate boundary and cannot import
`pub(crate)` items. The `test_classify_error_message` function in
`src/github/mod.rs` provides a `#[doc(hidden)]` public wrapper for BDD tests
that need to construct mock error messages matching production output.

### 12.3. Error message format

All classified error messages follow this template:

```plaintext
<classification> (HTTP <code>). Hint: <remediation guidance>. Raw error: <original octocrab error>
```

Classification borrows the original Octocrab error without modifying it. The
complete error display is retained in the returned message; the semantic error
does not store the original error as a structured source. HTTP status codes map
to classifications as follows:

- **401** — credentials rejected
- **403** (rate limit) — rate limit exceeded
- **403** (permissions) — insufficient permissions
- **404** — App not found
- **500–599** — GitHub API unavailable
- **other** — unexpected response

### 12.4. Extending the classifier

To add a new HTTP status code classification:

1. Add a new match arm in `classify_by_status` in `src/github/classify.rs`.
2. Follow the existing message format with classification, hint, and raw error.
3. Add a parameterized test case to `classify_error_messages` in
   `src/github/credential_error_tests.rs`.
4. Add a BDD scenario to `tests/features/github_credential_errors.feature` if
   the classification affects user-visible orchestration behaviour.

### 12.5. Installation-token helper borrowing

`src/github/installation_token.rs` keeps its two private helpers on the same
borrowing rule as the classifier:

- `classify_token_error(error: &octocrab::Error) -> GitHubError` borrows the
  Octocrab error. It prefixes GitHub API rejections with "GitHub rejected
  installation token acquisition" and delegates every other failure to the
  `classify_github_api_error` message.
- `acquire_with_octocrab_installation` passes acquisition errors by reference.
  Callers keep ownership of the original error for timeout handling and
  diagnostics, so no `#[expect(clippy::needless_pass_by_value)]` is needed.

Keep this section consistent with the Rustdoc on those helpers.

### 12.6. Rate-limit detection

The `is_rate_limited` function uses ASCII case-insensitive byte comparison to
avoid allocating a lowercased string on the error path. It scans for the
substring "rate limit" using `as_bytes().windows().eq_ignore_ascii_case()`.
This is safe because GitHub's error messages are ASCII.

### 12.7. Octocrab retry observability contract

`PodbotOctocrabRetryMetrics` in `src/github/retry_metrics.rs` implements
Octocrab's `RateLimitMetrics` trait and is wired into `build_app_client` via
`RetryConfig::HandleRateLimits`. It provides two observability outputs for
every retry event:

1. **`tracing::warn!`** — emits a structured warning with fields
   `operation = "github_api"`, `method`, `request_path`, `status_code`, and
   `retries_remaining`. The `rate_limited` branch additionally includes
   `waiting_seconds`.
2. **`metrics::counter!`** — increments
   `podbot.github.octocrab.retry.events.total` with labels:
   - `operation = "github_api"`
   - `event` — `"retryable_response"` or `"rate_limited"`
   - `status_class` — one of `"1xx"`…`"5xx"` or `"other"`, derived from the
     HTTP status code by `github_status_class`

The counter uses low-cardinality labels only; no per-request data (paths,
methods, or tokens) appear in metric label values.

Installation-token acquisition emits two additional metric shapes in
`src/github/installation_token.rs`:

- `podbot.github.installation_token.acquisitions.total` — counter labelled
  `operation = "installation_token"`, `status = "success" | "failure"`.
- `podbot.github.installation_token.latency_seconds` — histogram labelled
  identically, recording the wall-clock duration of the Octocrab call.
- `podbot.github.installation_token.timeout_failures.total` — counter
  labelled `operation = "installation_token"`, incremented only when the
  failure is classified as a transport timeout (`ErrorKind::TimedOut`).

## 13. BDD testing patterns for credential validation

Credential validation scenarios use the rstest-bdd framework with a scenario
entry point and a four-file helper structure:

- `tests/bdd_github_credential_errors.rs` — scenario entry points
- `tests/bdd_github_credential_errors_helpers/mod.rs` — module declarations,
  shared types and scenario-facing re-exports
- `tests/bdd_github_credential_errors_helpers/state.rs` — scenario state with
  `Slot`-based fields
- `tests/bdd_github_credential_errors_helpers/steps.rs` — Given and When step
  definitions
- `tests/bdd_github_credential_errors_helpers/assertions.rs` — Then step
  assertions

The step attributes register annotated functions through the inventory. Their
`steps.rs` and `assertions.rs` child modules may remain private, provided the
helper root declares them so their definitions are compiled. Re-export the
state, types and fixtures that scenario entry points actually need; wildcard
step-function re-exports are not required for registration.

### 13.1. Mock client construction

BDD tests use `mockall::mock!` to define a local `MockGitHubAppClient` because
`#[cfg_attr(test, mockall::automock)]` on the trait is only available within
the main crate's test configuration. The `configure_mock_client` helper
constructs mock responses by calling `test_classify_error_message` to ensure
test expectations match production output exactly.

### 13.2. Step result pattern

Infallible step functions return unit. Steps with fallible setup or lookups
return `StepResult<()>` (a type alias for `Result<(), String>`) and propagate
errors. Use `.ok_or_else(|| String::from("error message"))` instead of
`.expect()` when extracting `Slot` values from scenario state. A step that
records an API error in scenario state can still be infallible: recording the
outcome differs from failing the step.

### 13.3. Installation token testing conventions

Installation-token behaviour follows the same helper layout as credential
validation, with `tests/bdd_github_installation_token.rs` and the
`tests/bdd_github_installation_token_helpers/` modules. Scenario entry-point
parameters use the fixture name, such as `github_installation_token_state`, for
implicit matching. When a parameter needs another name, retain the lookup with
an explicit `#[from(fixture_name)]` alias. For example,
`#[from(engine_connection_state)] _engine_connection_state` preserves the
fixture requirement for a no-op step without an unused-variable suppression.

Use a local `mockall::mock!` implementation of `GitHubInstallationTokenClient`
in BDD helper code. Unit tests inside `src/github/installation_token_tests.rs`
may use the crate-local automock. Tests must verify both the token string path
for Git operations and the redaction boundary: formatted errors, `Debug`
output, and log-field structures must not contain fixture token values.

The production adapter lives in `src/github/installation_token.rs`. Keep
Octocrab's `InstallationId`, `Octocrab`, and `secrecy::SecretString` inside
that GitHub adapter boundary. Higher-level orchestration should depend on
Podbot-owned types such as `InstallationAccessToken` and
`GitHubInstallationTokenClient`.

### 13.4. Shared test-support types (`src/github/test_support.rs`)

`src/github/test_support.rs` is gated by
`#[cfg(any(test, feature = "internal"))]` and provides recorder types that unit
and integration tests share without duplicating implementations:

| Type                | Purpose                                                               |
| :------------------ | :-------------------------------------------------------------------- |
| `CounterEvent`      | Captures one `counter!` increment: metric name, labels, and value     |
| `HistogramEvent`    | Captures one `histogram!` observation: metric name, labels, and value |
| `RecordingMetrics`  | Implements `metrics::Recorder`; collects counter and histogram events |
| `RecordedCounter`   | Backing `CounterFn` used by `RecordingMetrics`                        |
| `RecordedHistogram` | Backing `HistogramFn` used by `RecordingMetrics`                      |

_Table 4: Shared test-support types and their purposes._

Use `metrics::with_local_recorder(&recorder, || { ... })` to scope metric
assertions to a single test without installing a global recorder:

```rust
let recorder = RecordingMetrics::default();
metrics::with_local_recorder(&recorder, || {
    // call production code that emits metrics
});
let events = recorder.events(); // Vec<CounterEvent>
let hists = recorder.histogram_events(); // Vec<HistogramEvent>
```

Integration tests that require the `internal` feature import these types as
`podbot::github::test_support::{CounterEvent, RecordingMetrics}`.

Unit tests within `src/github/` import them as
`crate::github::test_support::{CounterEvent, RecordingMetrics}`.

Gauge registrations are intentionally no-ops; extend `RecordingMetrics` only if
a production code path under test emits gauge values that require assertion.

## 14. Dev-dependencies for test construction

The `Cargo.toml` `[dev-dependencies]` section includes:

- **snafu** — provides `Backtrace::generate()` for constructing
  `octocrab::Error::Service` variants in unit tests. This dependency is already
  in the transitive dependency graph via octocrab, so adding it as an explicit
  dev-dependency does not increase the total dependency count.
- **proptest** — supports property-based tests for request validation and stays
  confined to the test-only dependency set.
- **rstest** — parameterized tests and fixtures; use `#[rstest]` with
  `#[case]` for table-driven tests and `#[fixture]` for shared test state.
- **insta** — snapshot testing for structured outputs such as log lines and
  serialized payloads; run `cargo insta review` after changing snapshot-tested
  output.
- **tempfile** — creates temporary directories for integration tests that
  write to the filesystem; used by key-loading and audit-target tests.
- **tracing-subscriber** — also an optional runtime dependency enabled by the
  `cli` feature; the CLI boundary installs it from `PODBOT_LOG` (see §10.5). In
  unit tests it captures `tracing` output via a custom `MakeWriter`.
- **tracing-test** — provides `#[tracing_test::traced_test]`, which installs one
  process-global subscriber before any callsite initializes and captures events
  per test-name span. It removes the callsite-interest race that a scoped
  `with_default` subscriber can hit in parallel runs. The ACP masking tests in
  `src/engine/connection/exec/protocol_acp_masking_tests.rs` and the
  terminal-size diagnostics tests use it.
- **http** — provides `http::StatusCode` for constructing Octocrab error
  variants in unit tests; kept as a direct dev-dependency to avoid relying on
  transitive re-exports.

The unit tests do not directly import `http` types despite octocrab's use of
`http::StatusCode`, because the tests access status codes through octocrab's
public API rather than constructing HTTP responses directly.

## 15. Code style conventions

### 15.1. File length budgets

The codebase enforces a 400-line limit per file to maintain readability. When a
module approaches this budget:

1. Extract logically cohesive functions into a new submodule.
2. Use `mod submodule;` in the parent module.
3. Control visibility with `pub(super)`, `pub(crate)`, or `pub` as appropriate.
4. Update imports in calling code.

The GitHub module demonstrates this pattern: classification functions were
extracted from `src/github/mod.rs` into `src/github/classify.rs` when `mod.rs`
exceeded 400 lines.

### 15.2. Module-level documentation

All Rust modules must begin with `//!` doc comments describing the module's
purpose. This applies to:

- Source files in `src/`
- Test modules in `src/` (e.g., `credential_error_tests.rs`)
- Integration test harnesses in `tests/`
- Helper submodules under `tests/`

### 15.3. Rustdoc and missing_docs compliance

The project uses `#![deny(missing_docs)]` at the crate level. All public items
require `///` rustdoc comments. Use `#[doc(hidden)]` for items that must be
public for technical reasons (such as cross-crate test helpers) but should not
appear in generated documentation.

### 15.4. Clippy pedantic and denied lints

The project enforces clippy pedantic mode with additional denied lints:

- `expect_used` — use `.ok_or_else()` or `?` instead
- `unwrap_used` — use `.ok_or_else()` or `?` instead
- `indexing_slicing` — use `.get()` with bounds checks
- `print_stdout` / `print_stderr` — use logging or dedicated output functions
- `disallowed_methods` — ambient environment access is denied; the
  `clippy.toml` `disallowed-methods` list names the sanctioned reader and
  subprocess routes

The package lint table sets `disallowed_methods = "deny"`, so the `clippy.toml`
list applies to every target and feature. The Rust lint table sets
`unsafe_code = "forbid"`: `unsafe` code is not permitted in this crate. A site
that genuinely needs it must change the package policy in `Cargo.toml` with a
documented reason, not add a local suppression.

When a lint cannot be satisfied due to API constraints, use `#[expect]` (not
`#[allow]`) with a clear reason. The GitHub error classifier instead borrows
the error, because it inspects the error without consuming it:

```rust
fn classify_github_api_error(error: &octocrab::Error) -> GitHubError {
    // ...
}
```

A caller that needs the original error after classification can pass a
reference and keep using it:

```rust
let classified = classify_github_api_error(&error);
// `error` remains available for diagnostic handling.
```

When adapting an owned error with `map_err`, borrow it in the closure:

```rust
.map_err(|error| classify_github_api_error(&error))
```

The borrowed helper therefore needs no
`#[expect(clippy::needless_pass_by_value)]`.

Cognitive complexity is not gated by Clippy. Clippy's `cognitive_complexity`
scores code after macro expansion, so it counts branching a macro generated,
and neither `Cargo.toml` nor `clippy.toml` enables it. Whitaker's experimental
`macro_aware_cognitive_complexity` gates it at `max_complexity = 9`,
CodeScene's ceiling. `dylint.toml` opts in with
`[whitaker] experimental = ["macro_aware_cognitive_complexity"]`. Fix a finding
by extracting named helpers, never by raising the threshold. A Whitaker suite
installed before the lint existed (v0.2.12 or earlier) does not register it and
silently leaves the gate inactive, so rerun `whitaker-installer` to refresh the
suite after updating a checkout.

### 15.5. En-GB-oxendict spelling

Documentation uses British English with Oxford spelling (`en-GB-oxendict`):

- Use `-ize` suffixes: contextualized, subclassification
- Use `-our` suffixes: behaviour, colour
- Use `-re` suffixes: centre, fibre
- Capitalize proper nouns: Markdown, GitHub, Rust

The words "outwith" and "caveat" are acceptable.

Run `make spelling` to enforce this policy. It runs the pinned
`typos-config-builder gate`, which refreshes the untracked shared-dictionary
cache when its authority is newer, regenerates `typos.toml` from the shared
estate dictionary and the narrow repository policy in `typos.local.toml`, runs
its pinned Typos release over the tracked Markdown, and rejects
punctuation-sensitive shared phrase corrections such as `hand-written` in
tracked UTF-8 text. Commit the regenerated `typos.toml`; never edit it by hand.
Bump the pin by changing `TYPOS_CONFIG_BUILDER_VERSION` in the `Makefile`.

Repository exceptions belong in the local overlay as narrow exact or full-line
patterns; do not add bare accepted words for machine interfaces or formal names.

## 16. Behavioural test infrastructure

Podbot uses [rstest-bdd](https://crates.io/crates/rstest-bdd) for
behaviour-driven development (BDD) tests alongside standard `rstest`
parameterized integration tests. The two test styles serve complementary
purposes:

- **BDD scenario tests** (`tests/bdd_*.rs`) are driven by Gherkin feature
  files in `tests/features/`. Each scenario test file declares a helper module
  (`tests/bdd_*_helpers/`) containing step definitions (`given`, `when`,
  `then`), shared state, and assertion helpers. Feature files are read at
  compile time; changes to `.feature` content may require
  `cargo clean -p podbot` to invalidate incremental compilation caches.
- **Parameterized integration tests** (`tests/library_embedding.rs` and
  others) use `rstest` fixtures and `#[case]` parameters directly, without
  feature files. These tests exercise the library API from a host-application
  perspective.

The BDD helper module layout follows a consistent pattern:

```plaintext
tests/bdd_<domain>_helpers/
  mod.rs          -- child modules, shared types and scenario-facing exports
  state.rs        -- ScenarioState struct and fixture
  steps.rs        -- Given/When step definitions
  assertions.rs   -- Then step definitions
```

The helper root declares `steps` and `assertions`, which may be private child
modules. Their annotated step definitions register through the inventory;
scenario files do not need wildcard imports of those functions. Re-export only
the state, types and fixtures needed by the scenario entry points.

Every test module and helper file must begin with a module-level (`//!`) doc
comment explaining its purpose.

Configuration and error-handling steps that perform fallible state lookups or
setup propagate failures as `Result<(), String>`. Their Then steps compare the
observed values and return an error for a failed verdict, avoiding panics inside
`Result`-returning functions. Pure Then steps may retain direct assertions.
Ordinary regression test bodies may use `.expect("reason")` after the fallible
operation has been evaluated separately.

Configuration Given steps reuse `set_sandbox_config` for sandbox defaults and
`capture_parse_error` for invalid-agent TOML. The latter records only parsing
failures; unexpected success returns the caller's context without changing
state. Layer Then steps share `string_field_is` for optional string comparisons
after `get_config` succeeds. These private helpers belong to configuration BDD
setup and verdicts; keep step registration and scenario-specific inputs in the
wrappers.

Module docs should be concise (2–4 lines) and focus on what the module does,
not how it works. Implementation details belong in function-level `///` docs.

### 16.1. Required standard: testcontainers-rs for container-touching BDD

Behavioural tests that exercise container functionality **must** drive a real
container engine through
[`testcontainers`](https://crates.io/crates/testcontainers). A mocked
`ContainerExecClient` (`mockall::mock!`) is supplementary contract-level
coverage only; it must not stand in for behavioural coverage of any code that
talks to the engine. This applies to every behavioural slice whose production
path reaches the container, including (non-exhaustively) workspace preparation,
repository cloning, credential injection, git identity configuration, container
creation, interactive exec, protocol exec, and hosted-session lifecycle.

"Container functionality" means any code path whose public contract observably
depends on running, exec'ing into, or inspecting a container — that is, any
code that ultimately calls a method on `ContainerExecClient`, mutates container
state, or asserts a property that only a real container can exhibit. Assertions
that cannot be demonstrated against a real container are not behavioural tests
and must be labelled as contract-level (see §16.2).

### 16.1.1. Exemptions owned by this repository

The standard above applies to behavioural slices whose production path executes
or inspects a container. Three surfaces are exempt from a live testcontainers
scenario, each for a stated reason; the binary-level fake-engine suite in
`tests/fake_engine_e2e.rs` covers their engine and CLI wiring where a Unix
socket double suffices:

- **Live `run_agent`.** The production entry point reads `HOME` and attaches
  the calling terminal, so a live scenario would copy operator credentials into
  a test container and bind the harness's streams. The lifecycle is covered by
  contract tests with every port injected (`src/api/run_agent/run_tests.rs`)
  and by the host-mount binary run in `tests/fake_engine_e2e.rs`; see the live
  end-to-end coverage note in §9.1.
- **`list_containers` and `stop_container`.** `podbot ps` and `podbot stop`
  are exercised by contract tests through the injected
  `ContainerLifecycleClient` (`src/api/containers/tests.rs`), by the
  orchestration BDD scenarios in `tests/features/orchestration.feature`, and
  end to end through the binary against the Unix-socket Docker API double
  (`tests/fake_engine_e2e.rs`). The behaviour under test — managed filtering,
  ownership refusal, already-stopped handling — is decided entirely by values
  the client returns, so a live container adds no observable contract. A
  real-container scenario belongs to `run_agent`'s sandbox lifecycle, not to
  these two listing and stop adapters.
- **Full `run_token_daemon` refresh cycle.** The daemon's unmanaged and
  missing-mount refusals run through the binary against the fake engine
  (`tests/fake_engine_e2e.rs`). A refresh or cleanup cycle needs a GitHub App
  token over HTTPS through Octocrab; the public boundary has no
  transport-injection seam for that client, so a fake engine alone cannot
  complete the cycle. The refresh loop, presence poller, and cleanup policy are
  covered by unit and run-level tests instead.

New behaviour that makes these paths depend on a live engine must add a
testcontainers suite; these exemptions cover the current contracts only. Any
container-touching behaviour that can be exercised against a real engine stays
under the testcontainers standard in §16.1.

Required structure for testcontainers-backed BDD suites:

- Name the scenario file `tests/bdd_<domain>_e2e.rs` and the helper module
  `tests/bdd_<domain>_e2e_helpers/` to distinguish it from any contract-level
  companion.
- Split helpers across `mod.rs`, `state.rs`, `container.rs`, `steps.rs`, and
  `assertions.rs`. `container.rs` owns the testcontainers wiring: image
  selection, setup script, socket resolution, and the Bollard client. The other
  files stay focused on scenario state and step definitions, in line with the
  layout in §16.
- Bundle the runtime, container, Bollard client, and container ID in a
  single fixture type (the canonical example is `SandboxBundle` in
  `tests/bdd_repository_cloning_e2e_helpers/state.rs`). The bundle's `Drop`
  must call `runtime.block_on(container.rm())` so the `testcontainers`
  async-drop helper has a live reactor.
- Keep socket selection pure: pass the configured host, the runtime directory,
  and socket availability into the resolver, reading the variables through the
  injected `mockable::Env` and supplying `DefaultEnv` at the suite's
  composition root. The canonical policy lives in
  `tests/test_utils/docker_socket.rs`.
- Run each scenario in an isolated child process. `testcontainers` reads
  `DOCKER_HOST` when it constructs its client and exposes no public injection
  seam, so the first scenario step re-executes the current libtest case with
  `Command::env` carrying the resolved endpoint and then skips the parent case
  via the `@allow_skipped` tag. The parent requires the exact selected test
  line, a clean one-test libtest summary, and one completion marker emitted by
  the final step, so a zero-test, wrong-scenario, skipped, or failed child
  cannot masquerade as success. Never mutate the parent process environment,
  and do not describe a `OnceLock` as making such a write safe. Continuous
  integration runners with Docker pre-installed and developers with rootless
  Podman both pick the right socket without manual configuration.
- Construct the Bollard `Docker` client against the same socket the fixture
  resolved, so production exec calls route through the live container.
- Pin the image tag (do **not** rely on `latest`) and prefer a small image
  with the required tools pre-installed; bake any setup the production path
  expects (helpers, configuration files, prepared remotes) into the container
  during start, not into the production code under test.

Reach for testcontainers even when the live container makes the test slower.
Behavioural coverage is the place to spend that cost.

For the canonical implementation, see `tests/bdd_repository_cloning_e2e.rs`,
the helper module under `tests/bdd_repository_cloning_e2e_helpers/`, and the
feature file at `tests/features/repository_cloning_e2e.feature`.

### 16.2. Contract-level BDD as supplementary coverage

A mocked `ContainerExecClient` suite is permitted **only** as a supplement to a
testcontainers-backed suite, and only for assertions that cannot be reproduced
through a live container — for example, exec exit codes that real Git will not
produce, error-mapping paths gated on specific daemon responses, or validation
paths that fail before any exec runs and therefore do not need an engine at all.

When adding contract-level coverage:

- The corresponding behavioural slice must already have (or gain in the same
  change) a testcontainers-backed suite covering its observable workflows.
- The contract-level suite must not duplicate any scenario the testcontainers
  suite already covers; it should focus exclusively on paths the live container
  cannot reach.
- The scope and rationale for keeping a scenario in the contract-level suite
  must be recorded in the relevant ExecPlan, naming each scenario and why a
  real container cannot exercise it. "Slower to run" is not a sufficient reason.

The repository-cloning slice illustrates the split: the contract-level
scenarios in `tests/bdd_repository_cloning.rs` cover input validation that
short-circuits before exec and the "branch verification failure" path, which
depends on an exec exit code that `git clone --branch X --single-branch` will
not produce against a real filesystem remote. The behavioural workflows —
successful clone and clone-time exec failure — live in the testcontainers suite
described in §16.1.

## 17. Git identity subsystem

The `git_identity` subsystem propagates host Git identity (`user.name` and
`user.email`) into a running container before repository operations need to
create commits. The implementation deliberately splits host inspection from
container mutation, so each side can be tested independently and reused by the
API orchestration layer.

This subsystem spans three internal layers:

- `src/engine/connection/git_identity/host_reader.rs` reads host Git config.
- `src/engine/connection/git_identity/container_configurator.rs` converts the
  host values into `git config --global` exec calls inside the container.
- `src/api/configure_git_identity.rs` provides the orchestration entry point
  that library callers use when they need podbot to apply the host identity to
  a specific container.

### 17.1. Module layout

```plaintext
src/api/
+-- configure_git_identity.rs    # API orchestration entry point and API params

src/engine/connection/git_identity/
+-- mod.rs                       # Re-exports and git_identity_exec_failed helper
+-- host_reader.rs               # HostCommandRunner, SystemCommandRunner,
|                                #   HostGitIdentity, read_host_git_identity
+-- container_configurator.rs    # configure_git_identity, GitIdentityResult,
|                                #   IdentityCompleteness, set_git_config
+-- tests.rs                     # Unit tests for host-side Git config reading

tests/
+-- features/git_identity.feature            # Behavioural scenarios
+-- bdd_git_identity.rs                      # Scenario harness
+-- bdd_git_identity_helpers/                # Steps, assertions, and state
```

### 17.2. Boundary and public entry points

The subsystem has one Application Programming Interface (API)-level entry point
and several engine-level collaborators:

- **API entry point**: `configure_container_git_identity`. Its full signature
  is:

  ```rust
  configure_container_git_identity(
      &GitIdentityParams<'_, C, R>,
  ) -> PodbotResult<GitIdentityResult>
  ```

  The function lives in `src/api/configure_git_identity.rs`. This is the
  top-level function that callers use when they already have a container
  identifier, a connected exec client, and a host command runner.
- **Engine entry points**:
  - `read_host_git_identity(&impl HostCommandRunner) -> HostGitIdentity`
  - `configure_git_identity(runtime, client, container_id, identity) ->
    Result<GitIdentityResult, PodbotError>`
- **Error boundary**: missing host identity does not cross the boundary as an
  error. Only container exec failure is promoted to
  `PodbotError::Container(ContainerError::ExecFailed { .. })`.

This separation matters because the host-reading logic is synchronous and
side-effect-free outwith process spawning, while the container configuration
logic depends on the container engine and Tokio runtime ownership.

### 17.3. Key types and traits

- **`HostCommandRunner`**: trait abstracting `std::process::Command`
  execution, so tests can inject a mock runner without spawning a real process.
  It defines
  `run_command(&self, program: &str, args: &[&str]) -> io::Result<Output>`.
- **`SystemCommandRunner`**: production implementation that delegates to
  `std::process::Command`.
- **`HostGitIdentity`**: value object holding `name: Option<String>` and
  `email: Option<String>` read from the host.
- **`GitIdentityResult`**: outcome enum returned by both the engine and API
  entry points.
  - `Configured { name, email }` means both fields were written into the
    container.
  - `Partial { name, email, warnings }` means one field was written, and the
    warnings explain the missing host field.
  - `NoneConfigured { warnings }` means neither field was available on the
    host and the container was left unchanged.
- **`GitIdentityParams`**: API-layer parameter object bundling the container
  exec client, host command runner, target container identifier, and Tokio
  runtime handle needed by the synchronous exec helper.

### 17.4. Execution flow

For screen readers: The following flowchart shows how
`configure_container_git_identity` reads host identity, classifies completeness
and delegates to the appropriate configuration path.

```mermaid
flowchart TD
    A["configure_container_git_identity_with_cancel(params, cancel)"] --> B["read_host_git_identity(host_runner)"]
    B --> C["GitIdentityExecutor::configure(identity)"]
    C --> D["classify_identity(identity)"]
    D -->|Complete| E["configure_complete_identity"]
    D -->|Partial| F["configure_partial_identity"]
    D -->|None| G["GitIdentityResult::NoneConfigured"]
    E --> H["set_git_config user.name"]
    E --> I["set_git_config user.email"]
    F --> J["set_git_config for present fields only"]
    H & I --> K["GitIdentityResult::Configured"]
    J --> L["GitIdentityResult::Partial"]
```

_Figure 3: Git identity configuration execution flow._

### 17.5. Integration points

The subsystem integrates with the rest of podbot at these boundaries:

- **Container exec subsystem**: `set_git_config` builds an `ExecRequest` with
  `ExecMode::Detached` and delegates to `EngineConnector::exec`, or to
  `EngineConnector::exec_with_cancel` when the executor carries a cancellation
  token. That keeps Git configuration on the same execution path as other
  container commands and centralizes exit-code and cancellation handling.
- **API orchestration layer**: `configure_container_git_identity` composes the
  host-reading and container-writing halves.
  `configure_container_git_identity_with_cancel` passes the daemon's
  cancellation token through `GitIdentityExecutor`. This keeps the public call
  surface small and prevents library callers from manually stitching together
  the engine pieces.
- **Repository orchestration sequence**: callers should invoke the subsystem
  after the target container exists and before repository operations need to
  create commits. The subsystem does not clone repositories or configure
  authentication; it only ensures commit attribution inside the container.
- **Test harnesses**: unit tests validate host Git config parsing and
  container-side classification, while the Behaviour-Driven Development (BDD)
  scenarios verify the end-to-end orchestration contract, including multi-word
  names and failure propagation.

### 17.6. Dependency injection pattern

Following the project's dependency injection convention (see
[reliable-testing-in-rust-via-dependency-injection.md](reliable-testing-in-rust-via-dependency-injection.md)),
all external process calls are abstracted behind `HostCommandRunner`. The
container side similarly depends on the `ContainerExecClient` trait rather than
on a concrete Bollard client.

This yields three testing seams:

- host Git reads can be unit tested with a mocked `HostCommandRunner`;
- container mutation can be unit tested with a mocked `ContainerExecClient`;
- orchestration is exercised through the BDD harness.

The existing git-identity BDD suite drives orchestration through a mocked
`ContainerExecClient`. Treat that suite as contract-level coverage per §16.2:
behavioural coverage of the git-identity subsystem must move to a
testcontainers-backed suite, per the standard set out in §16.1, the next time
the subsystem is touched.

### 17.7. Error handling and warning semantics

- Missing host fields are not treated as errors. They produce `Partial` or
  `NoneConfigured` results with warning strings drawn from the
  `MISSING_NAME_WARNING` and `MISSING_EMAIL_WARNING` constants in
  `container_configurator.rs`.
- Host-side input/output errors, such as `git` not being installed on the host
  or `git config --get` returning a non-zero status, are normalized to `None`
  for the affected field.
- Container-side failures are strict. If `git config --global` returns a
  non-zero exit code, the subsystem raises
  `PodbotError::Container(ContainerError::ExecFailed { container_id, message })`
  via the `git_identity_exec_failed` helper in `mod.rs`.
- This asymmetry is intentional: missing identity should not block execution,
  but an explicit attempt to write the Git config inside the container must
  fail loudly when the container environment cannot honour it.

### 17.8. Extending the subsystem

When adding another identity field or related Git setting:

1. Add the field to `HostGitIdentity` in `host_reader.rs`.
2. Update `read_host_git_identity` to populate the new field.
3. Extend `GitIdentityResult` if callers need to observe the new field.
4. Update `classify_identity`, `configure_complete_identity`, and
   `configure_partial_identity` in `container_configurator.rs`.
5. Add a `MISSING_<FIELD>_WARNING` constant and include it in the relevant
   warning vectors.
6. Add or update unit-test cases in
   `src/engine/connection/git_identity/tests.rs` and
   `container_configurator.rs`.
7. Add BDD scenarios in `tests/features/git_identity.feature` and matching
   step definitions under `tests/bdd_git_identity_helpers/`.
8. Update this section and the user-facing contract in `docs/users-guide.md`.

## 18. Repository cloning subsystem

The repository cloning subsystem validates operator-supplied GitHub repository
coordinates, clones the repository into the sandbox workspace, and verifies the
requested branch before later orchestration uses the workspace.

It deliberately separates stable value objects from container execution. The
public API exposes only domain values, while engine modules own the container
client, runtime handle, `GIT_ASKPASS` path, and exec command construction.

### 18.1. Module layout

```plaintext
src/api/
+-- repository_clone.rs              # RepositoryRef, BranchName, WorkspacePath

src/engine/connection/repository_clone/
+-- mod.rs                           # RepositoryCloneRequest and clone flow

tests/
+-- features/repository_cloning.feature       # Behavioural scenarios
+-- bdd_repository_cloning.rs                 # Scenario harness
+-- bdd_repository_cloning_helpers/           # Steps, assertions, and state
```

### 18.2. Boundary and entry points

- **Stable API values**:
  `RepositoryRef`, `BranchName`, and `WorkspacePath` in
  `src/api/repository_clone.rs`. These types validate caller input without
  depending on container infrastructure.
- **Engine entry point**:
  `engine::clone_repository_into_workspace(runtime, client, request)` in
  `src/engine/connection/repository_clone/mod.rs`. This function is internal
  and receives the container exec client, runtime handle, target container,
  repository segments, branch, workspace path, and askpass helper path. The
  cancellable companion
  `clone_repository_into_workspace_with_cancel(runtime, client, request,
  cancel)`
  runs the same two commands while sharing a `CancelToken` with the token
  daemon; `None` preserves the uncancellable behaviour. Cancellation releases
  the host wait only and does not establish that in-container Git stopped (see
  §9.2).
- **Error boundary**: malformed repository, branch, and workspace values fail
  before exec with configuration errors. Clone or branch-verification failures
  cross the boundary as `PodbotError::Container(ContainerError::ExecFailed)`.

This keeps embedders on a stable, domain-only surface while allowing the
composition layer to wire container-specific details from configuration and
runtime state.

### 18.3. Key types and traits

- **`RepositoryRef`**: validates `owner/name`, rejecting empty segments, extra
  slashes, and segment-leading or segment-trailing whitespace.
- **`BranchName`**: validates that a branch remains non-empty after trimming.
  Branch syntax is otherwise left to Git and the remote repository.
- **`WorkspacePath`**: validates an absolute container workspace path before
  orchestration builds the clone request.
- **`RepositoryCloneRequest`**: internal engine request containing the validated
  domain values plus container-only fields such as `container_id` and
  `askpass_path`.
- **`ContainerExecClient`**: engine-owned port used by the clone helper to run
  detached exec commands without depending on a concrete Bollard client.

### 18.4. Execution flow

For screen readers: The following flowchart shows repository clone validation
and execution from caller input to branch verification.

```mermaid
flowchart TD
    A["Caller input"] --> B["RepositoryRef::parse"]
    A --> C["BranchName::parse"]
    A --> D["WorkspacePath::parse"]
    B & C & D --> E["Build RepositoryCloneRequest"]
    E --> F["git clone via detached exec"]
    F --> G["git -C workspace rev-parse --abbrev-ref HEAD"]
    G --> H["RepositoryCloneResult"]
```

_Figure 4: Repository cloning validation and execution flow._

### 18.5. Integration points

- **Configuration layer**: `workspace.base_dir` supplies the container
  destination and must remain an absolute path.
- **GitHub authentication**: the engine request carries the internal
  `GIT_ASKPASS` helper path and disables terminal prompts with
  `GIT_TERMINAL_PROMPT=0`.
- **Container exec subsystem**: clone and branch verification use detached exec
  requests so exit status handling remains consistent with other container
  operations.
- **Behavioural tests**: repository cloning BDD coverage follows the
  testcontainers-backed standard set out in §16.1. The end-to-end suite in
  `tests/bdd_repository_cloning_e2e.rs` exercises successful clone and clone-
  time exec failure against a real container; the contract-level companion in
  `tests/bdd_repository_cloning.rs` covers input validation that short-
  circuits before exec and the branch-verification-failure path that a real
  remote cannot reproduce (see §16.2).

### 18.6. Extending the subsystem

When adding another repository source or clone option:

1. Add or extend public value objects only for stable domain input.
2. Keep container IDs, runtime handles, clients, helper paths, and environment
   construction in engine or composition modules.
3. Add unit or property tests for new validation invariants.
4. Add BDD scenarios for user-visible success and failure paths.
5. Update this section, `docs/users-guide.md`, and any roadmap or ExecPlan that
   describes the changed clone contract.

## 19. CodeScene coverage belongs to main (CV-005)

`coverage-main.yml` is the only workflow in this repository that talks to
CodeScene. It runs on pushes to `main`, generates ratcheted coverage, and
uploads with `mode: upload`. No workflow a pull request can reach names the
upload action, invokes `cs-coverage`, puts `CS_ACCESS_TOKEN` in reach of a
process, or names the `codescene.io` host.

This is the estate rule `main-owned-codescene-coverage`, and it is a policy
rather than a gap. A pull request from a fork cannot read the repository's
secrets, so the changed-line check on that lane was a silent skip for exactly
the contributions least likely to have been measured already. On a branch it
put a second tool on the critical path: the uploader calls CodeScene's API and
refuses to run when the answer changes shape, and when the project stopped
returning a gates configuration that check failed every pull request here over
a defect in none of them. The pull-request lane keeps `generate-coverage` with
`with-ratchet: 'true'`, which gates on this repository's own baseline, needs no
token, and applies to forks too.

### 19.1. The publisher

A step of its own checks for the token. It has the id `codescene-token`, no
`env` and no `if:`, and its sole command is exactly
`echo "available=${{ secrets.CS_ACCESS_TOKEN != '' }}" >> "$GITHUB_OUTPUT"`.
GitHub evaluates the expression before the shell starts, so the check step's
shell receives only `true` or `false`, never the token, and no script checked
out from the branch a dispatch names runs with it in reach. The only step that
receives the token is the upload, through the action's `access-token` input.
The upload step has the id `codescene-upload`, and it is guarded on
`steps.codescene-token.outputs.available == 'true' && github.ref == 'refs/heads/main'`,
and it passes `access-token: ${{ secrets.CS_ACCESS_TOKEN }}` directly. Nothing
else in the workflow binds or reads the secret, and no `env` on the job,
including the upload step's own, does. The upload action is composite, and a
composite action hands the calling step's `env` to every step nested inside it,
including the artefact and cache steps. The workflow also answers
`workflow_dispatch`, which can name any branch, so the ref test confines the
upload where the trigger filter cannot.

A skipped upload looks the same whatever skipped it, so a final step, guarded on
`if: always()`, writes one line to the job summary whenever it runs, for
example:

```text
operation=codescene_upload token_available=true ref_is_main=true upload_outcome=success
```

`token_available` is `true`, `false` or `unknown`; `ref_is_main` is `true` or
`false`; `upload_outcome` is the upload step's outcome, `success`, `failure`,
`cancelled` or `skipped`, or `not_run`. Every value is an expression result
from a closed set, so the line holds no secret and nothing a branch name could
inject. An operator reads the cause from it:

- `token_available=unknown`: the check produced no availability output,
  because an earlier step failed, the check step itself failed, or the run was
  cancelled before it; the upload did not run either.
- `token_available=false`: the secret is absent or empty, as on a fork or
  after a rotation.
- `ref_is_main=false`: a dispatch named another branch.
- `upload_outcome=skipped` with both inputs `true`: the upload was skipped for
  another reason, which the job's step conclusions show.
- `upload_outcome=failure`: the upload action failed.
- `upload_outcome=success`: the action exited successfully. That does not
  show that CodeScene accepted the report, which only CodeScene shows.

A run cancelled before the final step starts writes no record at all; the jobs
API then shows how far it got. The jobs API also gives the upload step's
conclusion for counting runs; this repository's CI has no metrics recorder.

The check step is deliberately not confined to `main`. Its shell never holds
the secret, so there is nothing for a branch to read. The residual risk is a
dispatcher who edits the workflow file itself on their branch, and only a
protected environment, not a condition in the file, stops that.

The check step is asserted positively, not only the absence of the old binding.
GitHub reads a missing step output as `''`, so with the check deleted the guard
stays well formed and the upload skips on every run, with nothing failing.

A Dependabot pull request merged by automerge with `GITHUB_TOKEN` fires no
`push` event, so that merge does not run this publisher. This is a known
exception: the next push to `main` publishes. No `schedule` trigger is added to
cover it.

The workflow declares a concurrency group without `cancel-in-progress`. A
cancelled publisher abandons both its upload and its ratchet baseline write, so
a run in progress always finishes. GitHub keeps at most one pending run per
group, and a run queued later replaces it, so a burst of pushes publishes the
last one queued. Pushes to `main` queue in push order in practice. GitHub does
not document that order as guaranteed: were two runs ever queued out of order,
the baseline would lag by one commit until the next push to `main` wrote a
fresh one. Each upload is attributed to the commit its run built, so a replaced
run leaves that commit unmeasured rather than mislabelled. The publisher checks
out the commit that triggered it rather than the branch head for the same
reason: coverage built from one commit must not be recorded against another.

### 19.2. The contract

`make test-workflow-contracts` runs `cv005-contracts check`, the shared
contract library in `leynos/shared-actions` (`packages/cv005-contracts`), from
a full commit named by `CV005_CONTRACTS_REF` in the Makefile, then
`tests/workflow_contracts/` through pytest, with Ruff format and lint checks
first. CI runs it as an unguarded step of its own early in `build-test`. A fix
to the rules is therefore a pin bump. The target needs `uv`, which fetches the
Python 3.13 the library runs under. The repository's one parameter is its
`repository` name in `.github/cv005.toml`.

The library holds the pull-request closure, the publisher's shape, the upload
guard, the token check, the retired installer checksum and its refresher
workflow, and the strict reading that refuses a duplicate key or a reader that
finds nothing. Its own suite proves each rule refuses the shape it exists to
refuse, so this repository keeps no copy of the readers or the refusal cases.
The modules that remain in `tests/workflow_contracts/` are:

| Module                     | Subject                                                        |
| -------------------------- | -------------------------------------------------------------- |
| `workflow_reading.py`      | Strict parsing, trigger forms, push filters and workflow files |
| `markdown_wiring_*.py`     | The Markdown gates' wiring into CI                             |
| `gitignore_test.py`        | The ignored coverage file the spelling gate writes             |
| `workflow_reading_test.py` | The reader, driven on documents this repository lacks          |

_Table 2: Workflow contract modules._

### 19.3. The uploader pin and its trust anchor

The publisher runs shared-actions `upload-codescene-coverage`, which pins the
cs-coverage CLI through its committed `cli-manifest.json`; that file names the
approved version and the archive's digest. The action rejects a non-empty
`installer-checksum` outright, so this repository passes no checksum input. The
`CODESCENE_CLI_SHA256` repository variable that used to feed it has no
consumer, and the `get-codescene-sha.yml` dispatch workflow that refreshed it
must not return. `archive-checksum` is not a renamed `installer-checksum`: it
could only repeat the manifest's digest, so it is not passed either. The shared
contract's retired-checksum clause refuses the input, the variable and the
workflow.

When an update moves the uploader pin, compare the action's `action.yml` inputs
across the old and new commits, because a repin drops an undeclared input with
only a warning.

## 20. Pin, budget and placement contract readers

Four reader modules turn the files in `.github/workflows/` into values that the
contracts in `scripts/tests/` assert against:

- `workflow_contracts.py` reads and parses the files and finds the
  shared-actions references.
- `workflow_commands.py` finds the steps that run a given command, with their
  guards.
- `workflow_coverage.py` covers the coverage steps, their watchdog and their
  cache reports.
- `workflow_placement.py` covers runner placement.

 This suite runs under `make workflow-contracts`, beside the CodeScene coverage
 suite that section 19 describes, and CI runs each as its own unguarded step.
 The readers are kept apart from their contracts for two reasons.

A reader can be wrong while no workflow is wrong, and a reader exercised only
against this repository's own files cannot show that: parametrized over four
correct documents it passes whether or not it discriminates anything.
Separating the reading lets a contract drive it with documents built in the
test, including shapes this repository does not contain and should never
contain.

The raw text also matters as much as the parsed value. A folded scalar whose
continuation is indented more deeply than its first line keeps the line break,
and the resulting `runs-on` carries a newline inside an expression GitHub
evaluates anyway. The parse tolerates it, so a reader returning only the parsed
value cannot refuse it.

Parsing refuses a mapping that declares a key twice, because PyYAML would
otherwise keep only the second of two `runs-on` lines. Workflow file suffixes
are compared case-folded, because GitHub runs `CI.YML` too. Every contract over
the real files also checks that its reader found something. The rules are
stated over whatever the workflows declare, so adding a job needs no test edit.
Every `leynos/shared-actions` reference names a full commit SHA; which commit
is Dependabot's to move, but it must descend from `c6125f1`, where `setup-rust`
began exporting `RUSTC_WRAPPER`. A constructed case proves the reader finds a
job-level reusable-workflow call.

`build-test`, on `ubicloud-standard-4`, and `coverage-upload`, main's only
cache writer, on `ubicloud-standard-2`, run on Ubicloud, and a pull request
from a fork falls back to `ubuntu-latest`, because a fork cannot obtain an
Ubicloud runner. Setting the repository variable `UBICLOUD_RUNNERS` to `off`
moves every run to the hosted pool; unset behaves as on. A pull request
Dependabot opened falls back too: hosted minutes cost nothing on a public
repository, and Dependabot opens many pull requests, which therefore build
cold. The condition tests the fork field or the pull request's author
(`github.event.pull_request.user.login`), not `github.actor`, because the actor
is whoever triggered the run, so a person pushing to a Dependabot branch would
flip the runner. Ubicloud's cache proxy is scoped by ref, so a pull request's
Ubicloud `build-test` reads a warm main scope only when a main job on Ubicloud
writes it; a fork's pull request restores a hosted cache that main no longer
refreshes, which is accepted because fork pull requests are rare here. An
Ubicloud runner is a self-hosted just-in-time runner, so GitHub's six-hour cap
for hosted jobs does not apply to it. Every job whose `runs-on` can select
Ubicloud therefore states its own `timeout-minutes`, which the same module
requires. `coverage-upload` has a provisional 45 minutes, held 15 minutes above
its 1,800 s cargo watchdog so the watchdog, not the ceiling, ends a stalled
run, and `build-test` at 55 minutes, twice its warm `standard-4` run of 27
minutes (run 36563787701). Neither may sit below the watchdog plus setup.
`build-test` is `standard-4` on a measured shortfall: its first warm run on
`standard-2` spent 19 minutes in lint and reached its 35-minute ceiling
mid-test (run 36559052173), against a hosted median of 14.8 minutes.

sccache keys on the compiler flags, so `coverage-upload` passes `setup-rust`
the same `rustflags` as `build-test`. After its upload it installs Whitaker and
runs `make warm-cache`, which compiles the profiles a pull request lints,
checks and tests, and runs no test. Both steps may fail without failing the
job. The warm-up step stops after 20 minutes, so a cold one cannot take the job
to its ceiling; sccache has saved each result built by then. A gate that starts
compiling a new profile adds its line to `warm-cache`.

Both coverage lanes also check the compiler cache after reporting on it, and
they do it through one local composite action,
`.github/actions/sccache-readers`, so the two lanes cannot differ. Each calls
it once, after its coverage step and under `always()`, passing `setup-rust`'s
`sccache-status` output as the action's `sccache-status` input. The action
reports `sccache --show-stats`, writes
`sccache --show-stats --stats-format json > sccache-stats.json`, and runs
`scripts/check_sccache_health.py --expect-location`, ported from Whitaker,
which fails the job only when the integration is structurally broken. That
means one of: the cache location is not the one this runner should use; sccache
handled no compile requests; every store failed; or every read failed. Isolated
read errors, write errors and timeouts only produce a warning: one failed store
costs one compile, and failing on it would make the lane as flaky as the cache
service. The calls run under `always()`, so a red lane is still judged, and the
coverage contracts assert the call after every coverage step.

The expected location depends on the runner. On a GitHub-hosted runner, where
Dependabot and fork pull requests run, `setup-rust` keeps the cache on local
disk, so the check expects `Local disk`. On any other runner it expects `ghac`,
the cache service, so an Ubicloud job that slipped to local disk still fails.

The one exception is a declared fallback: `setup-rust` gives sccache a startup
timeout and, if the server still will not start, clears the compiler wrapper,
raises a `sccache-fallback` annotation and sets its `sccache-status` output to
`fallback`. The health check would then report that nothing was wrapped and
fail a job the action had already annotated, so every reader of
`sccache --show-stats` stands down: the report, the JSON write and the health
check each carry the guard `always() && inputs.sccache-status != 'fallback'`,
so an uncached job prints no table of zeros and writes no `sccache-stats.json`,
and a notice step keeps the skip visible. Any other status, including the empty
one an older pin gives, still runs all three.
`scripts/tests/test_sccache_fallback_contract.py` holds the call, the step id
and status it passes, and the guard on every reader and the notice, and it
evaluates each reader's real `if:` for a `fallback` status and for a normal
one. The small evaluator, `scripts/workflow_condition.py`, is called as
`evaluate(expression, status)`: it takes the `if:` text and the value of the
action's `sccache-status` input and returns whether the step runs. It models
only `&&`, `||`, `==`, `!=`, `!`, `always()` and that one input. Anything else,
including any other context, a comparison of a boolean with a string (which
GitHub would coerce to numbers) and malformed syntax, raises
`UnmodelledExpressionError`, so a contract cannot pass vacuously. A contract
author lets that error fail the test rather than catching it.

Those contracts evaluate the guards themselves; they cannot make GitHub do it,
and `setup-rust` has no input that forces its fallback, which fires only after
a real 60 s sccache startup timeout.
`.github/workflows/sccache-readers-e2e.yml` closes that gap. It calls the same
action on a hosted `ubuntu-latest` runner once for each status a pin can give
(`fallback`, `started` and the empty output of an older pin), with a recording
`sccache` shim and a recording `python3` shim on `PATH` (the second runs the
real interpreter and logs its arguments, because the health check is a Python
script that leaves no other trace). The last step fails the leg unless, under
`fallback`, the `sccache` shim saw no call, no statistics file was written and
`check_sccache_health.py` did not run; and, under any other status, the shim
saw both reads, the statistics file exists and the log shows
`check_sccache_health.py --expect-location Local disk sccache-stats.json`, the
expectation for that hosted runner. The stray-reader contract that keeps lanes
from reading sccache themselves uses `reads_cache_statistics`, which matches
any whitespace between `sccache` and `--show-stats`; its own parametrized test
holds the single-space, double-space and tab forms, so the rule cannot pass
vacuously. The workflow runs only when the action, either caller workflow, the
workflow itself or `check_sccache_health.py` changes, and costs one hosted job
of about a minute per status.

### 20.1. sccache diagnostic logs

Both workflows supply `SCCACHE_LOG=debug` and a job-temporary
`SCCACHE_ERROR_LOG` path to `setup-rust` before it starts sccache. The shared
cache-reader composite runs after coverage with `if: always()`. The separate
`scripts/report_sccache_errors.py` step also has `if: always()` and
`continue-on-error: true`, so it prints a bounded, sanitized report on both
successful and failed jobs without changing the job result. Neither workflow
uploads the raw log.

### 20.2. Running the contracts

```bash
make workflow-contracts
```

The target formats and lints the registered `WORKFLOW_PY_SRCS` inventory. It
derives `WORKFLOW_PY_TESTS` from test files in that inventory and
`WORKFLOW_PY_DOCTESTS` from the remaining source modules, excluding
`conftest.py`. Pytest runs the registered tests and collects doctests from the
registered modules, so documented examples are executed. The target is part of
`make all`, and CI runs it as an unguarded step whose `run:` is asserted to be
exactly this command.

Ruff runs `--isolated` at a pinned version, so these files are checked the same
way wherever the target is invoked. The target uses Python 3.14, `pytest`,
PyYAML, and Hypothesis, supplied by `uv` at the pinned versions named in the
Makefile. Both pytest invocations install Hypothesis because
`scripts/tests/test_workflow_condition_properties.py` uses it to compare
`scripts/workflow_condition.py`'s `evaluate` with an independent model over
generated condition trees.

### 20.3. `of_type`, and why it is shared

`of_type(value, kind)` returns `value` when it has the expected shape and an
empty instance of `kind` otherwise. The four reader modules listed in section
20 use it.

**Scope.** Walking a parsed workflow document, and nothing else. A workflow is
a tree of `object`, and every step of a walk down it has to say what it
expected and what to do when the file says something else. Returning "an empty
one of those" keeps the walks flat and keeps a malformed file from raising out
of what reads like a query.

**Permitted production call sites.** The four reader modules listed in section
20 only. It is deliberately not exported for use in production code under
`src/`: swallowing an unexpected shape is the right behaviour when surveying a
configuration file and the wrong behaviour almost everywhere else, where the
unexpected shape is a defect that must remain visible.

**Composition.** It is a narrowing step inside a walk, never the last word. A
contract that cares whether a value was absent or malformed must check that
itself before or after the walk; `of_type` cannot tell those apart by design,
and a caller relying on it to do so has misread it. Where a shape genuinely
cannot be read, the reader raises `WorkflowReadError` rather than returning an
empty value, so that a refusal is distinguishable from an absence.

**Why not two copies.** The sweep before writing it found no equivalent in this
repository. The reader modules walk the same document shape, and two copies
would drift: the failure mode is one module tolerating a shape the other
refuses, which makes a contract's verdict depend on which module happened to
read the file.

## 21. Cancelling superseded pull-request runs

Every push to a pull request starts a fresh run of each gate. The run already
in flight is answering a question about a commit nobody will merge, and left
alone it holds a runner until it finishes, so the branch pays twice for one
answer. Every workflow a pull request can start therefore carries a concurrency
block:

```yaml
concurrency:
  group: ${{ github.workflow }}-${{ github.event.pull_request.number || github.run_id }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}
```

Three things matter, and each fails in a way nothing else would notice.

- **The group keys on the pull request.** For a pull request, a group
  built from `github.run_id` is unique to one run, so it matches no predecessor
  and cancels nothing while reading exactly like a concurrency control. A
  constant group is the opposite failure: every open pull request shares one
  queue, and the first push anywhere cancels the gates running everywhere else.
  In workflows that use this fallback, `github.run_id` appears after the
  pull-request number, which only non-pull-request events reach. Each
  non-pull-request run in those workflows therefore has a group of its own.
  GitHub keeps at most one pending run per group, so a shared group for
  dispatches would let a third dispatch replace a queued second one.
- **Cancellation is conditioned on the event.** A literal
  `cancel-in-progress: true` reads as the stricter setting and is a regression.
  In a workflow that uses this fallback, a push to `main`, a schedule, and a
  dispatch have no successor waiting. With its own group, such a run is neither
  cancelled nor replaced. `coverage-main.yml` is an exception: its
  `workflow_dispatch` runs share a group by `github.ref`, so a later pending
  run for the same ref can replace an earlier pending run.
- **The key is evaluated.** The group must read the pull request inside
  `${{ }}`. `group: github.ref`, or a quoted name inside an expression, is a
  constant that only looks like the context.

A superseded run ends with the conclusion `cancelled`. The Actions runs API
(`gh run list --workflow ci.yml --json conclusion,event`) shows how often that
happens on pull requests, which is the minutes this saves. A cancelled run on
any other event would mean the grouping has regressed.

`pull_request_target` workflows are out of scope. They run against the base
repository to carry a token, and the ones here automate pull-request
housekeeping rather than building, so cancelling one mid-flight is a hazard
with no minutes to win.

## Markdown formatting

Markdown follows the estate's `markdown-formatting-baseline` rule.

- `make fmt` rewrites Markdown with
  `mdtablefix --in-place --git --include-untracked --wrap --renumber --breaks
  --ellipsis --fences`,
  then runs `markdownlint-cli2 --fix "**/*.md"`.
- `make check-fmt` runs the same mdtablefix command with `--check` in place of
  `--in-place`, and fails when any file would change.
- `--git --include-untracked` selects the Markdown files Git tracks plus the
  untracked files Git does not ignore, so a new document is checked before it
  is staged.
- `.markdownlint-cli2.jsonc` carries the canonical markdownlint configuration.
  Keep its `config` entries and `ignores` globs; add repository-specific rules
  or globs beside them.
- CI installs mdtablefix 0.6.1 with the shared `install-mdtablefix` action
  before `make check-fmt`, and lints Markdown with
  `DavidAnson/markdownlint-cli2-action` over `**/*.md`.

Install mdtablefix 0.6.0 or later locally with
`cargo binstall --no-confirm mdtablefix@0.6.1`, or
`cargo install --locked mdtablefix@0.6.1`. Install markdownlint-cli2 with
`bun add --global markdownlint-cli2` or
`npm install --global markdownlint-cli2`.

## YAML lint

`make lint` runs `make yamllint` and `make actionlint` as prerequisites.
`make yamllint` runs `yamllint --strict` over every tracked `.yml` and `.yaml`
file, reading `.yamllint.yml`, which extends the estate base
`.yamllint-estate.yml` (a verbatim copy of the concordat canon; do not edit
it). The base ignores Helm chart templates (`**/charts/**/templates/`), so a
tracked file there is passed to yamllint but not checked, and a local `ignore`
in `.yamllint.yml` replaces that entry rather than adding to it. Run it from
the repository root, because yamllint resolves `extends` against the current
directory. `make actionlint` checks the GitHub Actions workflows, accepting the
runner labels in `.github/actionlint.yaml`, and runs ShellCheck over their
`run:` scripts when it is on `PATH`.

Install the tools locally at the versions CI uses:
`uv tool install yamllint==1.38.0`, and the `actionlint` 1.7.12 and
`shellcheck` 0.11.0 release binaries (a package manager's builds can differ and
change what the lint reports). CI installs the same pinned versions with the
`install-yaml-lint` action of `leynos/shared-actions` before it runs
`make lint`. The `YAMLLINT` and `ACTIONLINT` variables name the commands when
they are not on `PATH`.
