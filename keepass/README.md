# neotales-config-keepass

KeePass KDBX configuration source for `neotales-config` with one-call tree mapping, prefix
filtering, or explicit UUID mappings.

By [x0craft](https://github.com/x0craft).

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-config)

[![crates.io](https://img.shields.io/crates/v/neotales-config-keepass.svg)](https://crates.io/crates/neotales-config-keepass) [![docs.rs](https://docs.rs/neotales-config-keepass/badge.svg)](https://docs.rs/neotales-config-keepass) [![CI](https://github.com/neotales/rs-config/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-config/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-config@0.0.0-alpha.3
cargo add neotales-config-keepass@0.0.0-alpha.3
```

Add `--features reload` when using `Builder::build_reloadable`. Add
`neotales-keepass@0.0.0-alpha.6` directly only when constructing `KeePassFile`, `Mapping`,
`KdbxReadLimits`, or a custom `CredentialFactory`.

```sh
cargo add neotales-config-keepass@0.0.0-alpha.3 --features reload
```

## What you can do 🔐

**Load a vault with one call.** `KeePassBuilderExt::with_keepass` extends
`neotales_config::Builder` and maps groups into nested maps. Each entry's `Password` field maps to
`<group>.<child-group>.<title>`. Entry `#<field>` keys stay disabled by default.

```rust,no_run
use neotales_config::Builder;
use neotales_config_keepass::KeePassBuilderExt;

let config = Builder::new()
    .with_keepass("secrets/application.kdbx", "from-the-caller")
    .build()
    .expect("vault loads");

let password = config.get::<String>("database.primary").unwrap();
assert!(!password.is_empty());
```

**Filter paths and opt into fields.** `with_keepass_options` accepts `KeePassOptions` to include
specific entry or group paths via `include_paths`, expose fields via `allowed_fields` or
`include_fields`, or configure key files, `root_group`, `optional`, and `reload_on_change`.

```rust,no_run
use neotales_config::Builder;
use neotales_config_keepass::{KeePassBuilderExt, KeePassOptions};

let config = Builder::new()
    .with_keepass_options(
        "secrets/local.kdbx",
        KeePassOptions {
            name: "vault".into(),
            password: Some("from-the-caller".into()),
            key_file: Some("secrets/local.key".into()),
            root_group: Some("prod".into()),
            include_paths: vec!["database".into(), "shared.api_key".into()],
            allowed_fields: vec!["UserName".into()],
            optional: true,
            reload_on_change: false,
            ..KeePassOptions::default()
        },
    )
    .build()
    .expect("configuration builds");

let user = config.get::<String>("database.primary#UserName").unwrap();
assert!(!user.is_empty());
```

**Map exact entries by UUID.** Pass `Mapping` values to `KeePassOptions::mappings` or use
`KeePassFile::new` with a `CredentialFactory` when you want a strict allowlist instead of walking
the vault tree.

```rust,no_run
use neotales_config::{Builder, SourceError};
use neotales_config_keepass::{KeePassFile, Mapping};
use neotales_keepass::{KdbxCredentials, KdbxReadLimits, KdbxUuid};

let entry = KdbxUuid::from_base64("EREREREREREREREREREREQ==").expect("fixed UUID");

let vault = KeePassFile::new(
    "secrets/application.kdbx",
    KdbxReadLimits::default(),
    || KdbxCredentials::password(b"from-the-caller").map_err(|_| SourceError::unavailable()),
)
.mapping(Mapping::new(entry, "UserName", "database.user"))
.mapping(Mapping::new(entry, "Password", "database.password"));

let config = Builder::new()
    .source("vault", vault)
    .build()
    .expect("vault loads");

assert!(config.has("database.password").unwrap());
```

**Reload and watch a vault.** With the `reload` feature, `Reload::start_watching` polls the KDBX
file and keeps the previous snapshot if a reload fails.

```rust,no_run
use std::time::Duration;

use neotales_config::Builder;
use neotales_config_keepass::KeePassBuilderExt;

let reload = Builder::new()
    .with_keepass("secrets/application.kdbx", "from-the-caller")
    .build_reloadable()
    .expect("initial load succeeds");

let subscription = reload.subscribe();
let watcher = reload
    .start_watching(Duration::from_secs(1))
    .expect("vault path is watchable");

if let Ok(updated) = subscription.recv_timeout(Duration::from_secs(30)) {
    assert!(updated.has("database.primary").unwrap());
}
watcher.stop();
```

Published snapshots hold mapped values as plaintext `Value::String` entries in memory, so do not
log a `Config`, `Value`, or `Reload` that contains vault fields. `KeePassFile`, `KeePassOptions`,
and `Mapping` redact paths, filters, keys, and credentials in `Debug` and return kind-only
`SourceError` values.

## Licence

[MIT](LICENSE.md)
