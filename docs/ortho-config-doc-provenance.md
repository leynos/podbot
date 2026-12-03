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
deleted so the earlier configuration guidance remains available. The pre-move
copy hashed to `1a7588e8…`; the archived copy points its two relative links at
the upstream v0.8.0 sources, so the table records the current hash.

| Document                       | Destination path                                  | SHA-256                                                            |
| ------------------------------ | ------------------------------------------------- | ------------------------------------------------------------------ |
| Local OrthoConfig v0.8.0 guide | `docs/archive/ortho-config-v0-8-0-users-guide.md` | `9d8ba0db2b31c2fd57ffed9e785394622815f5a968e60cbf44828c2eaa2f635d` |

## Relative-link mappings

Links in the imported documents are unchanged. Resolve them as follows.

| Link target in imported document                                       | Resolution                                                                                                                                                                                           |
| ---------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `users-guide.md` and `users-guide.md#...`                              | [docs/ortho-config-users-guide.md](ortho-config-users-guide.md) (fragment unchanged); Podbot's guide points to it                                                                                    |
| `v0-9-0-migration-guide.md` and `#...`                                 | [docs/ortho-config-v0-9-0-migration-guide.md](ortho-config-v0-9-0-migration-guide.md) (fragment unchanged); unprefixed links use [docs/v0-9-0-migration-guide.md](v0-9-0-migration-guide.md)         |
| `v0-10-0-migration-guide.md` and `#...`                                | [docs/ortho-config-v0-10-0-migration-guide.md](ortho-config-v0-10-0-migration-guide.md) (fragment unchanged); unprefixed links use [docs/v0-10-0-migration-guide.md](v0-10-0-migration-guide.md)     |
| `v0-11-0-migration-guide.md` and `#...`                                | [docs/ortho-config-v0-11-0-migration-guide.md](ortho-config-v0-11-0-migration-guide.md) (fragment unchanged); unprefixed links use [docs/v0-11-0-migration-guide.md](v0-11-0-migration-guide.md)     |
| `v0-12-0-migration-guide.md` and `#...`                                | [docs/ortho-config-v0-12-0-migration-guide.md](ortho-config-v0-12-0-migration-guide.md) (fragment unchanged); unprefixed links use [docs/v0-12-0-migration-guide.md](v0-12-0-migration-guide.md)     |
| `developers-guide.md` and `#...`                                       | Not vendored; see the [upstream developers guide](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/developers-guide.md)                                     |
| `adrs/adr-0004-cargo-external-subcommand-entry-point.md`               | Not vendored; see the [upstream ADR](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/adrs/adr-0004-cargo-external-subcommand-entry-point.md)               |
| `adrs/adr-0016-dual-renderer-metadata-surface.md`                      | Not vendored; see the [upstream ADR](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/adrs/adr-0016-dual-renderer-metadata-surface.md)                      |
| `adrs/adr-0029-windows-path-shapes-in-injected-working-directories.md` | Not vendored; see the [upstream ADR](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/adrs/adr-0029-windows-path-shapes-in-injected-working-directories.md) |
| `cargo-orthohelp-api-guide.md` and `#...`                              | Not vendored; see the [upstream guide](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/cargo-orthohelp-api-guide.md)                                       |
| `cargo-orthohelp-design.md`                                            | Not vendored; see the [upstream design](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/docs/cargo-orthohelp-design.md)                                         |
| `../CHANGELOG.md`                                                      | Not vendored; see the [upstream CHANGELOG](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/CHANGELOG.md)                                                        |
| `../README.md` and `#...`                                              | Not vendored; see the [upstream README](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/README.md)                                                              |
| `../examples/hello_world/`                                             | Not vendored; see the [upstream example](https://github.com/leynos/ortho-config/tree/00d273c3bf3fa0b8009195c67be354df907c4a41/examples/hello_world)                                                  |
| `../ortho_l10n/README.md`                                              | Not vendored; see the [upstream crate README](https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/ortho_l10n/README.md)                                             |

The upstream base for every "Not vendored" row is
<https://github.com/leynos/ortho-config/blob/00d273c3bf3fa0b8009195c67be354df907c4a41/>.

Podbot's `docs/users-guide.md` begins with a pointer to the imported
OrthoConfig guide, so a reader who follows an unchanged relative
`users-guide.md` link from an imported migration guide is routed to the
intended document.

### Retained historical guide link retargeting

The archive is a retained local guide, not a byte-for-byte import, so its two
relative links point at the upstream v0.8.0 sources rather than being mapped:

| Original link                       | Archived target                                                           |
| ----------------------------------- | ------------------------------------------------------------------------- |
| `../README.md`                      | <https://github.com/leynos/ortho-config/blob/v0.8.0/README.md>            |
| `../examples/hello_world/README.md` | <https://github.com/leynos/ortho-config/tree/v0.8.0/examples/hello_world> |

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
