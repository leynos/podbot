# OrthoConfig v0.12.0 migration notes

This document records how podbot applied, reviewed, or dismissed every section
of the OrthoConfig migration guides between v0.8.0 and v0.12.0. The upstream
guides are vendored byte-for-byte; see
[OrthoConfig documentation provenance](ortho-config-doc-provenance.md) for
their source and hashes. This file is the repository-owned record and may be
edited.

## Scope

Podbot consumes OrthoConfig through the declarative merge primitives and the
process file-discovery helper. It does not derive `OrthoConfig`, generate a CLI
from it, use its documentation IR or agent context, publish Fluent catalogues,
or use the test-helper crate. Sections that affect only those surfaces are
recorded as not applicable with the evidence that keeps them out of scope.

## v0.9.0 migration guide

| Section                                    | Status           | Evidence or action                                                                                                       |
| ------------------------------------------ | ---------------- | ------------------------------------------------------------------------------------------------------------------------ |
| 1. Update dependency versions              | Applied          | `Cargo.toml` and `Cargo.lock` now resolve 0.12.0; no direct macro dependency is declared.                                |
| 2. Handle failed discovery explicitly      | Not applicable   | Podbot calls `ConfigDiscovery::candidates()` and applies its own selected-file policy; it never calls `load_first`.      |
| 3. Review YAML files and feature selection | Not applicable   | Podbot reads TOML only and does not enable the `yaml` feature.                                                           |
| 4. Expect clearer inheritance errors       | Not applicable   | Podbot does not use `extends`; each load reads one TOML file.                                                            |
| 5. Adopt hermetic discovery tests          | Applied, adapted | Discovery now receives a snapshot of the injected environment; configuration tests never mutate the process environment. |
| 6. Declare discovery beside configuration  | Not applicable   | Podbot has no derive; `ConfigDiscovery` is built explicitly in `src/config/loader.rs`.                                   |
| 7. Complete documentation for subcommands  | Not applicable   | Podbot does not use derived subcommand documentation.                                                                    |
| 8. Localize the whole parse path           | Not applicable   | Podbot has no Fluent catalogues or localized parse path.                                                                 |
| 9. Use dependency aliases and re-exports   | Reviewed         | The dependency is named `ortho_config`; `serde_json` and `toml` are consumed through its re-exports.                     |
| 10. Observe discovery safely               | Reviewed         | Podbot emits `tracing` but enables no OrthoConfig metrics feature and installs no recorder.                              |
| 11. Add agent-facing context               | Not applicable   | Podbot does not ship agent-context metadata.                                                                             |
| 12. Do not depend on proposed errors       | Reviewed         | Podbot wraps `OrthoError` and constructs only `OrthoError::Validation`; no absent-variant matching exists.               |

## v0.10.0 migration guide

| Section                                    | Status         | Evidence or action                                                                                                         |
| ------------------------------------------ | -------------- | -------------------------------------------------------------------------------------------------------------------------- |
| 1. Update dependency versions              | Applied        | Resolved graph is 0.12.0.                                                                                                  |
| 2. Expect explicit CLI values to win       | Verified       | Podbot's manual composer always pushes a supplied override; a new precedence test covers an override equal to the default. |
| 3. Re-key Fluent catalogues for IR 2.0     | Not applicable | No Fluent catalogues or documentation IR.                                                                                  |
| 4. Update `AgentContext` and `DocMetadata` | Not applicable | Neither type is constructed.                                                                                               |
| 5. Review boolean flag spellings           | Not applicable | Podbot's flags are handwritten clap arguments, not derived boolean flags.                                                  |
| 6. Adopt new capabilities                  | Not adopted    | Profiles, scoped discovery, per-field parsers, behaviour metadata and `ortho_l10n` have no consumer in podbot.             |

## v0.11.0 migration guide

| Section                                         | Status           | Evidence or action                                                                                                                                                                                 |
| ----------------------------------------------- | ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1. Update dependency versions                   | Applied          | Resolved graph is 0.12.0.                                                                                                                                                                          |
| 2. Name `renderer` in documentation-IR literals | Not applicable   | No documentation IR is built.                                                                                                                                                                      |
| 3. Supply a renderer contract on `AgentCommand` | Not applicable   | No agent context is built.                                                                                                                                                                         |
| 4. Review generated renderer metadata           | Not applicable   | No generated agent context or snapshots.                                                                                                                                                           |
| 5. Optionally declare how a command renders     | Not applicable   | No derived command metadata.                                                                                                                                                                       |
| 6. Collect bridge-cache metrics from the CLI    | Not applicable   | `cargo-orthohelp` is not used.                                                                                                                                                                     |
| 7. Run test subprocesses through shared helpers | Not applicable   | Podbot does not depend on `ortho_config_test_helpers`; it has its own test runner.                                                                                                                 |
| 8. Replace the Figment Jail helpers             | Not applicable   | No `figment::Jail` use.                                                                                                                                                                            |
| 9. Stop changing the process in tests           | Reviewed         | Configuration tests inject `mockable::Env`. One `DOCKER_HOST` mutation remains in the container e2e helper because `testcontainers` reads it at client construction and offers no in-process seam. |
| 10. Load with one injected environment          | Applied, adapted | `load_config_with_env` now snaps the discovery inputs from the injected environment; `load_config` keeps the process-backed source and its platform fallbacks.                                     |

## v0.12.0 migration guide

| Section                                        | Status         | Evidence or action                                                                                                                                                                   |
| ---------------------------------------------- | -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Update dependencies                            | Applied        | `ortho_config = "0.12.0"`; lockfile resolves 0.12.0.                                                                                                                                 |
| Check nested environment keys                  | Verified       | Podbot's own environment layer already merges siblings; `ENV_VAR_SPECS` rejects overlapping paths. A regression test covers sibling variables.                                       |
| Review CLI and key precedence                  | Verified       | The manual composer applies CLI last; existing and new tests cover nested merges, array replacement, and an override equal to the default.                                           |
| Handle missing required values                 | Not applicable | Podbot uses `ConfigError::MissingRequired` after its own merge; it does not match `MissingRequiredValues`.                                                                           |
| Update subcommand bounds                       | Not applicable | No typed subcommand loaders.                                                                                                                                                         |
| Check explicit configuration selectors         | Reviewed       | Podbot does not set `ConfigDiscoveryBuilder::env_var` or `add_required_path`. Its documented `--config` and `PODBOT_CONFIG_PATH` fallback policy is application-owned and unchanged. |
| 4. Review Windows path shapes                  | Not applicable | The supported CI target is Linux; podbot pins no injected working directory and does not use the selector policy.                                                                    |
| 5. Optionally check very deep `extends` chains | Not applicable | Podbot does not use `extends`.                                                                                                                                                       |
| 6. Correct nested `cli(...)` keys              | Not applicable | No derive CLI attributes.                                                                                                                                                            |
| Update metadata construction                   | Not applicable | No `DocMetadata`, `AgentCommand`, or profile metadata literals.                                                                                                                      |
| Update roff helper calls                       | Not applicable | No roff generation.                                                                                                                                                                  |
| Review generated documentation                 | Not applicable | No generated man pages, agent context, or documentation snapshots.                                                                                                                   |
| Adopt new capabilities                         | Not adopted    | Per-field environment parsers, structured output, profile redaction, skill-manifest validation, the Cargo template and Fluent isolation have no consumer.                            |

## Outstanding criteria carried from earlier rollouts

The v0.9.0 and v0.10.0 migration issues remained open when this work started.
The criteria that still applied were carried into this migration.

- Injected discovery: `load_config_with_env` previously threaded the injected
  environment through the `PODBOT_*` value layer and `PODBOT_CONFIG_PATH`, but
  `ConfigDiscovery` read the real process environment. It now snapshots only
  the discovery inputs (`XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `APPDATA`,
  `LOCALAPPDATA`, `HOME`, `USERPROFILE`) from the injected environment, so a
  fake environment neither reads nor falls back to the host's home directory.
  `load_config` keeps the process-backed source and its platform fallbacks.
- System-directory isolation: v0.12.0 adds `/etc/xdg` when `XDG_CONFIG_DIRS`
  is absent or contains no usable entries. Injected discovery now drops those
  implicit candidates, while keeping a system directory the caller names
  explicitly through `XDG_CONFIG_DIRS` and the candidates a caller names through
  `XDG_CONFIG_HOME`. A home such as `/etc` does not re-admit `/etc/xdg`; only
  its own `podbot/config.toml` and `.podbot.toml` candidates survive.
  Production discovery keeps the implicit system directory, matching v0.8.0.
- Empty location variables: v0.8.0 treated a set-but-empty
  `XDG_CONFIG_HOME`, `HOME`, `USERPROFILE`, `APPDATA` or `LOCALAPPDATA` as a
  base directory relative to the process working directory. v0.12.0 treats
  those values as unset. Production discovery wraps the process source in a
  compatibility adapter that maps an empty value back to `.`, preserving the
  pre-migration candidate list. Injected discovery keeps the v0.12.0
  empty-as-unset rule because an injected source does not own a working
  directory.
- Selected-file policy: the documented `--config` hint and
  `PODBOT_CONFIG_PATH` precedence, including fallback from a missing hint and
  the rule that a supplied hint suppresses `PODBOT_CONFIG_PATH`, is unchanged.
  Malformed and unreadable selected files remain errors rather than silently
  falling back to defaults.
- Isolation: configuration and discovery tests use injected `mockable::Env`
  values; no configuration test mutates the process environment.
- Feature boundaries: `cli`, `internal`, and library-only builds keep their
  existing surfaces. The `ortho_config` dependency still brings `clap` into the
  transitive graph; that is unchanged and documented in the design.
- MSRV: the declared floor is Rust 1.89.0, matching the release. The
  pinned nightly is unchanged because it already compiles the locked graph.

## Validation evidence

Code candidate: `07fca4e15182e10f211063a81f6699c828928c2c`.

The full gate suite ran at `b0a2c07`; the only later code change is the
test-only working-directory fix in `07fca4e`, revalidated with the focused
discovery suite and a full Clippy pass.

- Dependency resolution: `cargo update -p ortho_config --precise 0.12.0`
  removed the duplicate `cap-std 3.4.6` and its closure, moved `dirs` to 7.0.0,
  and left 199 other dependencies unchanged. `cargo metadata --locked` reports
  `ortho_config 0.12.0`, `ortho_config_macros 0.12.0` and `ortho_l10n 0.12.0`;
  inverse trees show `ortho_config` as the sole direct owner and the other two
  as transitive.
- Compile: `cargo check --all-targets --all-features` is clean.
  `cargo check --no-default-features` passes and reports only the pre-existing
  unused-dependency manifest warnings for `eyre`, `metrics`, `octocrab` and
  `tar`.
- Focused tests: 595 lib tests, 6 discovery integration tests, 9 loader
  integration tests, 15 image-resolution tests and 5 hosting-loader tests pass
  with no failures or ignores.
- CodeScene: `cs delta <merge-base> HEAD` reports no issues, and focused
  `cs check` reports a 10.00 code-health score for every changed source file.
- Full local gates:
  - `make check-fmt`: pass; 74 files unchanged.
  - `make markdownlint`: pass; spelling current, 0 Markdown issues.
  - `make nixie`: pass; all diagrams validated.
  - `make test-workflow-contracts`: 108 passed.
  - `make workflow-contracts`: 390 passed, 1 skipped.
  - `make lint`: pass; `cargo doc`, Clippy and the Whitaker suite are clean.
  - `cargo check --no-default-features`: pass.
  - No-default feature tests: `cli_feature_gating` 109 passed and
    `compile_contract` 114 passed.
  - Internal feature tests: 1043 passed, 0 failed, 4 ignored doctests; each
    ignored doctest is an engine example marked `ignore` because it needs a
    live container engine.
  - `make test` (all targets and features): 35 ordinary targets with 845
    passed, plus `compile_contract` 115 and `cli_feature_gating` 109; 0 failed
    and 0 ignored.
  - MSRV: `cargo +1.89.0 check --all-targets --all-features --locked` passes
    when run from outside the checkout.
  - `make audit`: pass, with seven allowed warnings for pre-existing
    unmaintained, unsound or yanked crates (`astral-tokio-tar`, `basic-toml`,
    `chrono`, `pin-utils`, `rustix`, `tokio` and `pin-project-lite`); none are
    introduced by the OrthoConfig upgrade.
- Inventory: ordinary all-features targets increase from 836 to 845 tests
  (three new unit tests and six new discovery integration tests); the nested
  `compile_contract` target stays at 115 and `cli_feature_gating` at 109. No
  baseline test is removed, ignored or filtered.
- CodeRabbit: the local review completed on `b0a2c07` with one minor finding
(the empty-discovery test did not control the process working directory). The
finding was valid and is fixed in `07fca4e`; the six discovery tests and Clippy
pass, and a follow-up review is retried after the service rate-limit window.
