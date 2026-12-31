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
        warm-cache prepare-nested-tests prepare-coverage-nested

SHELL := bash

TARGET ?= podbot

CARGO ?= $(shell command -v cargo 2>/dev/null || printf '%s' "$$HOME/.cargo/bin/cargo")
BUILD_JOBS ?=
RUST_FLAGS ?= -D warnings
CARGO_FLAGS ?= --all-targets --all-features
CLIPPY_FLAGS ?= $(CARGO_FLAGS) -- $(RUST_FLAGS)
TEST_FLAGS ?= $(CARGO_FLAGS)
# One runner invocation definition is shared by preparation and verification so
# both receive the same Cargo, warning flags, toolchain, wrappers, target
# directory, build jobs, and Cargo/libtest selection. The runner's preparation
# mode parses the selection again: plans without a selected nested-Cargo target,
# `--no-run`, and libtest `--list` are successful no-ops.
TEST_RUNNER = RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(UV_ENV) $(UV) run --no-project --python 3.14 python scripts/test_runner.py --cargo "$(CARGO)"
TEST_RUNNER_ARGUMENTS = $(if $(strip $(BUILD_JOBS)),$(BUILD_JOBS) )$(TEST_FLAGS)
TEST_PREP_TIMEOUT ?=$(if $(PODBOT_TEST_PREP_TIMEOUT),$(PODBOT_TEST_PREP_TIMEOUT),3600)
NESTED_PREPARE = $(TEST_RUNNER) --prepare-nested --timeout "$(TEST_PREP_TIMEOUT)" --
TEST_TIMEOUT ?=$(if $(PODBOT_TEST_TIMEOUT),$(PODBOT_TEST_TIMEOUT),1800)
COVERAGE_PREPARE = CARGO="$(CARGO)" $(UV_ENV) $(UV) run --no-project --python 3.14 python scripts/prepare_coverage_nested.py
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
	scripts/coverage_environment.py scripts/coverage_selection.py \
	scripts/prepare_coverage_nested.py \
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
	scripts/tests/test_coverage_environment_parity.py \
	scripts/tests/test_coverage_preparation.py \
	scripts/tests/test_coverage_preparation_entry.py \
	scripts/tests/test_coverage_preparation_lifecycle.py \
	scripts/tests/test_coverage_preparation_parity.py \
	scripts/tests/test_coverage_workflow_preparation.py \
	scripts/tests/test_preparation_contracts.py \
	scripts/tests/test_preparation_diagnostics.py \
	scripts/tests/test_test_runner_preparation.py \
	scripts/tests/test_test_runner_phase_timeouts.py \
	scripts/tests/test_nested_reuse.py \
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

prepare-nested-tests: ## Prepare selected nested-Cargo UI harnesses before timed verification
	$(NESTED_PREPARE) $(TEST_RUNNER_ARGUMENTS)

prepare-coverage-nested: ## Prepare UI harnesses in the coverage environment before timed coverage
	$(COVERAGE_PREPARE) --timeout "$(TEST_PREP_TIMEOUT)"

test: prepare-nested-tests ## Run tests with warnings treated as errors
	$(TEST_RUNNER) --timeout "$(TEST_TIMEOUT)" -- $(TEST_RUNNER_ARGUMENTS)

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
	RUSTFLAGS="$(RUST_FLAGS)" $(WHITAKER) --all -- $(CARGO_FLAGS)

# Main's compiler-cache writer runs this so that a pull request restores what
# `lint`, the no-CLI check and `test` would otherwise compile cold. sccache keys
# on the flags, so each line builds with the flags its gate uses. The outer
# `cargo test --no-run` lines seed ordinary test artifacts; the preparation
# lines also execute the registered UI harnesses so their per-test scratch
# trees hold real fixture builds for a later timed `make test`.
warm-cache: ## Compile the pull-request build profiles and prepare UI harnesses
	RUSTDOCFLAGS="$(RUSTDOC_FLAGS)" $(CARGO) doc --no-deps
	$(CARGO) clippy $(CLIPPY_FLAGS)
	RUSTFLAGS="$(RUST_FLAGS)" $(WHITAKER) --all -- $(CARGO_FLAGS)
	$(CARGO) check --no-default-features
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(CARGO) test --no-run \
		--no-default-features --test cli_feature_gating --test compile_contract
	$(NESTED_PREPARE) --no-default-features --test cli_feature_gating --test compile_contract
	RUSTFLAGS="$(RUST_FLAGS) $(STANDARD_RUSTFLAGS)" $(CARGO) test --no-run --features internal
	$(NESTED_PREPARE) --features internal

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
