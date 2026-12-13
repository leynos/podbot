# Documentation contents

This index points to the project documents most useful for users, contributors,
and maintainers. Use it to confirm the canonical names for each long-lived
guide.

## Start here

- [Documentation contents](contents.md) is this index.
- [Users' guide](users-guide.md) explains user-facing workflows,
  configuration, and diagnostics.
- [Migration guide](migration-guide.md) records release-to-release changes that
  callers may need to act on.
- [Developer's guide](developers-guide.md) explains build, test, lint,
  integration, and maintenance practices.
- [Repository layout](repository-layout.md) explains where source code, tests,
  documentation, fixtures, and generated artefacts belong.
- [Documentation style guide](documentation-style-guide.md) defines the writing,
  Markdown, and document-type conventions used across the repository.

## User and contributor guides

- [Podbot 0.2.0 migration guide](podbot-0.2.0-migration-guide.md) records the
  Rust floor and configuration-discovery changes for the next minor release.
- [OrthoConfig user's guide](ortho-config-users-guide.md) explains
  layered configuration through OrthoConfig. This is the v0.12.0 upstream
  guide, imported byte-for-byte.
- [OrthoConfig documentation provenance](ortho-config-doc-provenance.md)
  records the source commit, hashes, retained historical guide, and relative
  link mappings for the imported OrthoConfig documents.
- [OrthoConfig v0.12.0 migration notes](ortho-config-migration-notes.md)
  record the applicability of every upstream migration section and the
  outstanding criteria carried from earlier rollouts.
- [OrthoConfig v0.9.0 migration guide](ortho-config-v0-9-0-migration-guide.md)
  records the upstream changes reviewed for the upgrade. Its multiline
  dependency example needs Cargo 1.94 or later; the
  [migration notes](ortho-config-migration-notes.md#v090-migration-guide) give
  the single-line form for earlier Cargo.
- [OrthoConfig v0.10.0 migration guide](ortho-config-v0-10-0-migration-guide.md)
  records the upstream changes reviewed for the upgrade.
- [OrthoConfig v0.11.0 migration guide](ortho-config-v0-11-0-migration-guide.md)
  records the upstream changes reviewed for the upgrade.
- [OrthoConfig v0.12.0 migration guide](ortho-config-v0-12-0-migration-guide.md)
  records the upstream changes reviewed for the upgrade.
- [Archived OrthoConfig v0.8.0 user's guide](archive/ortho-config-v0-8-0-users-guide.md)
  preserves the previously vendored, locally adapted guide.
- [rstest-bdd users' guide](rstest-bdd-users-guide.md) explains behaviour
  testing with rstest-bdd.
- [Scripting standards](scripting-standards.md) records standards for scripts
  and command automation.

## Design and roadmap

- [Podbot design](podbot-design.md) describes the architecture, boundaries,
  crate choices, and design rationale for Podbot.
- [Supervised Cargo test runner design](cargo-test-runner-design.md) records
  the phase, process-ownership, timeout, diagnostics, and coverage boundaries
  for repository test execution.
- [Podbot roadmap](roadmap.md) tracks planned delivery work and the
  staged implementation sequence.
- [MCP server hosting design](mcp-server-hosting-design.md) describes the
  hosted Model Context Protocol (MCP) server direction.
- [Corbusier conformance design for agents, MCP wires, and hooks](corbusier-conformance-design-for-agents-mcp-wires-and-hooks.md)
  records related conformance design for agents, MCP wires, and hooks.

## Requests for comments

- [RFC 0001: Add a Kubernetes execution backend](rfcs/0001-kubernetes-execution-backend.md)
  proposes a portable runtime boundary, Kubernetes agent execution, and staged
  conformance and recovery gates tracked in roadmap phase 10.

## Decision records

- [ADR 001: Define the stable public library boundary](adrs/adr-0001-define-the-stable-public-library-boundary.md)
  records the accepted public application programming interface (API) boundary.
- [ADR 002: Define the hosted session API and control channel](adrs/adr-0002-define-the-hosted-session-api-and-control-channel.md)
  records hosted-session control contracts.
- [ADR 003: Define the hook execution primitive and suspend-ack protocol](adrs/adr-0003-define-the-hook-execution-primitive-and-suspend-ack-protocol.md)
  records hook execution and suspend acknowledgement behaviour.
- [ADR 004: Define skill bundle and prompt ingestion contracts](adrs/adr-0004-define-skill-bundle-and-prompt-ingestion-contracts.md)
  records skill and prompt ingestion contracts.
- [ADR 005: Define prompt frontmatter and template rendering](adrs/adr-0005-define-prompt-frontmatter-and-template-rendering.md)
  records prompt metadata and rendering rules.
- [ADR 006: Define the validate surface and capability disposition model](adrs/adr-0006-define-the-validate-surface-and-capability-disposition-model.md)
  records validation and capability disposition concepts.
- [ADR 007: Define session composition and artefact materialization](adrs/adr-0007-define-session-composition-and-artefact-materialization.md)
  records session composition and generated artefacts.
- [ADR 008: Define secrets and trust boundaries for hooks, prompts, and validation](adrs/adr-0008-define-secrets-and-trust-boundaries-for-hooks-prompts-and-validation.md)
  records secret-handling and trust-boundary rules.
- [ADR 009: Define control-plane observability, recovery, and replay](adrs/adr-0009-define-control-plane-observability-recovery-and-replay.md)
  records observability and replay expectations.

## Reference material

- [Cargo package-cache investigation for issue 188](cargo-package-cache-investigation.md)
  records the observed lock cycle, bounded Rust 1.88 attempt, and unresolved
  cause.
- [Complexity antipatterns and refactoring strategies](complexity-antipatterns-and-refactoring-strategies.md)
  explains code-health smells and refactoring approaches.
- [Reliable testing in Rust via dependency injection](reliable-testing-in-rust-via-dependency-injection.md)
  explains testability patterns for Rust systems.
- [Rust doctest dry guide](rust-doctest-dry-guide.md) explains reusable
  documentation-test patterns.
- [Rust testing with rstest fixtures](rust-testing-with-rstest-fixtures.md)
  explains fixture-driven Rust testing.

## Execution plans

- [Execution plans](execplans/) contains implementation plans and completed
  task records. Use this directory for historical task context rather than as
  the source of truth for current architecture.
