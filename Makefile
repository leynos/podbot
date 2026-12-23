# `make fmt` and `make check-fmt` call mdtablefix directly. `--git` selects the
# Markdown files Git tracks and `--include-untracked` adds the untracked files
# Git does not ignore, so a new document is formatted before it is staged.
# Both modes need mdtablefix 0.6.0 or later; CI pins the version at its
# install-mdtablefix step.
MDTABLEFIX ?= mdtablefix
MDTABLEFIX_SELECT = --git --include-untracked
MDTABLEFIX_RULES = --wrap --renumber --breaks --ellipsis --fences

.PHONY: help all clean test build release lint typecheck fmt check-fmt audit rust-audit \
        markdownlint nixie spelling test-workflow-contracts workflow-contracts interrogate \
        warm-cache

SHELL := bash

TARGET ?= podbot

CARGO ?= $(shell command -v cargo 2>/dev/null || printf '%s' "$$HOME/.cargo/bin/cargo")
BUILD_JOBS ?=
RUST_FLAGS ?= -D warnings
CARGO_FLAGS ?= --all-targets --all-features
CLIPPY_FLAGS ?= $(CARGO_FLAGS) -- $(RUST_FLAGS)
TEST_FLAGS ?= $(CARGO_FLAGS)
# What the trybuild warm-up runs: only the registered harnesses the full pass
# reaches, with the pass's own build flags (features, jobs) and none of its
# target selectors, so it never runs ordinary tests twice. Selectors combine, as
# the runner combines them:
#   - a broad selector (`--all-targets`, `--tests`) reaches both harnesses,
#     whatever narrow or named selectors sit beside it;
#   - otherwise a named `--test NAME` or `--test=NAME` reaches what it names;
#   - otherwise a narrow selector (`--doc`, `--lib`, `--bin(s)`, `--example(s)`,
#     `--bench(es)`, attached values included) reaches neither, and no warm-up runs;
#   - otherwise (a feature-only selection) both harnesses are reached.
WARM_HARNESSES ?= compile_contract cli_feature_gating
WARM_BROAD ?= --all-targets --tests
WARM_NARROW ?= --doc --lib --bin --bins --example --examples --bench --benches --bin=% --example=% --bench=%
WARM_PAIRED ?= --test --bin --example --bench
# The words of $(1) before a `--`: what follows it is for the test binary, never a
# Cargo selector.
warm_head = $(if $(1),$(if $(filter --,$(firstword $(1))),,$(firstword $(1)) $(call warm_head,$(wordlist 2,$(words $(1)),$(1)))))
WARM_HEAD = $(call warm_head,$(TEST_FLAGS))
# The words of $(1) with every paired selector and the value after it dropped.
warm_without_pairs = $(if $(1),$(if $(filter $(WARM_PAIRED),$(firstword $(1))),$(call warm_without_pairs,$(wordlist 3,$(words $(1)),$(1))),$(firstword $(1)) $(call warm_without_pairs,$(wordlist 2,$(words $(1)),$(1)))))
# The values after `--test` in $(1).
warm_named = $(if $(1),$(if $(filter --test,$(firstword $(1))),$(word 2,$(1)) )$(call warm_named,$(wordlist 2,$(words $(1)),$(1))))
# The shell removes the quotes around a value (`--test "compile_contract"`) before
# Cargo sees it, so they are removed here before the names are matched.
WARM_NAMED = $(subst ",,$(subst ',,$(strip $(call warm_named,$(WARM_HEAD)) $(patsubst --test=%,%,$(filter --test=%,$(WARM_HEAD))))))
# The registered harnesses a named selection matches. A plain name matches itself;
# a name with a glob character (`*`, `?`, `[`: the runner matches with `fnmatch`,
# which Make's `%` cannot express) may match either, so both are warmed. Other
# named targets are ordinary tests the full pass runs and the warm-up leaves alone.
WARM_GLOBBED = $(findstring *,$(WARM_NAMED))$(findstring ?,$(WARM_NAMED))$(findstring [,$(WARM_NAMED))
WARM_MATCHED = $(if $(WARM_GLOBBED),$(WARM_HARNESSES),$(sort $(filter $(WARM_HARNESSES),$(WARM_NAMED))))
WARM_TARGETS = $(strip $(if $(filter $(WARM_BROAD),$(WARM_HEAD)),$(WARM_HARNESSES),$(if $(WARM_NAMED),$(WARM_MATCHED),$(if $(filter $(WARM_NARROW),$(WARM_HEAD)),,$(WARM_HARNESSES)))))
WARM_BUILD_FLAGS = $(filter-out $(WARM_BROAD) $(WARM_NARROW) --test=%,$(call warm_without_pairs,$(WARM_HEAD)))
WARM_FLAGS ?= $(if $(WARM_TARGETS),$(addprefix --test ,$(WARM_TARGETS)) $(if $(strip $(BUILD_JOBS)),$(BUILD_JOBS) )$(WARM_BUILD_FLAGS))
TEST_TIMEOUT ?=$(if $(PODBOT_TEST_TIMEOUT),$(PODBOT_TEST_TIMEOUT),1800)
MDLINT ?= $(shell command -v markdownlint-cli2 2>/dev/null || printf '%s' "$$HOME/.bun/bin/markdownlint-cli2")
WHITAKER ?= whitaker
NIXIE ?= nixie
UV ?= uv
# The development build standard (concordat rule `rust-build-defaults`): the
# parallel rustc frontend and, on Linux, the mold linker. An assigned RUSTFLAGS
# replaces every `rustflags` table in .cargo/config.toml, so each gate recipe
# that sets it adds these flags. The pinned nightly takes the frontend flag; it
# does not take the Cranelift backend (see the developers' guide, "Cranelift").
BUILD_HOST_OS := $(shell uname -s)
STANDARD_RUSTFLAGS := -Zthreads=8$(if $(filter Linux,$(BUILD_HOST_OS)), -Clink-arg=-fuse-ld=mold)
UV_ENV = UV_CACHE_DIR=.uv-cache UV_TOOL_DIR=.uv-tools

# The CV-005 CodeScene contracts live in shared-actions and run from a full
# commit, so a fix is a pin bump. `.github/cv005.toml` holds this repository's
# only parameters.
CV005_CONTRACTS_REF ?= 88977798a5c3bae1549afb99642529488c665276
CV005_CONTRACTS = $(UV_ENV) $(UV) tool run --python 3.13 \
	--from 'git+https://github.com/leynos/shared-actions@$(CV005_CONTRACTS_REF)\#subdirectory=packages/cv005-contracts' \
	cv005-contracts

RUFF_VERSION ?= 0.15.12
PYYAML_VERSION ?= 6.0.3
HYPOTHESIS_VERSION ?= 6.151.9
TYPOS_CONFIG_BUILDER_VERSION ?= v0.1.3
TYPOS_CONFIG_BUILDER = $(UV_ENV) $(UV) tool run --python 3.14 --from \
	"git+https://github.com/leynos/typos-config-builder.git@$(TYPOS_CONFIG_BUILDER_VERSION)" \
	typos-config-builder
WORKFLOW_CONTRACTS_DIR := tests/workflow_contracts
WORKFLOW_CONTRACTS_PYTEST = $(UV_ENV) $(UV) run --no-project --python 3.14 \
	--with pytest==9.0.2 --with pyyaml==$(PYYAML_VERSION) \
	--with hypothesis==$(HYPOTHESIS_VERSION) python -m pytest
WORKFLOW_PY_SRCS := \
	scripts/workflow_contracts.py scripts/workflow_commands.py \
	scripts/workflow_condition.py scripts/workflow_coverage.py scripts/workflow_placement.py \
	scripts/test_runner.py scripts/test_runner_cargo.py \
	scripts/test_runner_cargo_messages.py \
	scripts/test_runner_context.py \
	scripts/test_runner_features.py scripts/test_runner_package_selection.py \
	scripts/test_runner_nested.py scripts/test_runner_phases.py \
	scripts/test_runner_subreaper.py \
	scripts/test_runner_target_arguments.py \
	scripts/test_runner_supervise.py \
	scripts/test_runner_process_snapshot.py \
	scripts/test_runner_terminal.py \
	scripts/test_runner_windows_process.py \
	scripts/test_runner_sccache.py \
	scripts/test_runner_commands.py \
	scripts/test_runner_diagnostics.py \
	scripts/test_runner_diagnostic_collection.py scripts/test_runner_process_io.py \
	scripts/test_runner_process_tree.py \
	scripts/test_runner_target_selection.py \
	scripts/test_runner_supervisor.py \
	scripts/test_runner_models.py scripts/test_runner_options.py \
	scripts/test_runner_plan.py scripts/test_runner_registry.py \
	scripts/test_runner_selection.py \
	scripts/check_sccache_health.py scripts/tests/test_check_sccache_health.py \
	scripts/report_sccache_errors.py \
	scripts/tests/conftest.py scripts/tests/test_workflow_contracts.py \
	scripts/tests/test_command_contracts.py \
	scripts/tests/test_coverage_contracts.py \
	scripts/tests/test_publisher_msrv.py \
	scripts/tests/test_sccache_diagnostic_contracts.py \
	scripts/tests/test_sccache_reporter_cli.py \
	scripts/tests/make_dry_run.py \
	scripts/tests/test_build_standard_contracts.py \
	scripts/tests/test_workflow_inventory.py \
	scripts/tests/test_runner_placement_rule.py \
	scripts/tests/test_runner_fixtures.py \
	scripts/tests/test_test_runner_selection.py \
	scripts/tests/test_test_runner_target_selection.py \
	scripts/tests/test_test_runner_options.py \
	scripts/tests/test_test_runner_registry.py \
	scripts/tests/test_test_runner_plan.py \
	scripts/tests/test_test_runner_cargo_validation.py \
	scripts/tests/test_test_runner_diagnostic_collection.py \
	scripts/tests/test_test_runner_nested_output.py \
	scripts/tests/test_test_runner_cargo.py \
	scripts/tests/test_test_runner_metadata_failures.py \
	scripts/tests/test_test_runner_execution.py \
	scripts/tests/test_test_runner_nested_execution.py \
	scripts/tests/test_test_runner_failure_policy.py \
	scripts/tests/test_test_runner_properties.py \
	scripts/tests/test_test_runner_sccache.py \
	scripts/tests/test_test_runner_process_tree.py \
	scripts/tests/test_test_runner_supervise.py \
	scripts/tests/test_test_runner_supervisor.py \
	scripts/tests/test_test_runner_supervisor_launch.py \
	scripts/tests/test_test_runner_supervisor_terminal.py \
	scripts/tests/test_sccache_fallback_contract.py \
	scripts/tests/test_workflow_condition_properties.py
WORKFLOW_PY_TESTS := $(filter scripts/tests/test_%,$(WORKFLOW_PY_SRCS))
WORKFLOW_PY_DOCTESTS := $(filter-out $(WORKFLOW_PY_TESTS) scripts/tests/conftest.py,$(WORKFLOW_PY_SRCS))
WORKFLOW_PYTEST = $(UV_ENV) $(UV) run --no-project --python 3.14 \
	--with pytest==9.0.2 --with pyyaml==$(PYYAML_VERSION) \
	--with hypothesis==$(HYPOTHESIS_VERSION) python -m pytest

build: target/debug/$(TARGET) ## Build debug binary
release: target/release/$(TARGET) ## Build release binary

all: check-fmt lint test-workflow-contracts workflow-contracts test spelling ## Perform a comprehensive check of code

clean: ## Remove build artefacts
	$(CARGO) clean
	rm -rf .uv-cache .uv-tools

test: ## Run tests with warnings treated as errors
	@# Pay for the trybuild builds before the full pass, under a runner call (and
	@# so a deadline) of their own: the runner builds and runs the two registered
	@# nested-Cargo targets once, with the flags of the pass, so the full run below
	@# finds their build trees warm. A pass that narrows to `--doc`, `--lib` or
	@# another target kind that never reaches them runs as asked, with no warm-up.
	@# The warm-up is preparation only: if it fails, the full run still follows and
	@# reports the failure itself, so `--no-fail-fast` keeps its meaning.
	@# The guard is decided by Make, never by a shell test: the flags may carry
	@# quotes (`--features "a b"`) that a shell test would misread.
	$(if $(strip $(WARM_FLAGS)),RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(UV_ENV) $(UV) run --no-project --python 3.14 \
		python scripts/test_runner.py --cargo "$(CARGO)" \
		--timeout "$(TEST_TIMEOUT)" -- $(WARM_FLAGS) \
		|| echo 'warning: the trybuild warm-up failed; the full run follows' >&2)
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(UV_ENV) $(UV) run --no-project --python 3.14 \
		python scripts/test_runner.py --cargo "$(CARGO)" \
		--timeout "$(TEST_TIMEOUT)" -- \
		$(if $(strip $(BUILD_JOBS)),$(BUILD_JOBS) )$(TEST_FLAGS)

target/%/$(TARGET): ## Build binary in debug or release mode
	$(CARGO) build $(BUILD_JOBS) $(if $(findstring release,$(@)),--release) --bin $(TARGET)

# Interrogate measures docstring presence over every Python file the repository
# owns. Add a new Python directory to INTERROGATE_TARGETS. No `--python` pin: a
# managed interpreter would be downloaded, and a PyO3 build could link it.
INTERROGATE_VERSION ?= 1.7.0
INTERROGATE_TARGETS ?= scripts tests
# Level 2 prints a MISSED row per undocumented definition, which the
# `interrogate` target fails on: the rounded percentage alone passes a lone gap.
INTERROGATE_FLAGS ?= -vv --fail-under 100
INTERROGATE = $(UV) tool run \
	--from 'interrogate==$(INTERROGATE_VERSION)' interrogate

# Interrogate rounds its percentage to one decimal, so `--fail-under 100` alone
# passes a lone gap in a large repository; fail on any MISSED row as well.
interrogate: ## Enforce complete Python docstring coverage
	@report="$$($(INTERROGATE) $(INTERROGATE_FLAGS) $(INTERROGATE_TARGETS))"; \
	  status=$$?; \
	  printf '%s\n' "$$report"; \
	  test "$$status" -eq 0 || exit "$$status"; \
	  if printf '%s\n' "$$report" | grep -q '| *MISSED *|'; then \
	    printf '%s\n' 'interrogate: undocumented definitions remain; see the MISSED rows above' >&2; \
	    exit 1; \
	  fi

lint: interrogate yamllint actionlint ## Run Clippy and the Whitaker Dylint suite with warnings denied
	RUSTDOCFLAGS="$(RUSTDOC_FLAGS)" $(CARGO) doc --no-deps
	$(CARGO) clippy $(CLIPPY_FLAGS)
# TODO: drop -A no_expect_outside_tests once leynos/whitaker#311 is fixed:
# rolling suite build 4e8a8ab regressed the #[cfg(test)] companion-module
# exemption and flags expect() calls in test-only helper functions under
# src/**/tests/.
	RUSTFLAGS="$(RUST_FLAGS) -A no_expect_outside_tests" $(WHITAKER) --all -- $(CARGO_FLAGS)

# Main's compiler-cache writer runs this so that a pull request restores what
# `lint`, the no-CLI check and `test` would otherwise compile cold. sccache keys
# on the flags, so each line builds with the flags its gate uses. It only
# compiles: no test runs.
warm-cache: ## Compile the pull-request build profiles without running tests
	RUSTDOCFLAGS="$(RUSTDOC_FLAGS)" $(CARGO) doc --no-deps
	$(CARGO) clippy $(CLIPPY_FLAGS)
	RUSTFLAGS="$(RUST_FLAGS)" $(WHITAKER) --all -- $(CARGO_FLAGS)
	$(CARGO) check --no-default-features
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(CARGO) test --no-run \
		--no-default-features --test cli_feature_gating --test compile_contract
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(CARGO) test --no-run --features internal

typecheck: ## Type-check the workspace
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(CARGO) check $(CARGO_FLAGS) $(BUILD_JOBS)

fmt: ## Format Rust and Markdown sources
	$(CARGO) fmt --all
	$(MDTABLEFIX) --in-place $(MDTABLEFIX_SELECT) $(MDTABLEFIX_RULES)
	$(MDLINT) --fix "**/*.md"

check-fmt: ## Verify formatting
	$(CARGO) fmt --all -- --check
	$(MDTABLEFIX) --check $(MDTABLEFIX_SELECT) $(MDTABLEFIX_RULES)

markdownlint: spelling ## Lint Markdown files and enforce spelling
	$(MDLINT) "**/*.md" "#.uv-cache" "#.uv-tools"

spelling: ## Enforce en-GB-oxendict spelling and shared phrase corrections
	$(TYPOS_CONFIG_BUILDER) gate --repository .

test-workflow-contracts: ## Assert what the workflow files must say
	$(CV005_CONTRACTS) check --repository .
	$(UV_ENV) $(UV) tool run ruff@$(RUFF_VERSION) format --isolated --target-version py313 --check $(WORKFLOW_CONTRACTS_DIR)
	$(UV_ENV) $(UV) tool run ruff@$(RUFF_VERSION) check --isolated --target-version py313 $(WORKFLOW_CONTRACTS_DIR)
	$(WORKFLOW_CONTRACTS_PYTEST) $(WORKFLOW_CONTRACTS_DIR) --doctest-modules \
		-c /dev/null --rootdir=. -p no:cacheprovider -q

workflow-contracts: ## Assert what the workflow files must say
	@$(UV_ENV) $(UV) tool run ruff@$(RUFF_VERSION) format --isolated --target-version py313 --check $(WORKFLOW_PY_SRCS)
	@$(UV_ENV) $(UV) tool run ruff@$(RUFF_VERSION) check --isolated --target-version py313 $(WORKFLOW_PY_SRCS)
	@$(WORKFLOW_PYTEST) $(WORKFLOW_PY_TESTS) $(WORKFLOW_PY_DOCTESTS) \
		--doctest-modules \
		-c /dev/null --rootdir=. -p no:cacheprovider

nixie: ## Validate Mermaid diagrams
	$(NIXIE) --no-sandbox

audit: rust-audit ## Audit dependencies for known vulnerabilities

rust-audit: ## Audit the Rust workspace for known vulnerabilities
	set -eo pipefail; \
	manifest_list=$$(mktemp); \
	trap 'rm -f "$$manifest_list"' EXIT; \
	$(CARGO) metadata --no-deps --format-version 1 | python3 -c 'import json, sys; metadata = json.load(sys.stdin); members = set(metadata["workspace_members"]); print(metadata["workspace_root"]); [print(package["manifest_path"]) for package in metadata["packages"] if package["id"] in members]' > "$$manifest_list"; \
	workspace_root=$$(sed -n '1p' "$$manifest_list"); \
	printf "Auditing Rust workspace %s\n" "$$workspace_root"; \
	sed -n '2,$$p' "$$manifest_list" | while IFS= read -r manifest; do \
		manifest_dir=$$(dirname "$$manifest"); \
		printf "Workspace Rust manifest %s\n" "$$manifest_dir/Cargo.toml"; \
	done; \
	(cd "$$workspace_root" && $(CARGO) audit)

help: ## Show available targets
	@grep -E '^[a-zA-Z_-]+:.*?##' $(MAKEFILE_LIST) | \
	awk 'BEGIN {FS=":"; printf "Available targets:\n"} {printf "  %-20s %s\n", $$1, $$2}'

YAMLLINT ?= yamllint
ACTIONLINT ?= actionlint

.PHONY: yamllint actionlint

# yamllint reads `.yamllint.yml`, which extends `.yamllint-estate.yml`, and
# resolves that path against the current directory, so run it from the root.
yamllint: SHELL := bash
yamllint: .SHELLFLAGS := -eo pipefail -c
yamllint: ## Lint every tracked YAML file strictly
	git ls-files -z '*.yml' '*.yaml' | xargs -0 -r $(YAMLLINT) --strict --

actionlint: ## Lint the GitHub Actions workflows, including their shell scripts
	$(ACTIONLINT)
