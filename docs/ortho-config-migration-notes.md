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

| Section                                    | Status           | Evidence or action                                                                                                   |
| ------------------------------------------ | ---------------- | -------------------------------------------------------------------------------------------------------------------- |
| 1. Update dependency versions              | Applied          | `Cargo.toml` and `Cargo.lock` resolve 0.12.0; no direct macro dependency is declared.                                |
| 2. Handle failed discovery explicitly      | Not applicable   | Podbot calls `ConfigDiscovery::candidates()` and applies its own selected-file policy; it never calls `load_first`.  |
| 3. Review YAML files and feature selection | Not applicable   | Podbot reads TOML only and does not enable the `yaml` feature.                                                       |
| 4. Expect clearer inheritance errors       | Not applicable   | Podbot does not use `extends`; each load reads one TOML file.                                                        |
| 5. Adopt hermetic discovery tests          | Applied, adapted | Discovery receives a snapshot of the injected environment; configuration tests never mutate the process environment. |
| 6. Declare discovery beside configuration  | Not applicable   | Podbot has no derive; `ConfigDiscovery` is built explicitly in `src/config/loader/mod.rs`.                           |
| 7. Complete documentation for subcommands  | Not applicable   | Podbot does not use derived subcommand documentation.                                                                |
| 8. Localize the whole parse path           | Not applicable   | Podbot has no Fluent catalogues or localized parse path.                                                             |
| 9. Use dependency aliases and re-exports   | Reviewed         | The dependency is named `ortho_config`; `serde_json` and `toml` are consumed through its re-exports.                 |
| 10. Observe discovery safely               | Reviewed         | Podbot emits `tracing` but enables no OrthoConfig metrics feature and installs no recorder.                          |
| 11. Add agent-facing context               | Not applicable   | Podbot does not ship agent-context metadata.                                                                         |
| 12. Do not depend on proposed errors       | Reviewed         | Podbot wraps `OrthoError` and constructs only `OrthoError::Validation`; no absent-variant matching exists.           |

The v0.9.0 guide's `default-features = false` example is a multiline inline
table. Cargo 1.94 and later parse TOML 1.1 and accept it; earlier Cargo rejects
it. Podbot keeps the default features and does not use the example, but a
reader on an older Cargo can use the single-line form:

```toml
ortho_config = { version = "0.9.0", default-features = false, features = ["serde_json", "yaml"] }
```

## v0.10.0 migration guide

| Section                                    | Status         | Evidence or action                                                                                                         |
| ------------------------------------------ | -------------- | -------------------------------------------------------------------------------------------------------------------------- |
| 1. Update dependency versions              | Applied        | Resolved graph is 0.12.0.                                                                                                  |
| 2. Expect explicit CLI values to win       | Verified       | Podbot's manual composer always pushes a supplied override; a new precedence test covers an override equal to the default. |
| 3. Re-key Fluent catalogues for IR 2.0     | Not applicable | No Fluent catalogues or documentation IR.                                                                                  |
| 4. Update `AgentContext` and `DocMetadata` | Not applicable | Neither type is constructed.                                                                                               |
| 5. Review boolean flag spellings           | Not applicable | Podbot's flags are handwritten Clap arguments, not derived boolean flags.                                                  |
| 6. Adopt new capabilities                  | Not adopted    | Profiles, scoped discovery, per-field parsers, behaviour metadata, and `ortho_l10n` have no consumer in podbot.            |

## v0.11.0 migration guide

| Section                                         | Status           | Evidence or action                                                                                                                                                                                              |
| ----------------------------------------------- | ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1. Update dependency versions                   | Applied          | Resolved graph is 0.12.0.                                                                                                                                                                                       |
| 2. Name `renderer` in documentation-IR literals | Not applicable   | No documentation IR is built.                                                                                                                                                                                   |
| 3. Supply a renderer contract on `AgentCommand` | Not applicable   | No agent context is built.                                                                                                                                                                                      |
| 4. Review generated renderer metadata           | Not applicable   | No generated agent context or snapshots.                                                                                                                                                                        |
| 5. Optionally declare how a command renders     | Not applicable   | No derived command metadata.                                                                                                                                                                                    |
| 6. Collect bridge-cache metrics from the CLI    | Not applicable   | `cargo-orthohelp` is not used.                                                                                                                                                                                  |
| 7. Run test subprocesses through shared helpers | Not applicable   | Podbot does not depend on `ortho_config_test_helpers`; it has its own test runner.                                                                                                                              |
| 8. Replace the Figment Jail helpers             | Not applicable   | No `figment::Jail` use.                                                                                                                                                                                         |
| 9. Stop changing the process in tests           | Applied          | Configuration tests inject `mockable::Env`. The container e2e helper runs each scenario in a child process whose `DOCKER_HOST` is supplied with `Command::env`, so no test process mutates its own environment. |
| 10. Load with one injected environment          | Applied, adapted | `load_config_with_env` now snaps the discovery inputs from the injected environment; `load_config` keeps the process-backed source and its platform fallbacks.                                                  |

## v0.12.0 migration guide

| Section                                        | Status         | Evidence or action                                                                                                                                                                                                                                      |
| ---------------------------------------------- | -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Update dependencies                            | Applied        | `ortho_config = "0.12.0"`; lockfile resolves 0.12.0.                                                                                                                                                                                                    |
| Check nested environment keys                  | Verified       | Podbot's own environment layer already merges siblings; `ENV_VAR_SPECS` rejects overlapping paths. A regression test covers sibling variables.                                                                                                          |
| Review CLI and key precedence                  | Verified       | The manual composer applies CLI last; new tests cover nested merges, array replacement, and an override equal to the default.                                                                                                                           |
| Handle missing required values                 | Not applicable | Podbot uses `ConfigError::MissingRequired` after its own merge; it does not match `MissingRequiredValues`.                                                                                                                                              |
| Update subcommand bounds                       | Not applicable | No typed subcommand loaders.                                                                                                                                                                                                                            |
| Check explicit configuration selectors         | Reviewed       | Podbot does not set `ConfigDiscoveryBuilder::env_var` or `add_required_path`. Its documented `--config` and `PODBOT_CONFIG_PATH` precedence is application-owned and unchanged; a path whose metadata cannot be inspected now fails closed (see below). |
| 4. Review Windows path shapes                  | Not applicable | The supported CI target is Linux; podbot pins no injected working directory and does not use the selector policy.                                                                                                                                       |
| 5. Optionally check very deep `extends` chains | Not applicable | Podbot does not use `extends`.                                                                                                                                                                                                                          |
| 6. Correct nested `cli(...)` keys              | Not applicable | No derive CLI attributes.                                                                                                                                                                                                                               |
| Update metadata construction                   | Not applicable | No `DocMetadata`, `AgentCommand`, or profile metadata literals.                                                                                                                                                                                         |
| Update roff helper calls                       | Not applicable | No roff generation.                                                                                                                                                                                                                                     |
| Review generated documentation                 | Not applicable | No generated man pages, agent context, or documentation snapshots.                                                                                                                                                                                      |
| Adopt new capabilities                         | Not adopted    | Per-field environment parsers, structured output, profile redaction, skill-manifest validation, the Cargo template, and Fluent isolation have no consumer.                                                                                              |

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
- Selected-file policy: the documented `--config` hint and
  `PODBOT_CONFIG_PATH` precedence, including fallback from a missing hint and
  the rule that a supplied hint suppresses `PODBOT_CONFIG_PATH`, is unchanged.
  Malformed and unreadable selected files remain errors rather than silently
  falling back to defaults. A selected path whose metadata cannot be inspected
  now also fails closed instead of being treated as absent; this local change
  is recorded below.
- Isolation: configuration and discovery tests use injected `mockable::Env`
  values; no configuration test mutates the process environment.
- Feature boundaries: `cli`, `internal`, and library-only builds keep their
  existing surfaces. The `ortho_config` dependency still brings `clap` into the
  transitive graph; that is unchanged and documented in the design.
- MSRV: the declared floor moves to Rust 1.89.0, matching the release. The
  pinned nightly is unchanged because it already compiles the locked graph.
- Compiler-coupled UI fixtures: the UI verification harness compiles its
  fixtures with the package MSRV, so the hard-coded `1.88.0` expectations moved
  to `1.89.0` with the floor. The two UI harnesses are run serially for local
  validation on this host because parallel trybuild instances share one target
  directory and race under heavy load; the serial run exercises the same
  fixtures.

## Composer conflict semantics

Podbot's manual composer deserializes into `AppConfig`, which declares no
`#[serde(alias = "...")]` fields, so the upstream alias-supersession rule has
no application here. The remaining merge cases are pinned by unit tests: a null
higher layer clears the lower value, a scalar replacing an object is rejected
at deserialization, an object replacing a scalar fills omitted fields from
defaults, and a higher array replaces the lower array instead of appending.

## Deliberate upstream behaviour change

An empty `XDG_CONFIG_HOME`, `APPDATA`, or `LOCALAPPDATA` no longer contributes
a working-directory-relative candidate. OrthoConfig v0.12.0 deliberately
rejects empty environment bases because joining an empty path with the
application name can load configuration from wherever the tool happens to run.
Podbot accepts this safety fix rather than reproducing the old ambiguity; unset
values and every documented discovery location are unchanged. The ExecPlan
records the decision as D16.

## Deliberate local behaviour change: selector metadata

Podbot 0.1.0 used `Path::exists()` for the `--config` hint and
`PODBOT_CONFIG_PATH`, which collapses every metadata error to `false`. A
selected path in an unsearchable directory therefore fell back silently to
automatic discovery. The loader now uses `try_exists()` and reports
`failed to inspect configuration path ...` instead. This is a local robustness
fix rather than an upstream change; the ExecPlan records it as D25, and the
[user's guide](users-guide.md) and
[0.2.0 migration guide](podbot-0.2.0-migration-guide.md) document it.

## Validation evidence

Local validation used the pinned `nightly-2026-11-13` and the shared Cargo
cache in offline mode. The two UI harnesses were serialized because parallel
trybuild instances race under heavy host load.

| Gate                                                        | Result                                                                                                                    |
| ----------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `make check-fmt`                                            | PASS                                                                                                                      |
| `make lint`                                                 | PASS                                                                                                                      |
| `make markdownlint` (with spelling)                         | PASS                                                                                                                      |
| `make test-workflow-contracts`                              | PASS                                                                                                                      |
| `make workflow-contracts`                                   | PASS                                                                                                                      |
| `make nixie`                                                | PASS                                                                                                                      |
| `cargo check --no-default-features`                         | PASS                                                                                                                      |
| Focused tests                                               | 11 discovery, 3 loader unit plus a sentinel property, 16 loader integration, and 2 CLI contract tests passed              |
| Serial `compile_contract`                                   | 115 passed                                                                                                                |
| Serial `cli_feature_gating`                                 | 109 passed                                                                                                                |
| No-default-features boundary gate                           | PASS (114 `compile_contract` tests)                                                                                       |
| Full default suite (parallel)                               | 1074 passed, 5 explained failures (stale MSRV assertions and parallel-trybuild races), all clear on the fixed/serial runs |
| Hosted CI full suite                                        | 2,794 Cargo tests and 498 Python tests passed, 0 failed; no-CLI 458, internal 1,286 (4 ignored), coverage 1,050           |
| `cargo +1.89.0 check --all-targets --all-features --locked` | PASS                                                                                                                      |
| `make audit`                                                | PASS with seven allowed unmaintained/unsound warnings                                                                     |

The ExecPlan records the exact commands, the imported-document provenance, and
the applicability decision for every migration-guide section.
