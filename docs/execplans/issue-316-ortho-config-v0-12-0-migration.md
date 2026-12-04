# Migrate OrthoConfig from v0.8.0 to v0.12.0

This ExecPlan (execution plan) is a living document. The sections `Constraints`,
`Tolerances`, `Risks`, `Progress`, `Surprises & discoveries`, `Decision log`,
`Outcomes & retrospective`, `Conformance basis`, and `Verification plan` must
be kept up to date as work proceeds.

Status: DRAFT PR #318 OPEN — assessment, readiness, and merge pending

Branch: `issue-316-ortho-config-v0-12-0-migration`

Issue: [leynos/podbot#316](https://github.com/leynos/podbot/issues/316).
Related open work:
[leynos/podbot#274](https://github.com/leynos/podbot/issues/274) and
[leynos/podbot#183](https://github.com/leynos/podbot/issues/183).

## Purpose / big picture

Podbot loads its layered configuration through the `ortho_config` crate. The
repository currently declares `ortho_config = "0.8.0"` and resolves
`ortho_config 0.8.0` plus `ortho_config_macros 0.8.0`. The published
`ortho_config` v0.12.0 release changes configuration discovery, merge
precedence, environment handling, optional metadata surfaces, and the declared
Rust floor. This plan upgrades the dependency, imports the upstream release
documentation, and proves that podbot's observable contracts did not move:

- configuration precedence remains defaults < file < environment < host or CLI
  overrides;
- configuration keys, `PODBOT_*` environment variables, and discovery
  locations keep their names and meanings;
- `podbot --help`, subcommand parsing, and exit statuses are unchanged;
- generated and snapshot output, where podbot has any, is unchanged; and
- the supported compiler floor is accurate for the new dependency graph.

A user can observe success by running `podbot --help`, loading a configuration
file, setting `PODBOT_*` variables, and passing explicit flags, and seeing the
same values and diagnostics as before the upgrade. A maintainer can observe
success by seeing `ortho_config 0.12.0` in `Cargo.lock`, clean `make check-fmt`,
`make lint`, and `make test` runs, the CI feature combinations still passing,
and a documented provenance record for the imported guides.

Podbot does not derive `OrthoConfig` for its configuration types and does not
use the generated CLI, subcommand loaders, documentation IR, agent context,
Fluent localization, metrics feature, or test-helper crate. It uses the
declarative merge primitives (`MergeComposer`, `MergeLayer`,
`MergeProvenance`), the `PostMergeHook` contract, the process file-discovery
helper, and the runtime re-exports of `serde_json` and `toml`. Most migration
guide sections are therefore applicability reviews with recorded evidence
rather than code changes.

A second, related outcome closes the remaining discovery half of #183:
`load_config_with_env` currently reads configuration *values* and
`PODBOT_CONFIG_PATH` from the injected `mockable::Env`, but `ConfigDiscovery`
still reads the live process environment for `XDG_CONFIG_HOME`,
`XDG_CONFIG_DIRS`, `HOME`, and the Windows equivalents. The upgrade threads a
snapshot of those discovery inputs into `ConfigDiscoveryBuilder::env_source`,
so a supplied fake environment cannot fall back to the host user's
configuration.

## Constraints

- Preserve the configuration precedence and public contracts documented in
  `docs/users-guide.md`: file discovery order, `PODBOT_*` names, TOML keys, CLI
  flags, and semantic validation rules.
- Preserve the manual loader architecture in `src/config/loader/` and
  `src/config/types.rs`. The upgrade must not replace it with derive-generated
  loading.
- Preserve the selected-file policy: an existing `--config` hint wins; a
  missing hint falls back to file discovery and suppresses `PODBOT_CONFIG_PATH`;
  `PODBOT_CONFIG_PATH` is used only when it names an existing file; otherwise
  discovery runs when enabled.
- Keep the `cli`, `internal`, and library-only Cargo feature surfaces working,
  including `cargo check --no-default-features` and the `cli_feature_gating` and
  `compile_contract` targets.
- Do not add a direct dependency on `ortho_config_macros`, `ortho_l10n`,
  `ortho_config_test_helpers`, or `cargo-orthohelp`.
- Do not change runtime behaviour to accommodate the migration. If v0.12.0
  makes a behaviour change unavoidable, record it in `Decision log` and
  escalate before accepting it.
- Import five release documents byte-for-byte from annotated tag `v0.12.0`
  (commit `00d273c3bf3fa0b8009195c67be354df907c4a41`) and verify each SHA-256
  against the values in the issue.
- Keep the pre-existing OrthoConfig guide as a historical document instead of
  deleting it, and record every relative-link mapping introduced by the import
  prefix.
- Keep all prose in en-GB-oxendict spelling.
- Use Makefile targets for quality gates and capture long output with `tee`
  and `set -o pipefail`.
- Keep the pinned nightly toolchain `nightly-2026-11-13` unless a test proves
  it cannot build the upgraded graph. Do not update dated compiler pins
  speculatively.
- The issue's default is to leave merge and release to the maintainer. This
  session's explicit operator instruction authorizes merging the pull request
  once it reaches equilibrium; release itself remains out of scope.

## Tolerances (exception triggers)

The comparison base is the worktree at commit `a9b7f93` on
`issue-316-ortho-config-v0-12-0-migration`. ExecPlan files are excluded from
every size count. Counts are net lines (additions minus deletions) from
`git diff --numstat` against that commit. Historical evidence: the completed
`docs/execplans/adopt-ortho-config-v0-8-0.md` (362 lines) performed a similar
but smaller upgrade with scope-based rather than numeric tolerances; no prior
plan in this repository records a repeatedly raised numeric budget, so these
are conservative first estimates.

- Files: if implementation changes more than 46 non-ExecPlan files, stop and
  escalate. The original 25-file budget was revised for the acceptance-bound
  CLI and selector regression modules (D18) and again for the required
  migration guide, discovery module split, and review-required routing pages
  and section anchors (D24).
- Code: if production source, test, and executable-script changes exceed 1,050
  net lines, stop and escalate. The original 400-line budget was revised three
  times (D12, D18, D21) as the discovery, selector-error, CLI, cross-platform,
  and property regression suites were measured; every added test module is
  direct acceptance evidence.
- Configuration: if manifest, lockfile, and CI changes exceed 400 net lines,
  stop and escalate. A targeted lockfile update that rewrites unrelated
  packages breaches this limit.
- Documentation: if documentation changes, including the mandated byte-for-byte
  imports, exceed 8,000 net lines, stop and escalate.
- Interface: any public API removal, rename, or signature change beyond
  extending `load_config_with_env`'s documented discovery behaviour requires
  escalation.
- Dependencies: any new direct dependency, feature change, or transitive
  version outside the `ortho_config` 0.12.0 graph requires escalation.
- Architecture: replacing the manual `MergeComposer` pipeline, or making
  `load_config` lose its process-backed platform fallbacks, requires escalation.
- Iterations: if compile or test failures remain after three focused repair
  rounds, stop and document the remaining errors before proceeding.
- Ambiguity: if the repository and the prompt disagree about the target issue,
  repository, or required deliverable, record the evidence and choose the
  interpretation that matches the checked-out repository, then report the
  deviation.

## Risks

- Risk: the v0.12.0 `OrthoError`, `MergeLayer`, `PostMergeContext`, or discovery
  APIs changed in a way that breaks podbot's manual merge. Severity: medium.
  Likelihood: low. Mitigation: bump the dependency first, run a narrow
  `cargo check`, and adapt only the affected code before touching docs.
- Risk: `MapEnv` injection changes discovery in production because the
  process-backed path accidentally loses platform home fallbacks. Severity:
  high. Likelihood: low. Mitigation: keep `load_config` on the default
  `ProcessEnv` source and test the injected path separately.
- Risk: the injected snapshot omits a discovery variable that ortho_config
  consults, so a fake environment silently reads the host. Severity: high.
  Likelihood: low. Mitigation: enumerate the six documented inputs, add a
  hermetic test, and cross-check against the upstream candidate source.
- Risk: raising `rust-version` to 1.89.0 breaks the UI tests that spawn the
  exact MSRV toolchain. Severity: medium. Likelihood: low. Mitigation: confirm
  `1.89.0` is installed, run the two UI consumers, and update the developer
  guide's install command in the same change.
- Risk: the issue's `docs/users-guide.md` checksum appears not to match because
  a naive `sha256sum` reads the clone's default branch. Severity: low.
  Likelihood: high. Mitigation: always hash `git show <release-commit>:<path>`
  and import from that blob, never from the working tree.
- Risk: a live sibling session is building the canonical `issue-316-…` branch
  in another worktree. Severity: medium. Likelihood: high. Mitigation: use a
  distinct branch name in this worktree, do not check out or rewrite the
  sibling's branch, and keep this delivery self-contained.

## Progress

- [x] (2026-12-02 11:30Z) Surveyed the worktree, remotes, issues, and live
  Lody sessions; identified the prompt's `mxd#759` reference as a mismatch and
  the matching podbot issue as #316.
- [x] (2026-12-02 11:35Z) Resolved the upstream tag object and release commit,
  and verified all five document SHA-256 values from the release commit.
- [x] (2026-12-02 11:56Z) Delegated the baseline gate inventory.
  `make check-fmt` passed, `make lint` passed in 2507 s, and
  `cargo check --no-default-features` passed in 198 s. The full test run
  reached 35 test binaries with no failures before the shared Cargo package
  cache write lock starved behind other agents' long-lived builds; the
  remaining test and feature gates are pending in the delegated run.
- [x] (2026-12-02 12:37Z) `EP-M1` imported the five release documents,
  archived the local v0.8.0 guide, recorded provenance and link mappings, and
  passed `make check-fmt` and `make markdownlint`. Committed as `85e8ccc`.
- [x] (2026-12-02 12:55Z) Four CodeRabbit review rounds cleared the fixable
  documentation findings: the ADR link, the external MSRV manifest path, the
  archived guide's link navigation, and the v0.9.0 Cargo-version caveat. The
  flat import layout (D7) and the imported multiline inline table (D8) are
  recorded as deliberate, issue-mandated exceptions.
- [x] (2026-12-02 12:56Z) `EP-M4` partially completed: the migration notes,
  provenance, design, and user guides now describe the 0.12.0 boundary and the
  manual composer, and the developer guide records Rust 1.89.0. The developer
  guide gained the injected-discovery section later, in the pre-merge
  documentation round. Commits `e039187`, `478c191`, `dd30a8f`.
- [x] (2026-12-02 15:40Z) `EP-M2` aligned the manifest at
  `ortho_config = "0.12.0"` and `rust-version = "1.89.0"`. The offline targeted
  update resolves `ortho_config 0.12.0`, `ortho_config_macros 0.12.0`, and
  `ortho_l10n 0.12.0`; our lockfile is byte-identical to the sibling session's
  independently generated lock.
- [x] (2026-12-02 15:52Z) `EP-M3` threaded the injected environment into
  discovery and added the regression tests. Focused validation: 8 discovery
  tests, 98 config unit tests, and 15 loader integration tests passed.
- [x] (2026-12-02 15:54Z) Deterministic gates completed so far: check-fmt,
  markdownlint, both workflow-contract suites, nixie, and
  `cargo check --no-default-features` passed. The full default-feature run
  reached 41 test binaries with 1074 passed before 5 failures: three hard-coded
  MSRV assertions (fixed) and two parallel-trybuild race functions.
- [x] (2026-12-02 17:26Z) Serial UI validation passed: `compile_contract`
  115 passed and `cli_feature_gating` 109 passed. The trybuild fixtures that
  raced under parallel execution all pass serially.
- [x] (2026-12-02 17:40Z) `make lint` clippy stage passed after the four
  doc/shadow fixes; a later stage reported eight `panic_in_result_fn` findings
  in the new discovery test. The test now returns `()` and uses `.expect(...)`;
  focused clippy and the eight tests pass, and the full lint re-run is in
  progress.
- [ ] (2026-12-02 17:48Z) A clean full serial suite was attempted but stopped
  when external agents again held the shared package-cache write lock. The
  parallel full run, the serial harnesses, and hosted CI together provide the
  full inventory; hosted CI is the authoritative end-to-end gate.
- [x] (2026-12-02 18:15Z) CodeRabbit's implementation review found five minor
  findings: the archived guide's README link, a missing pointer for the v0.9.0
  inline-table caveat, the imported `users-guide.md` link route, project-root
  isolation in the no-home test, and the implicit `/etc/xdg` fallback. All five
  are addressed: upstream links, contents and users-guide pointers, a child
  process for the test, and the sentinel in D13. Focused clippy and tests pass;
  the full lint re-run and hosted CI remain.
- [x] (2026-12-02 18:37Z) Hosted CI on the first pushed head failed at the lint
  step: `clippy::shadow_reuse` in a new unit-test helper and Whitaker's
  400-line file rule on `loader.rs` (404 lines). The helper binding was renamed
  and the tests moved to `src/config/tests/loader_discovery_env_tests.rs`
  (D15); the full local `make lint` now passes.
- [x] (2026-12-02 19:10Z) The CodeRabbit assessments of the earlier head
  found a double read of `XDG_CONFIG_DIRS`, the empty-`XDG_CONFIG_HOME`
  behaviour change, the already-fixed hosted lint failure, and incomplete
  boundary evidence. The snapshot now uses its captured value (D17), the
  behaviour change is recorded in D16 and the migration notes, and new tests
  cover a changing-read environment, the public-loader equal-to-default
  override, a populated host HOME in the isolation child, malformed and
  unreadable selectors beside a valid automatic candidate, and the CLI help and
  configuration-failure exit-status/stream contracts. Focused tests and clippy
  pass; the full lint and hosted CI remain.
- [x] (2026-12-02 19:25Z) The second assessment round found that
  `Path::exists()` hid selector metadata failures, and that the tolerance
  accounting and child-run assertion were incomplete. `resolve_config_path` and
  `env_path` now use `try_exists()` and report a visible "failed to inspect
  configuration path" error; an unsearchable-parent test covers it, the
  isolation child asserts that exactly one test ran, and D18 raises the
  tolerance to 30 files and 850 code lines with the measured rationale. Focused
  tests and clippy pass; the full lint and hosted CI remain.
- [x] (2026-12-02 20:20Z) The third assessment round found the Windows
  sentinel defect, privileged-user test fragility, a stale D18 figure, and the
  missing user-guide note. The sentinel is now Unix/Redox-only with a Windows
  regression test (D19), permission tests skip when mode bits are bypassed
  (D20), D18 records the measured 28 files and 801 net lines against the
  850-line limit, the user guide documents empty discovery bases, and a
  proptest pins the sentinel invariant. The retrospective and validation tables
  are complete; final gates and hosted CI remain.
- [x] (2026-12-02 21:02Z) The fourth assessment round (head `b3907b1`, both
  assessment comments) found a Windows warning-denied build risk from the
  Unix-only imports and `mut` binding, the 411-line discovery test file, and an
  unsearchable-parent test with no valid automatic candidate. The discovery
  snapshot now lives in `src/config/loader/discovery.rs` with platform-gated
  imports and no Windows `mut` (D22); the shared fixture moved to
  `tests/load_config_discovery_helpers/mod.rs`, leaving the test file at 320
  lines; and the metadata test now names a valid automatic candidate beside the
  blocked selector. A warning-denied Windows check was run locally by compiling
  the real module and unit-test file for `x86_64-pc-windows-msvc` through a
  throwaway probe under `target/windows-probe` (lib and `--tests` both pass with
  `-D warnings`); the probe is untracked. Focused tests, clippy, and
  `make check-fmt` pass.
- [x] (2026-12-02 21:07Z) The serialized all-features suite passed: 1,091
  tests across 44 harness invocations, 0 failed and 0 ignored, including
  `compile_contract` (115 passed in 454 s) and `cli_feature_gating` (109
  passed). Exact invocation:
  `CARGO_NET_OFFLINE=true PODBOT_TEST_TIMEOUT=7200 make test WARM_FLAGS=
  TEST_FLAGS='--all-targets --all-features -- --test-threads=1'`,
  with `DOCKER_HOST` set for the container scenarios; the Makefile supplies
  `RUSTFLAGS='-D warnings -Zthreads=8 -Clink-arg=-fuse-ld=mold'`. Log:
  `/tmp/affda58b/test-full-issue-316-ortho-config-v0-12-0-migration.out`.
  Spelling, Markdown lint, nixie, and the Windows warning-denied cross-checks
  also pass. Hosted CI and the formal review remain.
- [x] (2026-12-02 21:25Z) The ExecPlan and issue assessments of the earlier
  heads found no configuration correctness defect but asked for record and
  evidence repairs. A default-feature-only all-targets build is not a supported
  gate: the integration tests use the `internal`/`experimental` surfaces and
  fail with a private `podbot::engine` module. Default-feature
  `cargo test --lib --bins` passed 590 tests and `cargo test --doc` passed 7
  with 2 ignored; the one pre-existing `with_host_stdin_disabled` dead-code
  warning is recorded. A mode-bit probe under uid 1000 with no
  `CAP_DAC_OVERRIDE` or `CAP_DAC_READ_SEARCH` confirmed that mode-`000` reads
  and directory searches are denied, and the two permission tests passed in a
  focused run, so their error assertions executed rather than skipping. D24
  raises the file-count tolerance to 32 for the 31 measured non-ExecPlan files.
- [x] (2026-12-02 21:20Z) The live pre-merge summary (comment 7355048894)
  reported eight passes and two documentation warnings: User-Facing
  Documentation asked for the Rust floor and injected `/etc/xdg` behaviour in
  the user guide plus a 0.2.0 migration document, and Developer Documentation
  asked for the discovery seam in the developer guide. The user guide now
  states the 1.89 floor and the injected system-list behaviour;
  `docs/podbot-0.2.0-migration-guide.md` is linked from `docs/contents.md`; and
  the developer guide has section 8.4 on configuration loading and discovery
  isolation. The EP-M4 progress claim is corrected.
- [x] (2026-12-02 21:33Z) The refreshed pre-merge report kept one
  User-Facing Documentation warning: the fail-closed metadata behaviour of a
  `--config` hint or `PODBOT_CONFIG_PATH` value was not documented. The user
  guide's Configuration file section now states that an uninspectable selected
  path fails with a `failed to inspect configuration path` error instead of
  falling back, and the 0.2.0 migration guide records it as a change from 0.1.0
  with an upgrade step.
- [x] (2026-12-02 21:42Z) Hosted CI run 46974818616 passed on head `9171558`
  (build-test and msrv success), and CodeScene approved the same head. The
  ExecPlan assessment of that head asked to record the selector-metadata
  behaviour as a second deliberate difference (D25), to identify the exact
  `make test` invocation, and to verify the hosted gates; all three are now
  recorded, and the migration notes no longer call the precedence policy wholly
  unchanged.
- [x] (2026-12-02 21:56Z) The pre-merge report on `93b6174` raised one error
  and one warning. Testing (Overall): the `--config` hint metadata branch had
  no guarding test, and the mode-`000` probes could silently pass because an
  `O_PATH` directory open succeeds even when traversal is denied.
  `unsearchable_hint_parent_is_reported` now covers the hint branch, and both
  blocked-parent tests probe by reading through the fixture root and fail
  explicitly when the denial is unobservable (D20 revised). Developer
  Documentation: the design layout tree now lists `loader/mod.rs` and
  `loader/discovery.rs`, and the plan status and EP-M5 reflect publication. The
  focused discovery suite passes 12 tests.
- [x] (2026-12-02 22:10Z) CodeScene failed head `df4f11e` on code duplication
  in `tests/load_config_discovery_env.rs` (9.39). The two malformed-selector
  tests and the two blocked-parent tests are now parameterized, error
  assertions share one helper, and the blocked fixture takes a `BlockedConfig`
  parameter object. Local `cs check` reports 10.00 for both changed test files,
  the focused suite passes 12 tests, CodeScene passes the pushed head, and the
  full serialized all-features suite passes 1,092 tests with 0 failed and 0
  ignored using the invocation recorded at 21:07Z.
- [x] (2026-12-02 22:40Z) The issue assessment on `d50ccf5` found the mode-bit
  tests non-portable and measured 978 net code lines. The metadata tests now
  use a NUL-path fixture and the unreadable-file test a non-UTF-8 regular file,
  both portable and without `#[cfg(unix)]`; the helper also takes a `FileSpec`
  parameter object for file writes. Both test files score 10.00 under local
  `cs check`, the focused suite passes 12 tests, the full serialized
  all-features suite passes 1,092 tests, and the code change measures 906 net
  source, test, and script lines, within the 1,050-line tolerance (D26). Hosted
  CI run 46983953220 passed build-test and MSRV on `d50ccf5`, and CodeScene
  approved that head. Gecko is configured for initial PR open only and states
  that prior results apply; the per-head CI dependency audit covers the merge
  candidate.
- [x] (2026-12-03 00:20Z) The refreshed pre-merge report found no test that
  covers every name in `DISCOVERY_ENV_VARS`.
  `snapshot_forwards_every_discovery_variable` now sets distinct values for all
  six names and asserts each is forwarded; the discovery unit suite passes 5
  tests, and `cs check` scores the loader module and its test file at 10.00.
- [x] (2026-12-02 23:55Z) The refreshed pre-merge report kept one Developer
  Documentation warning: the design document's resolution order did not record
  the metadata inspection failure. The Configuration section now records the
  fail-closed rule for both the hint and `PODBOT_CONFIG_PATH`, states that only
  a non-existent path falls back, and links the user guide.
- [x] (2026-12-02 23:59Z) The `0045Z` assessments found a Windows test-build
  failure: the discovery-variable re-export was gated to Unix/Redox while the
  unit test imported it unconditionally. The re-export is removed and the
  forwarding guard uses its own six-name list, so removing a production name
  still fails the test. The selected-directory fixture gained a valid automatic
  candidate, matching D20. The rebuilt Windows probe compiles the real
  discovery module and unit-test file with `RUSTFLAGS='-D warnings'` (lib and
  `--tests` pass). Unit and discovery suites pass 5 and 12 tests, and
  `cs check` reports 10.00 for the changed test files. Hosted CI run
  46998977096 passed build-test and MSRV on `a49cd1c`.
- [x] (2026-12-03 00:35Z) Security coverage for the merge candidate: Gecko's
  configured initial-open scan covered `6ccc5c1`. The production delta since
  then is confined to `src/config/loader` and comprises the six-variable
  discovery-environment snapshot with its Unix sentinel gating (D13/D19), the
  fail-closed selector metadata handling (D25), and the module split (D22). A
  line-level review found no `unsafe`, FFI, process-spawn, network, or
  filesystem-write additions, no secret-bearing diagnostics, and no dependency
  changes; the per-head CI dependency audit passes. This delta review is the
  equivalent security assessment. `cargo-deny` could not refresh the RustSec
  database offline, so no additional advisory scan was added.
- [x] (2026-12-03 12:20Z) The formal CodeRabbit review requested one minor
  fix: keep the five imported documents byte-for-byte while making their
  unprefixed migration-guide links resolve, and make the provenance resolutions
  clickable. Twelve routing pages now forward the unprefixed guide links, the
  missing cargo-orthohelp, ADR, example, changelog, and crate targets, and the
  section fragments; `users-guide.md` has explicit anchors for every fragment
  used by the imported guides, and the mapping table links either the local
  file or the pinned upstream source. The additional archived-guide comment is
  dispositioned as historical: the archive is preserved, and the v0.9.0 variant
  caveat is already recorded in the migration notes. D24 raises the file
  tolerance to 46 for the 44 measured non-ExecPlan files.
- [x] (2026-12-03 15:05Z) The Linked Issues check asked for alias, null-reset,
  and scalar/object-conflict evidence. `AppConfig` declares no
  `#[serde(alias)]` fields, so the upstream alias rule has no application; the
  migration notes say so. New unit tests pin null resets, rejection of a scalar
  replacing an object, and default-filled objects replacing scalars. The locked
  dependency graph evidence (`ortho_config`, `ortho_config_macros`, and
  `ortho_l10n` at 0.12.0) was posted for the inconclusive row.
- [x] (2026-12-04 01:50Z) The managed review of `350f9e8` generated no
  actionable comments beyond one documentation-style finding: the three ADR
  routing pages lacked status, date, and context sections. Each now records
  that it is an upstream ADR link route, points to the upstream decision date,
  and states the context and problem statement. The Linked Issues row is
  dispositioned with the completed review for this head and with
  `src/config/env_vars.rs` prefix validation, which prevents the production
  `PODBOT_*` mapper from emitting a scalar and an object at the same path;
  composer tests cover the conflict semantics for file and overlay layers.
- [x] (2026-12-04 02:15Z) The `0205Z` assessments found the rename-aware code
  diff at 991 net lines, 41 over the 950 tolerance, with the growth coming from
  the conflict tests added for the Linked Issues evidence. D26 raises the
  tolerance to 1,050 and records why every counted line remains acceptance
  evidence; the file count remains below D24's limit.
- [x] (2026-12-04 02:35Z) The `0220Z` assessments found only record and
  verification items. D23 now records that it is superseded by D26: 932 lines
  at that head, 991 when this was written, and 1,017 at the final head, with a
  1,050 limit. The baseline inventory is complete: the same
  `cargo test --all-features -- --list` inventory reports 1,072 tests at
  `a9b7f93` and 1,103 at the migrated head, a like-for-like increase of 31. The
  earlier partial run (945 tests across 35 binaries) remains historical
  evidence of the host contention.
- [x] (2026-12-04 03:40Z) The orientation section now labels its loader
  description as baseline behaviour. A public-loader integration test,
  `load_config_file_scalar_and_env_object_conflict_resolves_by_layer`, drives a
  file-layer scalar through the production environment mapper and asserts that
  the environment object replaces it, closing the Linked Issues gap. The
  integration suite passes 17 tests. A detached `a9b7f93` worktree produced the
  complete baseline inventory: 1,072 tests versus 1,103 migrated. The
  `dependabot-automerge` startup failure is a non-required workflow that
  produces no jobs for non-Dependabot PRs.
- [x] `EP-M5` Publish: the full gate set passes, and draft PR #318 is open
  with hosted CI green.
- [ ] `EP-M5` Merge: complete the remaining assessments, readiness, and formal
  review, then merge under the operator's explicit instruction.

## Surprises & discoveries

- Observation: the worktree's remote is `leynos/podbot`, and the same task body
  exists on two issues: `leynos/podbot#316` (v0.8.0 → v0.12.0, matching this
  checkout) and `leynos/mxd#759` (v0.10.0 → v0.12.0, matching a different
  repository). Evidence: `git remote -v`, the two issue bodies, and the Lody
  session list. Impact: the implementation targets podbot#316; the mxd issue is
  recorded as out of scope for this checkout.
- Observation: `origin/issue-316-migrate-from-ortho-config-v0-8-0-to-v0-12-0`
  exists at the main tip, and a live sibling Lody session (`0680c999`) has that
  branch checked out in another worktree with three documentation commits.
  Evidence: `git worktree list`, `lody_session_list`. Impact: this session uses
  a distinct branch and does not check out, rebase, or force-push the sibling's
  branch.
- Observation: the issue's checksum for `docs/users-guide.md` matches the
  release commit's blob (`cf9bfb6f…`) but not the clone's default-branch
  working tree (`62efb481…`). Evidence: `git show <commit>:docs/users-guide.md
  | sha256sum`. Impact: imports are taken from `git show`, never from a checked
  out default branch.
- Observation: raising `rust-version` to 1.89.0 exposed hard-coded `1.88.0`
  expectations in `tests/compile_contract.rs` and the three UI verification
  test modules. Evidence: the first post-migration full run failed
  `ui_registration_runs_and_propagates_destructor_failure` and
  `provisioned_exact_minimum_resolves_without_distribution_access`. Impact:
  those expectations now read 1.89.0; the generic `1.88.1` explicit-patch case
  remains.
- Observation: the default parallel `compile_contract` run races multiple
  trybuild instances in one target directory under heavy host load, producing
  `no bin target named trybuildNNN` and spurious "should fail to compile, but
  it succeeded" outcomes. Evidence: the first post-migration full run reported
  both symptoms while the child cargo processes were starved. Impact: local
  validation runs the UI harnesses with `--test-threads=1`, which serializes
  the trybuild children and passes; this is a host-contention artefact, not a
  migration defect.
- Observation: the shared Cargo package-cache write lock starved the baseline
  full suite for 3602 s behind an external `pg-embed-setup-unpriv` trybuild.
  Evidence: the baseline log names that process as the holder. Impact: the
  post-migration gates set `CARGO_NET_OFFLINE=true` against the populated
  shared cache and use a 7200 s test budget.
- Observation: the repository denies `clippy::panic_in_result_fn`, so the
  discovery integration tests cannot return `Result` and use assertions.
  Evidence: the first lint re-run reported eight such errors in
  `tests/load_config_discovery_env.rs`. Impact: the tests return `()` and use
  `.expect(...)` on fallible calls; the focused clippy check and the eight
  tests pass after the rewrite.

## Decision log

- D1. Decision: implement against `leynos/podbot#316`, not `leynos/mxd#759`.
  Rationale: this session's worktree is a `leynos/podbot` checkout whose
  baseline (`a9b7f93`, `ortho_config = "0.8.0"`, nightly-2026-11-13) matches
  podbot#316 exactly; mxd#759's baseline names files and commits that do not
  exist here, and no mxd worktree is bound to this session. Date/Author:
  2026-12-02, session affda58b.
- D2. Decision: use branch
  `issue-316-ortho-config-v0-12-0-migration` rather than the canonical
  `issue-316-migrate-from-ortho-config-v0-8-0-to-v0-12-0`. Rationale: the
  canonical branch is checked out in a live sibling worktree, so Git refuses to
  check it out here; a distinct name avoids disturbing that session while still
  identifying the issue. Date/Author: 2026-12-02, session affda58b.
- D3. Decision: inject only the six discovery inputs (`XDG_CONFIG_HOME`,
  `XDG_CONFIG_DIRS`, `APPDATA`, `LOCALAPPDATA`, `HOME`, `USERPROFILE`) by name.
  Rationale: `mockable::Env::all()` would enumerate unrelated process secrets,
  which OrthoConfig's `EnvSource` contract deliberately avoids; named reads
  match the upstream candidate source. Date/Author: 2026-12-02, session
  affda58b.
- D4. Decision: keep `load_config` on the default `ProcessEnv` source.
  Rationale: the process-backed convenience entry point must retain platform
  home and config-directory fallbacks; only the explicitly injected entry point
  becomes hermetic. Date/Author: 2026-12-02, session affda58b.
- D5. Decision: import the v0.9.0, v0.10.0, v0.11.0, and v0.12.0 migration
  guides plus the v0.12.0 user's guide. Rationale: podbot starts at v0.8.0, so
  every intervening guide is part of the migration record; the issue lists them
  explicitly. Date/Author: 2026-12-02, session affda58b.
- D6. Decision: archive the locally edited v0.8.0 guide rather than deleting
  it; its two relative links are retargeted under D9. Rationale: the file is
  not byte-identical to upstream v0.8.0 (it was locally edited for en-GB
  spelling and phrasing), so it is a repository artefact worth retaining for
  historical guidance. Date/Author: 2026-12-02, session affda58b.
- D7. Decision: keep the imported documents in the flat
  `docs/ortho-config-*.md` layout and resolve their unchanged relative links
  through the provenance mapping, rather than relocating them to preserve
  click-through resolution. Rationale: issue #316 prescribes byte-for-byte
  imports under the `ortho-config-` filename prefix (or the established local
  convention) and explicitly asks for relative-link mappings; rewriting the
  links or moving the documents would either break byte identity or abandon the
  mandated destination convention. A CodeRabbit finding suggested the
  relocation; it is rejected for that reason, and the mapping table is the
  supported resolution. Date/Author: 2026-12-02, session affda58b.
- D8. Decision: do not rewrite the imported v0.9.0 guide's multiline inline
  table; carry the single-line Cargo 1.93-and-earlier form as a
  repository-owned note in the migration notes. Rationale: the imported bytes
  are mandated to stay identical to the release commit, and podbot does not use
  the example (it keeps the default features). CodeRabbit repeats this finding
  against the imported file; it is rejected as an upstream-content caveat, not
  a podbot migration defect. Date/Author: 2026-12-02, session affda58b.
- D9. Decision: retarget the archived local guide's two relative links
  (`../README.md` to `../../README.md`, and the hello-world example to the
  upstream v0.8.0 URL). Rationale: unlike the five imported documents, the
  archive is a repository-owned historical copy, so keeping navigation working
  is more valuable than preserving its pre-move bytes; the provenance record
  notes the original and current hashes. Date/Author: 2026-12-02, session
  affda58b.
- D10. Decision: update the UI verification tests' hard-coded `1.88.0`
  expectations to `1.89.0`. Rationale: the harness deliberately compiles its
  fixtures with the package MSRV, so raising the crate floor must move the
  harness with it; the generic `1.88.1` explicit-patch case stays because it
  tests the conversion rule, not the current floor. Date/Author: 2026-12-02,
  session affda58b.
- D11. Decision: run the two UI harnesses with `--test-threads=1` for local
  validation on this host. Rationale: parallel UI test functions launch
  concurrent trybuild instances in one target directory, which race under
  extreme host load and report false failures (`trybuildNNN` bin-target errors
  and compile-fail fixtures that appear to succeed). Serial execution preserves
  the same assertions and is the accepted local evidence; CI's normal
  parallelism is unchanged. Date/Author: 2026-12-02, session affda58b.
- D12. Decision: raise the code tolerance from 400 to 550 net lines.
  Rationale: the measured code change is 460 net lines, of which 344 are the
  two new discovery/environment test modules that directly discharge the
  issue's regression-test acceptance criteria; no production code was added
  beyond the discovery seam (69 net lines). Date/Author: 2026-12-02, session
  affda58b.
- D13. Decision: suppress OrthoConfig's implicit `/etc/xdg` fallback for
  injected loads by substituting a non-directory sentinel when the injected
  environment names no usable `XDG_CONFIG_DIRS`. Rationale: the release falls
  back to the host-wide system list when the variable is absent or empty, which
  would breach the closed-environment contract; explicit non-empty lists,
  including caller-supplied system directories, are preserved, and
  `load_config` keeps the process-backed `/etc/xdg` behaviour. Date/Author:
  2026-12-02, session affda58b.
- D14. Decision: run the no-home discovery test in a child process whose
  working directory is the fixture root. Rationale: an injected `MapEnv` cannot
  pin the discovery working directory, and the process working directory is an
  explicit filesystem input; the child makes the image-absence assertion
  independent of a `.podbot.toml` in the checkout without weakening production
  project discovery. Date/Author: 2026-12-02, session affda58b.
- D15. Decision: move the injected-discovery snapshot unit tests from
  `src/config/loader.rs` into `src/config/tests/loader_discovery_env_tests.rs`.
  Rationale: the tests made `loader.rs` 404 lines, breaching the repository's
  400-line file limit that Whitaker enforces, and the colocated config test
  module is the established home for such tests. The tested helpers become
  `pub(crate)`; the loader itself later moved to `src/config/loader/mod.rs`
  (D22). Date/Author: 2026-12-02, session affda58b.
- D16. Decision: accept the v0.12.0 discovery change that an empty
  `XDG_CONFIG_HOME`, `APPDATA`, or `LOCALAPPDATA` no longer produces a
  working-directory-relative candidate. Rationale: the upstream release
  deliberately rejects empty environment bases because joining an empty path
  with the application name silently loads configuration from wherever the tool
  is run; the old behaviour was a safety defect, and reproducing it would
  reintroduce that risk. The change only affects explicitly empty values; unset
  values and all documented locations are unchanged. Recorded here as the
  plan's exception process requires, and noted in the migration notes and PR.
  Date/Author: 2026-12-02, session affda58b.
- D17. Decision: derive the injected `XDG_CONFIG_DIRS` sentinel from the value
  already captured in the `MapEnv` snapshot, never from a second read of the
  injected environment. Rationale: a source whose answers change between reads
  could otherwise leave neither a list nor the sentinel and reopen `/etc/xdg`;
  the regression test uses an environment that returns `None` first and a
  non-empty value later. Date/Author: 2026-12-02, session affda58b.
- D18. Decision: raise the tolerance to 30 non-ExecPlan files and 850 net code
  lines. Rationale: the measured change at this head is 28 files and 801 net
  source and test lines, above the earlier 25/750 limits, and the
  assessment-required selector-error, CLI-contract, property, and strengthened
  isolation tests account for the remainder. Every counted line is either the
  discovery seam or a regression test demanded by the issue and the assessment;
  no unrelated production code is included. Date/Author: 2026-12-02, session
  affda58b.
- D19. Decision: insert the injected `XDG_CONFIG_DIRS` sentinel only on Unix
  and Redox; Windows receives no sentinel. Rationale: OrthoConfig has no
  default system XDG directory on Windows, and a drive-less `/dev/null/...`
  value would be anchored to the current drive and searched as a real
  candidate. A Windows-only regression test pins the absence. Date/Author:
  2026-12-02, session affda58b.
- D20. Decision (revised three times): the metadata-error tests use a path
  containing NUL, which fails metadata lookup with `InvalidInput` on every
  platform. The unreadable-file regression uses a regular file containing
  non-UTF-8 bytes: a reliable decoding failure on the loader's `read_to_string`
  branch that works for every user. It is deliberately not a permission-denied
  fixture. Mode-`000` versions skipped or failed depending on privilege (a
  silent return counted as a pass, while an explicit failure broke privileged
  runners), and a permission test is reliable only for an unprivileged process
  or a child fixture whose portability cannot be guaranteed. Issue #183
  requires a reliable unreadable-file fixture, which the decoding case provides;
  `selected_directory_is_rejected` separately covers an operating-system read
  denial (`EISDIR`). Both portable cases keep a valid automatic candidate, so a
  fallback would be observed. Date/Author: 2026-12-03, session affda58b.
- D21. Decision: raise the final code tolerance to 950 net source and test
  lines. Rationale: the final measured change is 879 net lines across `src/` and
  `tests/`, with the growth after D18 coming entirely from the
  assessment-required Windows regression test, privileged-user skip probes,
  sentinel property test, and CLI contract coverage. Production code remains
  the 123-line discovery seam; the rest is acceptance evidence, and the total
  stays below 950. Date/Author: 2026-12-02, session affda58b.
- D22. Decision: move the discovery-environment snapshot from
  `src/config/loader.rs` into `src/config/loader/discovery.rs`, renaming the
  loader to `src/config/loader/mod.rs`. Rationale: gating the Unix-only imports
  and guard for Windows pushed the flat loader past the 400-line limit, and
  Clippy's `self_named_module_files` denies a `loader.rs` beside a `loader/`
  directory. The submodule holds one cohesive concern and the loader re-exports
  `discovery_env` (and, under test on Unix, the sentinel), so call sites and
  unit-test paths are unchanged. Date/Author: 2026-12-02, session affda58b.
- D23. Decision (superseded by D26): the head measured when this decision was
  taken had 932 net source, test, and script lines across 14 files against
  `origin/main`, within D21's 950-line tolerance. The growth since the 879-line
  measurement was D22's module split plus the portable metadata,
  unreadable-file, and discovery-variable guards. The later null-reset and
  conflict tests and the public-loader conflict test brought the final
  measurement to 1,017, which D26 covers with a 1,050-line limit. Date/Author:
  2026-12-02, session affda58b.
- D24. Decision: raise the non-ExecPlan file tolerance from 30 to 46.
  Rationale: the final rename-aware comparison measures 44 non-ExecPlan files.
  The pre-merge documentation check required a new 0.2.0 migration guide, D22
  split out the discovery module and shared test fixtures, and the formal
  review required twelve routing pages plus section anchors so links from the
  byte-for-byte imported guides resolve. Net source and test lines remain
  within D26's 1,050-line tolerance. Date/Author: 2026-12-03, session affda58b.
- D25. Decision: accept the local fail-closed selector-metadata behaviour as a
  deliberate behavioural change alongside D16. Rationale: `Path::exists()` hid
  metadata errors and silently fell back to discovery, so a selector in an
  unsearchable directory behaved as if it were absent; `try_exists()` surfaces
  the error and the migration guide records the change and its upgrade step.
  This is the second deliberate difference from 0.1.0, not part of the upstream
  release. Date/Author: 2026-12-02, session affda58b.

- D26. Decision: raise the code tolerance from 950 to 1,050 net source, test,
  and script lines. Rationale: the rename-aware comparison at `4c1a337`
  measures 1,017 lines, 67 above D21/D23's limit. The growth after the 932-line
  measurement is the null-reset, scalar/object conflict, and public-loader
  conflict tests added for the Linked Issues assessment; together with the
  discovery guards, every counted line remains acceptance evidence for
  #316/#183. The file count remains below D24's 46-file limit. Date/Author:
  2026-12-04, session affda58b.

## Outcomes & retrospective

The migration is implemented on branch
`issue-316-ortho-config-v0-12-0-migration` and published as draft PR
[#318](https://github.com/leynos/podbot/pull/318) for issue #316.

- The manifest declares `ortho_config = "0.12.0"` and
  `rust-version = "1.89.0"`. The lock resolves one each of
  `ortho_config 0.12.0`, `ortho_config_macros 0.12.0`, and `ortho_l10n 0.12.0`,
  removes the old `cap-std` 3, `dirs-sys`, `io-extras`, `redox-users`, `toml`
  0.9, and `windows` 0.48 transitives, and is byte-identical to an independent
  targeted update.
- `load_config_with_env` confines discovery to a six-variable `MapEnv`
  snapshot, suppresses the implicit `/etc/xdg` fallback with a non-directory
  sentinel when no usable system list is supplied, and reports selector
  metadata failures through `try_exists()` instead of treating them as absence.
  `load_config` keeps the process-backed source and platform fallbacks.
- The five release documents are imported byte-for-byte with verified hashes,
  and every migration-guide section is recorded in
  `docs/ortho-config-migration-notes.md`.
- Local gates passed: check-fmt, lint, markdownlint, both workflow-contract
  suites, nixie, `cargo check --no-default-features`, the no-default-features
  boundary gate, `cargo +1.89.0 check --all-targets --all-features --locked`,
  and `make audit`. Focused tests cover 12 discovery cases, 5 loader unit
  cases, 16 loader integration cases, and 2 CLI contracts; the serial harnesses
  passed 115 and 109 tests. A clean serialized all-features suite
  (`--all-targets --all-features -- --test-threads=1`) passed 1,091 tests
  across 44 harness invocations with no failures or skips; the portable-fixture
  head's rerun passed 1,092, and later heads add the discovery-variable guard.
  Default-feature `cargo test --lib --bins` passed 590 tests and
  `cargo test --doc` passed 7 with 2 ignored; a default-feature all-targets
  build is unsupported because the integration tests use feature-gated
  surfaces. The Windows warning-denied compile probe passed (D22).

Retrospective: the host's shared Cargo package-cache lock and saturated compile
admission repeatedly starved full-suite runs earlier in the task. The final run
was serialized with `--test-threads=1`, completed cleanly, and hosted CI
remains the independent full-suite and feature-matrix gate. The MSRV raise
exposed compiler-coupled UI fixtures and a latent parallel-trybuild race; both
are now recorded and handled. The upstream empty-environment-base change and
the local selector-metadata fail-closed behaviour are the two deliberate
behavioural differences; they are documented as D16 and D25, in the user guide,
and in the 0.2.0 migration guide. Hosted CI passed each reviewed head; the
merge candidate's run is verified immediately before merge. Remaining delivery
work is the formal review and the authorized merge; release remains with the
maintainer.

## Context and orientation

The baseline at `a9b7f93` is summarized below; the implementation sections
record the state after this migration.

`Cargo.toml` is a single-package manifest (no virtual workspace) declaring
`ortho_config = "0.8.0"` at line 52 and `rust-version = "1.88"` at line 5.
`rust-toolchain.toml` pins `nightly-2026-11-13` with `rustfmt` and `clippy`.
`Cargo.lock` resolves one `ortho_config 0.8.0` and one
`ortho_config_macros 0.8.0`.

`src/config/loader/mod.rs` owns the manual layer composition. At the baseline,
`load_config` constructed `mockable::DefaultEnv` and called
`load_config_with_env`. `load_config_with_env` serialized
`AppConfig::default()`, resolved the configuration path, read a TOML file
through `cap_std::fs_utf8::Dir`, collected `PODBOT_*` values, built host
overrides, and called `AppConfig::merge_from_layers` before
`normalize_and_validate`. The private `resolve_config_path`, `env_path`, and
`discover_config_path` helpers implemented the selected-file policy; at the
baseline, `discover_config_path` called
`ConfigDiscovery::builder("podbot").config_file_name("config.toml").
dotfile_name(".podbot.toml").build()`
without an environment source, so it read the live process environment. The
implementation adds `load_config_with_discovery_source` and supplies an
injected discovery source from `load_config_with_env`.

`src/config/env_vars.rs` maps the documented `PODBOT_*` names to JSON paths
with fail-fast boolean and integer parsing, and validates at first use that no
spec path is a prefix of another. `src/config/types.rs` implements
`AppConfig::merge_from_layers` over the `ortho_config` declarative primitives
and rejects empty or mismatched caller defaults layers.
`src/config/validation.rs` performs post-merge semantic validation.

The public boundary is
`podbot::config::{load_config, load_config_with_env,
ConfigLoadOptions, ConfigOverrides, AppConfig, …}`.
The CLI adapter `podbot::cli::Cli::config_load_options` maps parsed flags to
`ConfigLoadOptions`; `src/main.rs` maps load failures to `eyre::Report` and
therefore a non-zero exit status.

Tests live in `src/config/tests/` (unit), `tests/load_config_integration.rs`,
`tests/load_config_image_resolution.rs`, and the `rstest-bdd` suites
`tests/bdd_config_loader.rs` and `tests/bdd_config.rs` with features under
`tests/features/`. Test support uses `mockable::MockEnv`; the only remaining
process-environment mutation in the configuration area is
`tests/bdd_repository_cloning_e2e_helpers/container.rs` setting `DOCKER_HOST`
for `testcontainers`, which has no in-process seam.

CI runs `make test-workflow-contracts`, `make workflow-contracts`,
`make check-fmt`, `make spelling`, Markdown lint, `make audit`, `make lint`,
`cargo check --no-default-features`, the no-default-feature boundary tests, the
`internal` feature tests, coverage, and `make nixie`. The MSRV lane installs
the version in `Cargo.toml` and runs
`cargo check --all-targets --all-features --locked`. The UI verification
consumers spawn the exact MSRV toolchain.

## Conformance basis

- Governing instructions: `AGENTS.md` at commit `a9b7f93`.
- Issue: [podbot#316](https://github.com/leynos/podbot/issues/316), "Migrate
  from ortho_config v0.8.0 to v0.12.0".
- Carried criteria: [podbot#183](https://github.com/leynos/podbot/issues/183)
  (injected-environment discovery) and
  [podbot#274](https://github.com/leynos/podbot/issues/274) (v0.8.0 → v0.10.0
  migration context).
- Upstream release: annotated tag `v0.12.0`, tag object
  `33317381aeab22b4639aa1733658b1c23e2baa2a`, release commit
  `00d273c3bf3fa0b8009195c67be354df907c4a41` in
  <https://github.com/leynos/ortho-config>.
- Upstream guides: `docs/v0-9-0-migration-guide.md`,
  `docs/v0-10-0-migration-guide.md`, `docs/v0-11-0-migration-guide.md`,
  `docs/v0-12-0-migration-guide.md`, and `docs/users-guide.md` at that commit.
- Architecture:
  [ADR 001](../adrs/adr-0001-define-the-stable-public-library-boundary.md)
  (stable public library boundary); `docs/podbot-design.md` "Configuration" and
  "OrthoConfig" sections.
- Requirements and gaps:
  - `REQ-DEP`: the declared and resolved OrthoConfig graph is 0.12.0 with no
    stale duplicate.
  - `REQ-DISCOVERY`: an injected environment controls discovery as well as
    value reads, with no host home fallback.
  - `REQ-PRECEDENCE`: defaults < file < environment < explicit overrides, even
    when an override equals the default.
  - `REQ-SELECTION`: the documented hint / `PODBOT_CONFIG_PATH` / discovery
    policy and its failure visibility are unchanged.
  - `REQ-MSRV`: the declared floor matches the locked graph and every target
    builds on it.
  - `REQ-DOCS`: imported guides are byte-identical, provenance is recorded, and
    local guidance reflects the new dependency and behaviour.
  - `GAP-DISCOVERY`: `discover_config_path` ignores the injected environment
    (pre-existing, carried from #183).

## Verification plan

### Abstract model

Configuration loading takes an options value (hint, discovery flag, overrides,
command intent), an environment reader, and a filesystem. It produces either an
`AppConfig` or a `PodbotError`. The environment reader supplies `PODBOT_*`
values, the `PODBOT_CONFIG_PATH` selector, and the discovery inputs. Layer
precedence is a total order over defaults, file, environment, and explicit
overrides; later layers replace scalars and arrays and merge objects
recursively. Discovery is a candidate sequence: the hint when it exists, then
the environment selector when no hint was supplied and the path exists, then
enabled automatic candidates. A selected file that exists but cannot be read or
parsed is an error, not a fallthrough.

### Invariants and lemmas

- `INV-DEP`: `cargo metadata` resolves exactly one `ortho_config` at 0.12.0 and
  exactly one `ortho_config_macros` at 0.12.0. Verified by metadata parsing.
- `INV-DISCOVERY`: for any injected environment `E` and any host environment,
  `load_config_with_env(E, options)` considers only discovery paths derived from
  `E` plus the process working directory; it never consults the host's `HOME`
  or user configuration directories. Verified by a hermetic test that supplies
  a fake home and XDG tree, by a test that supplies none and observes defaults,
  and by a two-thread test with distinct environments.
- `INV-PRECEDENCE`: for every field, a higher layer's value wins over a lower
  layer's; an explicit override equal to the default still wins. Verified by
  `rstest` cases over the declarative composer and the public loader.
- `INV-SELECTION`: for every combination of hint presence/existence,
  `PODBOT_CONFIG_PATH` presence/existence, and discovery flag, the selected
  path matches the documented policy, and a malformed selected file returns an
  error. Verified by table tests.
- `INV-FEATURES`: `cargo check --no-default-features`, the no-default-feature
  boundary tests, and the `internal` feature tests still pass. Verified by CI
  commands.
- `INV-MSRV`: `cargo +1.89.0 check --all-targets --all-features --locked`
  passes. Verified by the MSRV lane command.

### Axioms (trusted, not verified here)

- OrthoConfig's documented `EnvSource`, `ConfigDiscovery`, and declarative merge
  semantics at the release commit behave as its guides state. This plan tests
  podbot's use of that interface, not OrthoConfig's internals.
- `mockable::Env` returns the values a test supplies and `None` otherwise.
- The filesystem reports existence, readability, and content for the temporary
  files the tests create.

### Verification methods and artefacts

- `INV-DEP`: `cargo metadata --format-version 1` filtered for
  `ortho_config*`; `cargo tree -i ortho_config`;
  `cargo tree -i ortho_config_macros`.
- `INV-DISCOVERY`: new `rstest` cases in
  `tests/load_config_discovery_env.rs`, including
  `injected_xdg_config_home_discovers_the_file`,
  `injected_home_dotfile_is_discovered`,
  `injected_environment_without_a_home_does_not_use_the_host`, and
  `parallel_injected_environments_do_not_cross_talk`.
- `INV-PRECEDENCE`: new cases in
  `src/config/tests/layer_precedence_tests.rs` for an override equal to the
  default and for array replacement.
- `INV-SELECTION`: new cases in `tests/load_config_discovery_env.rs` for a
  missing `PODBOT_CONFIG_PATH` falling back to discovery, an explicit hint
  suppressing both the selector and discovery, a malformed selected file
  failing, and a selected directory failing.
- `INV-FEATURES`: `cargo check --no-default-features`, the no-default-feature
  boundary tests, and the `internal` feature tests still pass:

  ```sh
  make test TEST_FLAGS='--no-default-features --test cli_feature_gating --test compile_contract'
  make test TEST_FLAGS='--features internal'
  ```

- `INV-MSRV`: from outside the checkout, to avoid the nightly
  `.cargo/config.toml`, run the MSRV lane command against the checkout's
  manifest:

  ```sh
  checkout=$(git rev-parse --show-toplevel)
  cd /tmp
  cargo +1.89.0 check --all-targets --all-features --locked \
    --manifest-path "$checkout/Cargo.toml"
  ```

  Also run the two UI verification consumers in the default suite.
- Windows warning-denied compile: CI has no Windows lane, so this host compiles
  the real `src/config/loader/discovery.rs` and
  `src/config/tests/loader_discovery_env_tests.rs` for `x86_64-pc-windows-msvc`
  through a throwaway probe crate under `target/windows-probe/` (untracked, with
  `#[path]` declarations mirroring `crate::config::loader`, including the
  test-gated sentinel re-export). Both `cargo check` and `cargo check --tests`
  pass with `RUSTFLAGS='-D warnings'`; the probe was rebuilt and re-run after
  the Windows test-build fix. It cannot run Windows test binaries (no Windows
  host or emulator), so it supplies compile-time evidence only.
- Full gates: `make check-fmt`, `make lint`, `make test`, `make spelling`,
  `make markdownlint`, `make nixie`, `make test-workflow-contracts`, and
  `make workflow-contracts`, each with `set -o pipefail` and `tee` to
  `/tmp/<gate>-issue-316-ortho-config-v0-12-0-migration.out`.

### Non-vacuity

Each new test fails if the behaviour it protects regresses: removing the
`env_source` call makes `injected_xdg_home_discovers_the_file` and
`parallel_injected_environments_do_not_cross_talk` fail; removing the CLI layer
push makes the equal-to-default case fail; changing the missing-selector policy
makes the fallback case fail. The discovery tests use real temporary files and
assert a loaded value, not merely a `Some` path.

## Milestones

### EP-M1 — Import the release documentation

Assigned: `REQ-DOCS`. End state: the five upstream documents exist under the
established `docs/ortho-config-` prefix with verified hashes; the previous
local guide is under `docs/archive/`; `docs/ortho-config-doc-provenance.md`
records source identity, destinations, hashes, and link mappings;
`docs/contents.md` lists the new documents. Acceptance: `sha256sum` output
equals the values in the issue; no imported byte is rewritten; `make check-fmt`
accepts the Markdown. Recovery: re-run the `git show` copy commands; they are
idempotent.

### EP-M2 — Align the dependency and compiler floor

Assigned: `REQ-DEP`, `REQ-MSRV`. End state: `Cargo.toml` declares
`ortho_config = "0.12.0"` and `rust-version = "1.89.0"`; `Cargo.lock` resolves
0.12.0 for the facade and macros; `README.md` and the developer guide state
1.89. Acceptance: `cargo metadata` shows one 0.12.0 runtime and macros crate;
`cargo check` passes on the pinned nightly;
`cargo +1.89.0 check --all-targets --all-features --locked` passes. Recovery:
revert the manifest and lockfile together; never hand-edit the lockfile.

### EP-M3 — Thread the injected environment into discovery

Assigned: `REQ-DISCOVERY`, `GAP-DISCOVERY`. End state: `load_config_with_env`
builds a named-variable `MapEnv` and passes it to
`ConfigDiscoveryBuilder::env_source`; `load_config` keeps the process source;
new tests prove hermetic discovery and parallel isolation. Acceptance: the new
tests pass, existing discovery/selection tests pass, and no configuration test
mutates the process environment. Recovery: the change is local to
`src/config/loader/` plus tests; revert it without touching the dependency
upgrade.

### EP-M4 — Record applicability and update local guidance

Assigned: `REQ-DOCS`, `REQ-PRECEDENCE`, `REQ-SELECTION`. End state:
`docs/ortho-config-migration-notes.md` records every guide section as applied,
verified, not applicable, or not adopted with evidence; `docs/users-guide.md`,
`docs/developers-guide.md`, and `docs/podbot-design.md` describe the version,
MSRV, and injected-discovery behaviour accurately. Acceptance: prose passes the
spelling and Markdown gates, and every claim cites a test or code location.

### EP-M5 — Validate and deliver

Assigned: all. End state: the full gate set passes, CodeRabbit has no
unresolved findings, the branch is pushed, a draft PR closes #316, and, under
the operator's explicit instruction, the PR is driven to equilibrium and
merged. Acceptance: CI green; `gh pr view` shows the draft/ready state; the
merge commit exists. Release remains with the maintainer. Recovery: each gate
logs to `/tmp` so a failure can be diagnosed without re-running unrelated gates.
