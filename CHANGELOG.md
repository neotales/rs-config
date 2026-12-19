# Changelog

All notable changes to `neotales-config` and `neotales-config-keepass` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and both crates share one
version. The `neotales-config-keepass` manifest pins `neotales-config` to the same version it ships
with.

## [0.1.1] - 2026-12-19

Both crates bumped to `0.1.1` (`neotales-config-keepass` pins `neotales-config = "=0.1.1"`).

### `neotales-config`

#### Changed

- Upgraded optional `toml` dependency to `"1"` (`1.2.3+spec-1.1.0`) and YAML dependencies
  `saphyr` / `saphyr-parser` to `"0.4"` (`0.4.1`) using semver ranges instead of patch-locked
  `0.0.x`.

## [0.1.0] - 2026-12-13

Both crates graduate to `0.1.0`. `neotales-config-keepass` pins `neotales-config = "=0.1.0"`. The
`dotenv` feature now depends on `neotales-dotenv` 0.1.0 and `neotales-env` 0.1.0, and the KeePass
provider depends on `neotales-keepass` 0.1.0. No prerelease version remains in the normal dependency
tree.

### `neotales-config`

#### Added

- Core read accessors: `get_optional`, `keys`, `iter`, `len`, `is_empty`, `parent`, `root`, and
  `focused_origin`. `Value` gains `as_str`, `as_bool`, `as_i128`, `as_i64`, `as_u64`, `as_f64`,
  `as_datetime`, and `is_null`, plus `From<usize>` and `From<isize>`. `Arguments::from_strs`
  builds argument vectors from string-like items.
- Bounded file reads. Every file provider accepts `.max_bytes(usize)`; the default is
  `DEFAULT_MAX_FILE_BYTES` (16 MiB). A file larger than the cap rejects the source instead of being
  read unbounded. Reads require a regular file by pre-open `stat` and post-open `fstat`, and the
  reload `Fingerprint::of` is bounded the same way.
- A single leading UTF-8 BOM (`\u{FEFF}`) is stripped uniformly in `read_text` across all text
  formats.
- Depth cap `MAX_DEPTH = 128`, enforced iteratively in `load_roots` across every parser, custom
  `Source`, and `Builder::memory`, with a lexical bracket and brace pre-scan in the JSON5 provider
  before `json5::from_str`. `Value` clones and drops iteratively. Non-finite floats are rejected
  everywhere.

#### Changed

- Duplicate keys now reject the source in JSON, JSON5, JSONC, TOML, YAML, and INI. No format keeps
  the later value.
- Dotenv follows `neotales-dotenv` 0.1.0 and `neotales-env` 0.1.0. Single-quoted values are
  literal, variable names are ASCII identifiers, and `${NAME:=text}` expands the operand once
  before storing it in the per-load scope. Each expanded value and the aggregate expanded bytes of
  a load are capped at `max_bytes`.
- `Subscription::recv` and `Subscription::recv_timeout` now take `&mut self`. `Value`,
  `SourceErrorKind`, `RefreshOutcome`, `WatchError`, and `Case` are `#[non_exhaustive]`.
- `Error::Display` escapes control characters and backquotes in paths and source names.

#### Performance

- Provenance lives in an `OriginNode` tree that mirrors the merged maps. Reads (`get`,
  `get_optional`, `get_or`, `has`) use a borrowed-segment path with zero allocation up to depth
  8, and `origin` uses a borrowed-segment lookup. `keys` and `Environment::from_pairs` avoid
  extra sorts, TOML streams through `toml::Deserializer`, and INI holds the current section by
  mutable reference. A new `hot-path` Criterion group measures `get`, `origin`, `child`, and
  `focused_get`.

### `neotales-config-keepass`

#### Changed

- Migrated to `neotales-keepass` 0.1.0. `KeePassOptions` is now builders only with private fields
  and `with_*` methods, including `with_limits` for the full `KdbxReadLimits` value and
  `with_max_key_file_bytes` for the key-file read cap (default 64 KiB).
- `KdbxReadLimits::default()` still rejects KDBX 3 vaults; `with_kdbx3(true)` opts in.
  `KeePassOptions::with_password` holds a zeroized `SecretString` for the source and reload
  lifetime, so `with_credentials` is the path for external secret stores.
- Tree mode rejects an included group name, entry title, or emitted field key that contains the
  configured delimiter, and rejects an included title or field key that contains `#` when `#<field>`
  emission is enabled. An entry without a `Password` field still contributes no password key in tree
  mode rather than failing.

### Workspace

- Release pipeline hardening: `vjs` tooling at `v0.0.0-alpha.15`, `setup-rust` cache, persisted
  credentials off on checkouts, hardened `check-release-tag` and `stage-gate`, OIDC publish
  verification, and root `AGENTS.md`.

## [0.0.0-alpha.3] - 2026-12-10

- Bumped both crates to `0.0.0-alpha.3`. The `dotenv` feature depends on `neotales-dotenv`
  `0.0.0-alpha.1` and `neotales-env` `0.0.0-alpha.2`. The KeePass provider depends on
  `neotales-keepass` `0.0.0-alpha.6` and pins `neotales-config` to `0.0.0-alpha.3`.
- Migrated workspace and CI automation tooling to VaelJS.

## [0.0.0-alpha.2] - 2026-12-08

- Bumped both crates to `0.0.0-alpha.2`. The `dotenv` feature depends on `neotales-dotenv`
  `0.0.0-alpha.1` and `neotales-env` `0.0.0-alpha.1`. The KeePass provider depends on
  `neotales-keepass` `0.0.0-alpha.6`.
- Decoupled the optional file not-found check from the `reload` feature, so `.optional(true)` works
  on a plain `build()` without `reload`.

## [0.0.0-alpha.1] - 2026-12-08

- Bumped both crates to `0.0.0-alpha.1`. The `dotenv` feature depends on `neotales-dotenv`
  `0.0.0-alpha.1` and `neotales-env` `0.0.0-alpha.1`. The KeePass provider depends on
  `neotales-keepass` `0.0.0-alpha.6` and pins `neotales-config` to `0.0.0-alpha.1`.
- Added crates.io, docs.rs, and CI badges to the crate READMEs.

## [0.0.0-alpha.0] - 2026-12-05

First published package version. The `dotenv` feature depends on `neotales-dotenv` `0.0.0-alpha.1`
and `neotales-env` `0.0.0-alpha.1`. The KeePass provider depends on `neotales-keepass`
`0.0.0-alpha.3` and pins `neotales-config` to `0.0.0-alpha.0`. The version was prepared on 2026-12-05
with docs.rs metadata; the work below landed in November and early December 2026.

### `neotales-config`

#### Added

- Core merge: ordered sources into one immutable typed snapshot, later sources win per key, nested
  maps merge, arrays replace, and per-node provenance tracks the source that wrote each node.
- Typed reads that are kind strict, a validated path delimiter (`.`, `:`, `/`, `,`, `|`), and
  sanitized errors that never echo values.
- `args`, `environment`, and `dotenv` sources. Dotenv expansion runs in source order from earlier
  assignments and then the process environment.
- JSON, JSONC, JSON5, TOML, YAML, and INI file sources. TOML date-times are typed as `DateTime`,
  YAML uses the 1.2 core schema, and exact integer handling covers `i128` with no rounding.
- The `reload` feature: a cloneable `Reload` holder, manual refresh, coalesced subscriptions, and
  an explicit polling watcher that keeps the previous snapshot on failure.
- A reproducible Criterion benchmark suite for the file providers and the core merge.
- Optional file sources (`.optional(true)`) and per-source change watching
  (`.reload_on_change(false)`).

#### Fixed

- Reload semantics: paired generation and snapshot reads, retry of failed polls without a watched
  file change, and not treating an unreadable watched path as an absence.
- Nested dotenv references split at the outer operator and bounded depth.
- Windows test gates and a non-directory parent check for the watcher.

### `neotales-config-keepass`

#### Added

- Opt-in KeePass KDBX source with explicit UUID mappings and tree mapping by group and entry title.
- `Builder` extension (`with_keepass`, `with_keepass_options`), an `reload` feature that forwards
  the core watcher path, and docs.rs metadata.
- Fields opt in via `#<field>` emission and path prefix filtering. Optional vaults and per-source
  change watching mirror the core file flags.
