# rs-config

`neotales-config` merges ordered configuration sources into one immutable, typed snapshot: later
sources win per key, nested maps merge, and every node records the source that wrote it.
`neotales-config-keepass` adds an opt-in KeePass KDBX source in a separate crate, so the core never
compiles a vault codec.

By [x0craft](https://github.com/x0craft).

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-config)

This repository is a virtual Cargo workspace. There is no root package: every crate is a top-level
directory, and a crate that shares this group's version gets its own directory rather than a place
under `crates/`.

| Crate | Directory | README |
| --- | --- | --- |
| `neotales-config` | `config/` | [config/README.md](config/README.md) |
| `neotales-config-keepass` | `keepass/` | [keepass/README.md](keepass/README.md) |

Each crate README lives in its own member directory and holds the install lines, samples, and
licence for that crate. This file is only the workspace index.

A member exists only when it ships, so there are no placeholder crates. Planned remote and cloud
configuration store crates are tracked in [TODO.md](TODO.md). The shared toolchain, formatting,
lint, audit, and release configuration live at the root and apply to every member.

Version history for both crates lives in [CHANGELOG.md](CHANGELOG.md).

## Licence

[MIT](LICENSE.md)

The core crate contracts are documented in
[config/docs/contracts.md](https://github.com/neotales/rs-config/blob/dev/config/docs/contracts.md).
