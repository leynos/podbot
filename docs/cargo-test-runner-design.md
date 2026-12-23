# Supervised Cargo test runner design

- **Status:** Current implementation.
- **Scope:** Repository test execution through `make test` and its CI callers.
- **Primary audience:** Podbot contributors and maintainers.
- **Precedence:** Runner modules, `Makefile`, and workflow files define the
  executable contract. The [users' guide](users-guide.md) documents the
  operator interface; the [developer's guide](developers-guide.md) documents
  maintenance and recovery. The
  [issue 188 investigation](cargo-package-cache-investigation.md) records
  observations about the triggering Cargo lock condition. Preparation, reuse
  and coverage-entry decisions are recorded in
  [ADR 010](adrs/adr-0010-prepare-nested-cargo-before-timed-ui-verification.md).

## 1. Problem and goal

The compile-contract test harness can launch nested Cargo while an outer Cargo
test process is still alive. The original incident showed a nested process
waiting on the shared package-cache lock while its parent waited for the
harness. The exact Cargo lock cause remains unproven; see the
[investigation](cargo-package-cache-investigation.md). The runner separates
registered nested-Cargo builds from the lifetime of the Cargo process that
selected them, and provides bounded supervision when a child stalls.

The goal is to preserve the repository's Cargo test selection and failure
semantics while making nested test builds, process ownership, deadlines, and
diagnostics explicit. This design does not claim a Cargo toolchain fix or
establish the cause of the original lock wait.

## 2. Constraints and non-goals

- Use the shared default Cargo cache and allow Cargo's package-cache lock to
  serialize concurrent work. Do not create a separate `CARGO_HOME` or delete
  Cargo lock files.
- Start a selected nested test harness only after its Cargo `--no-run` build
  has exited and the runner has selected the exact current-build artefact.
- Preserve Cargo options, package and target selection, test filters, harness
  arguments, and the selected fail-fast policy.
- Bound preparation and verification with separate deadlines and clean up only
  processes owned by the runner. Do not terminate unrelated Cargo work.
- Keep diagnostics bounded and redact configured secret values. Sccache log
  excerpts must not upload or expose raw logs.
- Run preparation in the same environment as the verification or coverage
  entry point that follows it.

Diagnosing or changing Cargo's internal package-cache locking, replacing the
shared Cargo cache, and replacing the shared coverage action are non-goals.

## 3. Architecture and phase flow

`make test` passes Cargo flags and a timeout to `scripts/test_runner.py`. The
runner loads Cargo metadata, parses supported options, constructs a test plan,
and runs its phases in order. Ordinary package tests run first, documentation
tests follow, and registered nested-Cargo targets run last. Cargo's selected
fail-fast behaviour controls whether later work is skipped. Empty phases are
reported as skipped. The `--no-run` option compiles selected ordinary tests
without starting their harnesses.

The process boundary for a nested target is:

```mermaid
sequenceDiagram
    participant Runner
    participant Cargo
    participant Harness as Selected test harness
    Runner->>Cargo: Build one registered target with --no-run and JSON output
    Cargo-->>Runner: Exit status and artefact messages
    Runner->>Runner: Select artefact by package and target identity
    Runner->>Harness: Launch exact artefact after Cargo exits
    Harness-->>Runner: Exit status
```

Each target is built separately. Cargo's JSON `compiler-artifact` messages
provide paths for selection; package identity and target name prevent a stale
or unrelated executable from being run. The runner reconstructs the runtime
environment from the selected package and build messages before starting the
harness. Test filters and harness arguments are forwarded to that executable.

Doctests remain an ordinary Cargo phase because Cargo owns their harness
generation and execution. The runner does not translate them into registered
test executables.

### 3.1. Preparation and reuse

`--prepare-nested` parses the same Cargo and libtest arguments, resolves the
same metadata and target plan, and runs only the nested-target phase. It exits
successfully without building for `--no-run`, libtest `--list`/`--list=...`, or
a selection that reaches no registered harness. It cannot be combined with
`--supervise`. `make test` depends on `prepare-nested-tests`, which invokes
this mode through the same runner definition and `TEST_FLAGS` as verification;
a failed preparation stops Make before verification starts.

Preparation executes the real harnesses and trybuild fixtures into each test's
locked `ui-verification` tree, so Cargo fingerprints decide reuse and
invalidation. Distinct tests retain distinct generated `Cargo.toml` files.
Cargo invalidates affected artefacts when sources, dependencies, lockfile
entries, features, flags, toolchain or coverage settings change, while the
shared Cargo cache and compiler-admission wrapper remain in use.

### 3.2. Synchronous UI verification

The registered nested targets `compile_contract` and `cli_feature_gating` share
`tests/test_utils/ui_verification/mod.rs`. The runner still selects and
launches each harness after its outer Cargo build exits; inside that harness,
`run_cases` owns the synchronous trybuild lifetime and the MSRV/LLVM route. The
helper converts the package MSRV to its exact minimum toolchain selector:
`1.89` means `1.89.0`, while a declared patch remains exact. It never chooses
an ambient nightly or the newest installed patch. Both Rustup executable
lookups, the Cargo version check, and nested `RUSTUP_TOOLCHAIN` use this same
selector. Already provisioned tooling can therefore resolve without refreshing
a partial tracking channel. Missing tooling fails with an explicit installation
hint.

The boundary reads its inputs through an injected `mockable::Env` reader and an
injected iterator of process variables, selects compatible encoded flags, and
resolves Cargo and rustc from the same provisioned toolchain. Trybuild reads
the environment it inherits and offers no injection point, and a test must not
change its own process environment, so the parent re-executes the calling test
alone in a child copy of the test binary (`--exact`, `--nocapture`). The child
is started with `Command::env` setting `CARGO_ENCODED_RUSTFLAGS`, `CARGO`,
`RUSTC`, `RUSTUP_TOOLCHAIN`, a per-test `CARGO_TARGET_DIR` and a child marker;
every other inherited variable is left as it was. The calling test passes its
own `concat!(module_path!(), "::name")` so the child can select it. In the
child, `run_cases` constructs `trybuild::TestCases`, invokes the caller's
registration callback and drops the cases. Trybuild launches its nested
compilation during destruction, so registration must stay synchronous and must
not retain the cases. A panic in the child ends it with a failing status, even
when the calling test catches the unwind, and the parent panics with the
child's status and output, so the failure still propagates. The parent's
environment is never changed, so nothing needs restoring.

Each test's `CARGO_TARGET_DIR` is a deterministic path under `ui-verification`
beside Cargo’s integration-test temporary directory, keyed by the qualified
test name. This follows the build directory and any explicit target triple. The
parent creates the directory, takes an exclusive file lock and holds it until
the child exits. Trybuild derives its generated package directory and nested
Cargo target directory from Cargo metadata, so different tests compile in
parallel into separate trees while repeated runs of one test coordinate access
to a reusable warm tree. The operating system releases the lock if the parent
exits unexpectedly; under the supervised test runner, only the runner's owned
process tree can still hold a child after such an exit, and terminal cleanup
reaps that tree before the runner returns. A waiter may wait up to the default
3,600-second preparation budget for a cold sibling tree, while the active
runner's own whole-suite deadline (1,800 seconds for verification) still bounds
the run.

Encoded flags take precedence over ordinary flags. The private parser removes
only recognized development backend, frontend, linker and warning-policy
options; it retains compatible coverage instrumentation and path remapping,
plus trybuild's diagnostic flags. Unsupported or dynamic flag forms fail before
registration. Non-LLVM profile backend overrides and unqualified workspace
wrappers are rejected rather than silently bypassed. The coverage wrapper, its
private context, compiler-admission wrapper and profiling path remain intact;
the child's target context is redirected only to the per-test scratch
subdirectory under the parent of `CARGO_TARGET_TMPDIR`. The
[developer's guide](developers-guide.md) records the supported option forms and
provisioning commands.

`run_registration` is a private composition seam used by the child path of
`run_cases`: its factory, registration callback and explicit destruction run in
that order. The generic factory exists only to let the sibling boundary
contracts observe the same composition with a destructor probe; consumers must
not call it directly or retain factory output. The real fixture suites exercise
the public boundary, so the probe does not replace actual fixture execution.

This boundary and its private helpers belong only to the two UI consumers; they
are not general process or environment APIs. `scope_tests.rs` checks, from the
command's own `get_envs`, that the child is given the route variables and that
the coverage and admission wrappers and the profiling path are neither
overridden nor removed; it tests workspace-wrapper and profile-backend
rejection through an injected reader and an injected variable iterator, so no
test touches the process environment. Only the sibling scope and boundary
contracts may use its injected-reader builder and the fixed-executable
constructor. `boundary_tests.rs` checks profile policy through the
environment-reading boundary and the construct, register, drop order.
`toolchain_tests.rs` owns exact-selector and actual offline Rustup resolution
contracts; it passes the offline distribution endpoint only to the children
that resolution starts: the Rustup calls and the `cargo --version` check.

## 4. Process ownership and terminal outcomes

The supervisor records the pre-existing child-process snapshot before launch
and tracks the child process tree it starts. On POSIX it uses process groups
and child snapshots; on Windows it uses Job Objects with the existing fallback
cleanup path. Process-tree readers observe current state without refreshing it
implicitly. Cleanup applies only to the root and descendants owned by this
runner.

One monotonic deadline covers the runner's phases in either mode. Verification
defaults to 1800 seconds: an explicit `TEST_TIMEOUT` takes precedence over the
`PODBOT_TEST_TIMEOUT` environment fallback. Preparation defaults to 3600
seconds: `TEST_PREP_TIMEOUT` takes precedence over `PODBOT_TEST_PREP_TIMEOUT`.
Timeout returns status 124, and an interrupt returns 128 plus its signal
number. The supervisor retains the first terminal reason so later cleanup
outcomes do not replace the reason that stopped the run.

The standalone `--supervise` mode applies the same deadline and ownership
boundary to one supplied command. It does not split that command into Cargo
phases.

## 5. Diagnostics and sccache boundary

Periodic and terminal reports include the command, working directory, elapsed
time, process ancestry, toolchain details, and recognized Cargo cache or
target-lock owners and waiters. Reports are bounded and redact configured
secrets. They describe observed process and lock state; they do not prove a
Cargo-internal cause. Recovery guidance is in the developer's guide and the
issue 188 investigation.

CI configures temporary sccache error logs before server startup. An
always-executed reporting step emits bounded, sanitized excerpts and does not
change the test result or upload the raw log. This is diagnostic output for the
shared cache boundary, not a replacement for the runner's process report.

## 6. Coverage boundary

Both coverage workflows invoke the pinned shared `generate-coverage` action,
which runs plain libtest through `cargo llvm-cov` over test targets, including
the registered UI harnesses. Its build-only mode never executes trybuild
fixtures, so it cannot prepare the per-test nested trees by itself. The
workflow therefore runs the unguarded `make prepare-coverage-nested` step
immediately before the action.

`scripts/prepare_coverage_nested.py` runs `cargo llvm-cov show-env` with the
pinned tool version, applies the shared action's normalization (the
`llvm-cov-target` directory, plain-libtest `%m` profile signature, dropped
show-env-only variables, Cranelift backend overrides and unsets, and rejection
of a separate build directory), and invokes the runner's preparation mode with
the action's selected features. One preparation deadline, resolved from
`--timeout`, `PODBOT_TEST_PREP_TIMEOUT`, or the 3600-second default, covers both
`show-env` and the supervised runner. Expiry returns status 124. While the
supervised runner is active, a `SIGTERM` sent only to the wrapper is forwarded
to the runner, and the wrapper waits for the runner to exit so its interrupt
cleanup can finish. The action then reuses those trees during its timed fixture
run. The developer's guide records the active action pin and inputs.

The runner does not fetch dependencies. CI runs `cargo fetch --locked` before
the workflow contracts (including their real nested-Cargo reuse regression) and
before the runner's test and coverage preparation steps. The fetch is outside
the preparation and verification deadlines and process supervision, and the CI
job's time limit bounds it.

## 7. Validation and implementation map

The Make dry-run contract tests verify preparation ordering, shared selection
and flags, preparation/verification timeout precedence, failure propagation,
and coverage preparation's Cargo propagation. Workflow-contract tests keep CI
test lanes routed through Make, require coverage preparation immediately before
the coverage action, and reject direct `cargo test` workflow steps. Python
tests cover planning, target and artefact selection, phase ordering,
preparation diagnostics, coverage environment parity, and process cleanup. A
real Cargo/trybuild regression verifies warm reuse and invalidation for source,
dependency, lockfile, feature and compiler-flag changes. The Rust suite retains
the compile-contract tests that exercise the nested-Cargo boundary, including
distinct generated manifests for overlapping registrations.

Implementation is grouped by responsibility under `scripts/test_runner*.py`.
The private `test_runner_cargo_messages.py` module decodes Cargo JSON lines;
`test_runner_cargo.py` re-exports that parser and retains executable selection
and runtime-environment restoration. The process supervisor and its platform
helpers own subprocess lifecycle, while planning and selection modules remain
value-oriented. The workflow contract tests enforce the Make and CI entry
points. Update this document when those boundaries or their externally
observable contracts change.
