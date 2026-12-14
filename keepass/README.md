# neotales-config-keepass

KeePass KDBX configuration source for `neotales-config` with one-call tree mapping, prefix
filtering, or explicit UUID mappings.

By [x0craft](https://github.com/x0craft).

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-config)

[![crates.io](https://img.shields.io/crates/v/neotales-config-keepass.svg)](https://crates.io/crates/neotales-config-keepass) [![docs.rs](https://docs.rs/neotales-config-keepass/badge.svg)](https://docs.rs/neotales-config-keepass) [![CI](https://github.com/neotales/rs-config/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-config/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-config
cargo add neotales-config-keepass
```

Add `--features reload` when using `Builder::build_reloadable`:

```sh
cargo add neotales-config-keepass --features reload
```

Add `neotales-keepass` directly only when constructing `KeePassFile`, `Mapping`, `KdbxReadLimits`,
or a custom `CredentialFactory`.

## What you can do 🔐

**Load a vault with one call.** `KeePassBuilderExt::with_keepass` extends
`neotales_config::Builder` and maps groups into nested maps. Each entry's `Password` field maps to
`<group>.<title>`. Entry `#<field>` keys stay disabled by default. An entry without a `Password`
field contributes no password key in tree mode rather than failing. `KeePassOptions::with_password`
holds the password in a zeroized `SecretString` for the source and reload lifetime, so use
`with_credentials` when the secret comes from an external store.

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
specific entry or group paths via `with_include_paths`, expose fields via `with_allowed_field`,
configure key files, `with_root_group`, `with_optional`, and `with_reload_on_change`. Pass
`with_limits` to replace the default read budgets and `with_max_key_file_bytes` to cap key-file
reads (default 64 KiB). `KdbxReadLimits::default()` rejects KDBX 3 vaults; opt in with
`with_kdbx3(true)`. Tree mode rejects an included group name, entry title, or emitted field key
that contains the configured delimiter, and rejects an included title or field key that contains
`#` when `#<field>` emission is enabled. Excluded branches are not checked.

```rust,no_run
use neotales_config::Builder;
use neotales_config_keepass::{KeePassBuilderExt, KeePassOptions};
use neotales_keepass::KdbxReadLimits;

let config = Builder::new()
    .with_keepass_options(
        "secrets/local.kdbx",
        KeePassOptions::password("from-the-caller")
            .with_name("vault")
            .with_key_file("secrets/local.key")
            .with_limits(KdbxReadLimits::default().with_kdbx3(true))
            .with_max_key_file_bytes(64 * 1024)
            .with_root_group("prod")
            .with_include_paths(["database", "shared.api_key"])
            .with_allowed_field("UserName")
            .with_optional(true)
            .with_reload_on_change(false),
    )
    .build()
    .expect("configuration builds");

let user = config.get::<String>("database.primary#UserName").unwrap();
assert!(!user.is_empty());
```

**Map exact entries by UUID.** Pass `Mapping` values to `KeePassOptions::with_mappings` or use
`KeePassFile::new` with a `CredentialFactory` when you want a strict allowlist instead of walking
the vault tree. `KeePassFile` keeps the whole `KdbxReadLimits` value, so pass
`KdbxReadLimits::default()` to reject KDBX 3 unless `.with_kdbx3(true)` opts in.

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

let mut subscription = reload.subscribe();
let watcher = reload.start_watching(Duration::from_secs(1)).expect("vault path is watchable");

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
