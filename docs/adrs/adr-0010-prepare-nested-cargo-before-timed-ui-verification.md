# Architectural decision record (ADR) 010: Prepare nested Cargo builds before timed UI verification

## Status

Accepted (2026-12-23): Add a required, feature-matched nested-Cargo preparation
phase before timed UI verification and coverage measurement.

## Date

2026-12-23.

## Context and problem statement

Registered UI harnesses (`compile_contract` and `cli_feature_gating`) execute
trybuild fixtures that launch nested Cargo builds. After per-test scratch-tree
isolation, each fixture compiles its own dependencies and the full suite can
spend most of its 1,800-second deadline building those trees. On a cold target,
the warm-up can time out while the later verification pass succeeds, and the
previous warn-and-continue warm-up could hide an incomplete preparation behind
a green gate.

The repository also runs these suites through direct CI lanes and through the
shared coverage action. The coverage action's build-only mode never executes
trybuild fixtures, so it cannot warm their nested build trees. Preparation must
therefore run before each timed entry point with exactly the environment that
entry point will use.

## Decision drivers

- A failed preparation must fail the gate before timed verification starts.
- Preparation must match the verification pass's harness selection, features,
  toolchain, compiler flags, coverage settings, wrappers and build directory.
- Per-test trees must keep distinct generated manifests and stay reusable
  between runs without sharing writable manifests.
- Cargo fingerprints should decide reuse and invalidation; a repository-managed
  success marker would drift from the real build graph.
- The shared Cargo cache, compiler admission wrapper and normal libtest
  parallelism must be retained.
- Existing verification deadlines, diagnostics and failure propagation must
  stay unchanged.

## Requirements

- `make test` depends on a phony preparation target that invokes the runner's
  `--prepare-nested` mode with the same `TEST_FLAGS`, Cargo command, compiler
  flags, build jobs, wrappers and target directory as verification.
- The runner prepares only registered nested targets reached by the selection.
  `--no-run`, libtest `--list`/`--list=...`, and selections without a nested
  target are successful no-ops.
- Preparation has its own bounded budget: `TEST_PREP_TIMEOUT`, then
  `PODBOT_TEST_PREP_TIMEOUT`, then 3,600 seconds. Verification keeps its
  1,800-second default.
- Direct CI test lanes prepare through `make test`. Coverage lanes run a
  required `make prepare-coverage-nested` step immediately before the shared
  coverage action, using the action's feature inputs and normalized
  `llvm-cov-target` environment.
- A preparation failure propagates its status and prevents verification from
  starting. Offline preparation failures include fetch remediation.

## Options considered

- **Keep a best-effort warm-up in `make test`.** Rejected: a failed warm-up
  could still end in a green gate, and its success was not visible to the timed
  pass.
- **Use `cargo test --no-run` as the preparation step.** Rejected: it compiles
  the outer harness but never executes trybuild, so nested per-test Cargo trees
  remain cold.
- **Maintain a timestamp or stamp file for reuse.** Rejected: it cannot track
  feature, flag, dependency, toolchain and lockfile changes as accurately as
  Cargo's own fingerprints.
- **Prepare only the default feature set.** Rejected: the no-default-features
  and internal lanes select different harnesses, features and outputs.
- **Run preparation inside the coverage action.** Rejected: the shared action
  is pinned externally and its build-only mode does not execute fixtures.

## Decision outcome / proposed direction

The runner gains a preparation phase that reuses Cargo metadata, target
selection and nested-target execution. Rather than inventing a second selection
grammar, `--prepare-nested` parses the same arguments as a normal run, resolves
the same plan, and invokes only the nested-target phase. The Makefile calls it
as a prerequisite of `test` through one shared runner definition, so
preparation and verification cannot drift in Cargo, flags, features or build
directory. `warm-cache` also prepares both CI UI selections for the cache
writer.

Each UI child still receives its own deterministic `CARGO_TARGET_DIR` under
`ui-verification`, protected by an exclusive lock. Trybuild derives its
generated package and nested target directory from Cargo metadata, so two tests
never share a writable `Cargo.toml`. Preparation executes the real harnesses
and fixtures; Cargo fingerprints reuse valid dependency artefacts on later runs
and rebuild only affected trees when sources, dependencies, features, flags,
toolchain or lock inputs change. The UI-overlap regression runs two real
registrations concurrently and requires each tree's generated manifest to exist
at a distinct path. The real nested-reuse regression checks that unchanged
inputs preserve the nested Cargo artefacts and that changed inputs invalidate
them.

Coverage preparation calls `cargo llvm-cov show-env` with the same pinned tool
version and normalizes the result like the shared action: it uses the
`llvm-cov-target` directory, rewrites nextest's module signature to plain
libtest's `%m`, drops show-env-only variables, applies Cranelift backend
overrides and unsets, and rejects unsupported separate build directories. It
then runs the runner's preparation mode with the action's selected features.
The workflow invokes this step unguarded immediately before the action, so a
preparation failure stops the lane.

## Goals and non-goals

Goals: cold nested builds complete outside timed verification; preparation
matches verification; failures are actionable and never produce a green gate;
coverage and direct CI entry points prepare before timing starts; repeat runs
reuse valid trees and invalidate changed inputs.

Non-goals: changing production code, stored snapshots, trybuild fixtures or
expected diagnostics; replacing Cargo's cache or mutating it; changing the
shared coverage action; keeping an independent copy of manifest state in the
repository; removing `ui-verification` automatically while a build may still
use it.

## Migration plan

The Make targets, runner flag and coverage preparation script land together
with contract tests and documentation. Existing `make test` callers continue to
use the same `TEST_FLAGS`; preparation adds one prerequisite invocation and a
separate timeout variable. CI applies `cargo fetch --locked` before the
workflow contracts (whose real nested-Cargo reuse regression needs the locked
cache) and before both test and coverage preparation. No data migration is
required.

## Known risks and limitations

- Cold preparation can still exceed its bounded budget on a heavily loaded
  host; the failure reports the preparation stage and deadline instead of
  starting verification against an incomplete tree.
- Repeated runs and coverage preparation can consume substantial target-disk
  space. Operators may remove a build directory's `ui-verification` subtree
  only after all harnesses using that directory have exited; never unlink a
  live lock file.
- Coverage preparation depends on `cargo llvm-cov show-env` and the pinned
  action's normalization rules; parity tests must be updated if those rules
  change.
- Offline preparation still requires a prefetched Cargo cache; the runner
  reports how to run `cargo fetch --locked` rather than fetching implicitly.

## Outstanding decisions

No open decisions block this outcome. Future changes to the shared coverage
action's target selection or normalization rules require revisiting the parity
module and its contracts.

## Architectural rationale

Preparation belongs to the repository runner because it owns harness selection,
target resolution and process supervision. Cargo owns build-reuse correctness,
while explicit Make prerequisites make ordering and failure propagation visible
to both local and hosted callers. A separate coverage entry point is necessary
only because the pinned shared action has no preparation hook; deriving its
environment from `show-env` keeps preparation and measurement aligned without
modifying the shared action.
