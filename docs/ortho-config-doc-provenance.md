# OrthoConfig documentation provenance

This record captures the provenance of the OrthoConfig documentation vendored
into `docs/`. The imported documents are byte-for-byte copies of the upstream
release documents, so their hashes can be checked again after any move or
restore. Their relative links still use the upstream layout; the mapping table
below resolves each link to a local file or to the upstream source.

## Source identity

- Repository: <https://github.com/leynos/ortho-config>
- Annotated tag: `v0.12.0`, tag object
  `33317381aeab22b4639aa1733658b1c23e2baa2a`
- Release commit: `00d273c3bf3fa0b8009195c67be354df907c4a41`
  ("Prepare OrthoConfig v0.12.0 (#778)")
- Retrieval: cloned with Git and read from the release commit on 2026-12-02.
  The blobs were extracted with `git show <commit>:<path>` and copied without
  editing. Reading a checked-out default branch would have produced a different
  `docs/users-guide.md`; only the release-commit blob matches the recorded hash.

## Imported documents

| Source path                       | Destination path                               | SHA-256                                                            |
| --------------------------------- | ---------------------------------------------- | ------------------------------------------------------------------ |
| `docs/users-guide.md`             | `docs/ortho-config-users-guide.md`             | `cf9bfb6f8d1b51a6153cca43d1c3b11d1ce9078a62e1163e7d889772bd5e7eaf` |
| `docs/v0-9-0-migration-guide.md`  | `docs/ortho-config-v0-9-0-migration-guide.md`  | `c174c424f91c055201d6a8ec644b0a3b2c7aa681ffbd052d9d6152d78eb2f49d` |
| `docs/v0-10-0-migration-guide.md` | `docs/ortho-config-v0-10-0-migration-guide.md` | `b5331aa6cfcc07b3dcd188c620db98d0a1a1f13b0c8ef96d88913d701bca25bf` |
| `docs/v0-11-0-migration-guide.md` | `docs/ortho-config-v0-11-0-migration-guide.md` | `b19d19d05c644829585e5e78f7972d7d68487ff35501695890ea4fddad5f98da` |
| `docs/v0-12-0-migration-guide.md` | `docs/ortho-config-v0-12-0-migration-guide.md` | `1df1d8a62835f0208af65ea88121fb4c6a8a2c174bfe1e8a679077a9d77447e1` |

The hashes are the values recorded in
[issue #316](https://github.com/leynos/podbot/issues/316). Verify them with:

```sh
sha256sum docs/ortho-config-users-guide.md \
  docs/ortho-config-v0-9-0-migration-guide.md \
  docs/ortho-config-v0-10-0-migration-guide.md \
  docs/ortho-config-v0-11-0-migration-guide.md \
  docs/ortho-config-v0-12-0-migration-guide.md
```

## Retained historical guide

The previous guide was not byte-identical to upstream v0.8.0: it had been
locally edited for en-GB spelling and phrasing. It is retained rather than
deleted so the earlier configuration guidance remains available.

| Document                       | Destination path                                  | SHA-256                                                            |
| ------------------------------ | ------------------------------------------------- | ------------------------------------------------------------------ |
| Local OrthoConfig v0.8.0 guide | `docs/archive/ortho-config-v0-8-0-users-guide.md` | `1a7588e8fe17b1ca37bc4da89f2696d92f85a1fc7bf13cab61bf8eb40238bbb7` |

## Relative-link mappings

Links in the imported documents are unchanged. Resolve them as follows.

| Link target in imported document                                       | Resolution                                                          |
| ---------------------------------------------------------------------- | ------------------------------------------------------------------- |
| `users-guide.md` and `users-guide.md#...`                              | `docs/ortho-config-users-guide.md` (fragment unchanged)             |
| `v0-9-0-migration-guide.md` and `#...`                                 | `docs/ortho-config-v0-9-0-migration-guide.md` (fragment unchanged)  |
| `v0-10-0-migration-guide.md` and `#...`                                | `docs/ortho-config-v0-10-0-migration-guide.md` (fragment unchanged) |
| `v0-11-0-migration-guide.md` and `#...`                                | `docs/ortho-config-v0-11-0-migration-guide.md` (fragment unchanged) |
| `v0-12-0-migration-guide.md` and `#...`                                | `docs/ortho-config-v0-12-0-migration-guide.md` (fragment unchanged) |
| `developers-guide.md` and `#...`                                       | Not vendored; see the upstream `docs/developers-guide.md`           |
| `adrs/adr-0004-cargo-external-subcommand-entry-point.md`               | Not vendored; see the upstream ADR                                  |
| `adrs/adr-0016-dual-renderer-metadata-surface.md`                      | Not vendored; see the upstream ADR                                  |
| `adrs/adr-0029-windows-path-shapes-in-injected-working-directories.md` | Not vendored; see the upstream ADR                                  |
| `cargo-orthohelp-api-guide.md` and `#...`                              | Not vendored; see the upstream guide                                |
| `cargo-orthohelp-design.md`                                            | Not vendored; see the upstream design                               |
| `../CHANGELOG.md`                                                      | Not vendored; see the upstream `CHANGELOG.md` at the release commit |
| `../README.md` and `#...`                                              | Not vendored; see the upstream `README.md`                          |
| `../examples/hello_world/`                                             | Not vendored; see the upstream example                              |
| `../ortho_l10n/README.md`                                              | Not vendored; see the upstream crate README                         |

The upstream base for every "Not vendored" row is
<https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/>.

### Retained historical guide link mappings

Moving the local v0.8.0 guide into `docs/archive/` changed the resolution of
its two relative links. The archive stays byte-identical; resolve them as
follows.

| Link target                         | Resolution                                                               |
| ----------------------------------- | ------------------------------------------------------------------------ |
| `../README.md`                      | `README.md` at the repository root (two levels above the archive)        |
| `../examples/hello_world/README.md` | Not present locally; see the upstream example at the provenance base URL |

### Imported-content caveats

The v0.9.0 guide's `default-features = false` example is a multiline inline
table. Cargo 1.94 and later accept it; earlier Cargo rejects it. The
single-line form and the applicability note are in
[the migration notes](ortho-config-migration-notes.md#v090-migration-guide).

## Update procedure

When importing a later release, replace the five byte-for-byte documents,
update the source identity and hashes here, retain the superseded guide under
`docs/archive/` with its own hash, and extend the link mapping. Do not rewrite
imported bytes to satisfy local formatting; the repository's Markdown gates are
run against the imported files as they are.
