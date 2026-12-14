# Repository guide

This virtual workspace contains two lockstep shippable crates: `neotales-config` (`config/`)
and `neotales-config-keepass` (`keepass/`). Keep changes scoped to the crate that owns
the behavior, and update its README and documentation when public behavior changes. Do not wrap
crates under a `crates/` directory.

## Toolchain and safety boundary

- Rust toolchain and MSRV: `1.100.0` (pinned in [rust-toolchain.toml](rust-toolchain.toml);
  `rust-version = "1.100"` in workspace and all member manifests).
- Safety boundary: `[workspace.lints.rust]` sets `unsafe_code = "forbid"`. Both crates compile with
  zero `unsafe` code (`#![forbid(unsafe_code)]` via workspace lints).

## Feature matrix

- `neotales-config` (`default = []`): process-local configuration core. Every provider is opt-in, so
  the default build compiles no provider and no optional dependency.
  - `args`: argv parsing source (`args` code, no extra crate).
  - `environment`: process-environment source.
  - `dotenv`: dotenv and env expansion (`dep:neotales-dotenv`, `dep:neotales-env`).
  - `json`: JSON file source (`dep:serde_json`).
  - `json5`: JSON5 file source (`dep:json5`).
  - `jsonc`: JSONC file source (`dep:jsonc-parser`).
  - `toml`: TOML file source (`dep:toml`).
  - `yaml`: YAML file source (`dep:saphyr`, `dep:saphyr-parser`).
  - `ini`: INI file source (code only, no extra crate).
  - `reload`: cloneable snapshot holder, manual refresh, subscriptions, and the polling watcher
    (std only; no parser, no async runtime, no thread until `Reload::start_watching`).
- `neotales-config-keepass` (`default = []`): KeePass KDBX provider.
  - `reload`: forwards `neotales-config/reload` so callers name the provider feature and get the
    whole watcher path (`Builder::build_reloadable`, `Reload`, `Watcher`).

Feature isolation is enforced by CI: `cargo tree -p neotales-config --no-default-features` must
contain no KeePass crate, and clippy/test/doctest/doc run both `--no-default-features` and
`--all-features` so the vault provider cannot become part of the default build.

## Checks

Use the pinned toolchain and committed lockfile:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --no-default-features -- -D warnings
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-targets --no-default-features
cargo test --locked --workspace --all-targets --all-features
cargo test --locked --workspace --doc --no-default-features
cargo test --locked --workspace --doc --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --all-features --no-deps
cargo deny --locked check
cargo audit --deny yanked --file Cargo.lock
cargo package --workspace --locked
cargo tree --locked --workspace --all-features -e normal
vjs .github/scripts/check-action-pins.vts
vjs .github/scripts/check-msrv.vts
vjs test eng/release/stage-gate.test.vts
./eng/release/stage-gate gate --self-test
```

For non-prerelease releases, the normal dependency tree must contain zero prerelease versions.
Both crate directories (`config/` and `keepass/`) must contain `LICENSE.md` alongside
`README.md`; inspect both packaged `.crate` archives for `README.md` and `LICENSE.md`, unpack
`neotales-config` into project scratch under `${NEOTALES_WORK_DIR:-$HOME/work}/tmp/rs-config/`,
run `cargo test --all-features` and `cargo test --doc --all-features` there, and remove the
throwaway unpacked directory. Linux, macOS, and Windows are supported CI test lanes.

## Security invariants

- **Untrusted inputs:** configuration files, environment/argv contents, and KDBX vaults may be
  attacker-influenced. File reads must be bounded and regular-file-only, parser depth and
  interpolation expansion must be capped, and load errors must stay value-free: `SourceError`
  carries a kind only and `Error::source()` is `None`. Never surface file bytes, secret
  values, or parser text in errors or logs.
- **No secret disclosure:** `Config` `Debug` prints metadata only and `Value` `Debug` is
  documented as do-not-log. KeePass `Mapping`/`KeePassFile`/`KeePassOptions` `Debug` print
  counts only; upstream codec error text is mapped by kind, never forwarded. Never format
  passwords, key material, or secret values in `Debug` or `Display`.
- **Reload safety:** watcher fingerprints are bounded, the refresh lock is never held across
  an unbounded read, and poisoned locks are recovered, never propagated. `Watcher` ownership
  joins its thread on drop.

## Scripting and git conventions

- Use VaelJS (`vjs`, `.vts`) for workspace and CI automation scripts rather than Python (`python3` / `.py`).
- Default branch is `dev`. CI runs on every branch (`branches: ["**"]`).
- `SSH_AUTH_SOCK` is unset in agent sessions; set `SSH_AUTH_SOCK=/run/user/1000/ssh-agent.socket`
  before `git push` or `git fetch`. Never push with the `gh` OAuth token.

## Release constraints

Both manifests share one version (`0.1.0`+), with `neotales-config-keepass` pinning
`neotales-config = { version = "=X.Y.Z", path = "../config", ... }`, and both `config/LICENSE.md`
and `keepass/LICENSE.md` present so `cargo package` includes `LICENSE.md` in each
`.crate` archive. Tag `vX.Y.Z` only after both manifests, sibling pins, and `Cargo.lock` agree,
all locked gates pass, and the commit is pushed to `dev`. Publish `neotales-config` before
`neotales-config-keepass`. Follow [RELEASE.md](RELEASE.md); never retag or republish an already
uploaded version.

## Public documentation

- Workspace overview and quickstart live in [README.md](README.md).
- Crate guides live in [config/README.md](config/README.md) and
  [keepass/README.md](keepass/README.md).
- Release procedure and failure recovery live in [RELEASE.md](RELEASE.md).
