# neotales-config

Merge ordered configuration sources into one immutable, typed snapshot.

By [x0craft](https://github.com/x0craft).

[![Neotales](https://github.com/neotales/brand/raw/main/assets/logo.png)](https://github.com/neotales/rs-config)

[![crates.io](https://img.shields.io/crates/v/neotales-config.svg)](https://crates.io/crates/neotales-config) [![docs.rs](https://docs.rs/neotales-config/badge.svg)](https://docs.rs/neotales-config) [![CI](https://github.com/neotales/rs-config/actions/workflows/ci.yml/badge.svg)](https://github.com/neotales/rs-config/actions/workflows/ci.yml)

## Install

```sh
cargo add neotales-config@0.0.0-alpha.3
```

No feature is on by default, and the core has no parser or network dependencies. Enable only the
sources you read:

```sh
cargo add neotales-config@0.0.0-alpha.3 --features args,environment,toml,reload
```

| Feature | Provider | Reads | Adds |
| --- | --- | --- | --- |
| none | `Builder::memory`, `Builder::source` | caller-supplied values and closures | nothing |
| `args` | `Builder::arguments`, `Arguments` | already-tokenized `OsString` argv | code |
| `environment` | `Builder::environment`, `Environment` | process environment or fixed pairs | code |
| `dotenv` | `Builder::dotenv_file`, `DotenvFile` | one caller-supplied dotenv file | `neotales-dotenv`, `neotales-env` |
| `json` | `Builder::json_file`, `JsonFile` | RFC 8259 JSON | `serde_json` |
| `json5` | `Builder::json5_file`, `Json5File` | JSON5 1.0 | `json5` |
| `jsonc` | `Builder::jsonc_file`, `JsoncFile` | JSON plus comments | `jsonc-parser` |
| `toml` | `Builder::toml_file`, `TomlFile` | TOML 1.1 | `toml` |
| `yaml` | `Builder::yaml_file`, `YamlFile` | YAML 1.2 core schema | `saphyr`, `saphyr-parser` |
| `ini` | `Builder::ini_file`, `IniFile` | the INI dialect in `docs/contracts.md` | code |
| `reload` | `Builder::build_reloadable`, `Reload` | source reload, subscriptions, polling | code, no thread until started |

Each format feature is isolated. Enabling `json` compiles only `serde_json`, while `args`,
`environment`, `ini`, and `reload` add no external crate.

## What you can do ⚙️

**Merge defaults and an overlay.** Later sources win per key, nested maps merge, and arrays replace.

```rust
use neotales_config::{Builder, Value};

let config = Builder::new()
    .memory(
        "defaults",
        Value::map([(
            "http",
            Value::map([
                ("port", Value::from(8080_i64)),
                ("host", Value::from("localhost")),
            ]),
        )]),
    )
    .memory(
        "overlay",
        Value::map([("http", Value::map([("port", Value::from(9090_i64))]))]),
    )
    .build()
    .expect("configuration builds");

assert_eq!(config.get::<u16>("http.port").unwrap(), 9090);
assert_eq!(config.get::<String>("http.host").unwrap(), "localhost");
```

**Read a typed document.** `get` deserializes one key, and `load` deserializes a focused subtree.
A missing path and a wrong type return distinct errors, and numbers never coerce from strings or
across integer and float kinds.

```rust
use neotales_config::{Builder, Value};
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
struct Http {
    port: u16,
    host: String,
}

let config = Builder::new()
    .memory(
        "defaults",
        Value::map([(
            "http",
            Value::map([
                ("port", Value::from(8080_i64)),
                ("host", Value::from("localhost")),
            ]),
        )]),
    )
    .build()
    .expect("configuration builds");

let http = config.child("http").unwrap().load::<Http>().unwrap();
assert_eq!(http.port, 8080);
```

**Ask where a value came from.** `origin` records the source that introduced or last replaced each
node.

```rust
use neotales_config::{Builder, Value};

let config = Builder::new()
    .memory(
        "defaults",
        Value::map([("http", Value::map([("port", Value::from(8080_i64))]))]),
    )
    .memory(
        "overlay",
        Value::map([("http", Value::map([("port", Value::from(9090_i64))]))]),
    )
    .build()
    .expect("configuration builds");

assert_eq!(config.origin("http.port").unwrap(), "overlay");
assert_eq!(config.origin("http").unwrap(), "defaults");
```

**Choose the path delimiter.** The default is `.`; `:`, `/`, `,`, and `|` are also supported. Other
characters fail at `build()` with an invalid-delimiter error.

```rust
use neotales_config::{Builder, Value};

let config = Builder::new()
    .delimiter(':')
    .memory(
        "defaults",
        Value::map([
            ("http", Value::map([("port", Value::from(8080_i64))])),
            ("http.port", Value::from(9090_i64)),
        ]),
    )
    .build()
    .expect("configuration builds");

assert_eq!(config.get::<i64>("http:port").unwrap(), 8080);
assert_eq!(config.get::<i64>("http.port").unwrap(), 9090);
```

**Read arguments, environment variables, and dotenv files.** Enable `args`, `environment`, and
`dotenv` to map tokenized `OsString` flags, environment variables, and interpolated `.env` files.

```rust
use std::ffi::OsString;

use neotales_config::{Arguments, Builder, Case, Environment};

let config = Builder::new()
    .environment(
        "env",
        Environment::from_pairs([("APP_HTTP_PORT", "8080")])
            .prefix("APP_")
            .separator("_")
            .case(Case::Lower),
    )
    .arguments(
        "args",
        Arguments::new([
            OsString::from("--http.port=9090"),
            OsString::from("--verbose"),
            OsString::from("--no-color"),
        ]),
    )
    .build()
    .expect("configuration builds");

assert_eq!(config.get::<String>("http.port").unwrap(), "9090");
assert!(config.get::<bool>("verbose").unwrap());
assert!(!config.get::<bool>("color").unwrap());
```

```rust,no_run
use neotales_config::{Builder, DotenvFile};

let config = Builder::new()
    .dotenv_file(
        "dotenv",
        DotenvFile::new("config/.env")
            .prefix("APP_")
            .with_environment([("HOME", "example-home")]),
    )
    .build()
    .expect("configuration builds");

assert_eq!(config.get::<String>("http.port").unwrap(), "8080");
```

**Read configuration files.** Each file format uses an explicit constructor. Files are required and
watched by default; call `.optional(true)` to accept a missing file and `.reload_on_change(false)`
to skip polling it.

```rust,no_run
use neotales_config::{
    Builder, IniFile, Json5File, JsonFile, JsoncFile, TomlFile, YamlFile,
};

let config = Builder::new()
    .json_file("defaults", JsonFile::new("config/defaults.json"))
    .json5_file("json5", Json5File::new("config/extra.json5").optional(true))
    .jsonc_file("jsonc", JsoncFile::new("config/editor.jsonc").optional(true))
    .toml_file("site", TomlFile::new("config/site.toml"))
    .yaml_file("overlay", YamlFile::new("config/overlay.yaml"))
    .ini_file(
        "local",
        IniFile::new("config/local.ini")
            .optional(true)
            .reload_on_change(false),
    )
    .build()
    .expect("configuration builds");

assert!(!config.has("local.missing").unwrap());
```

**Reload and watch.** The `reload` feature builds a cloneable `Reload` handle that keeps the last
valid snapshot if a reload fails, coalesces subscriber updates, and polls only when
`start_watching` is called.

```rust,no_run
use std::time::Duration;

use neotales_config::{Builder, TomlFile};

let reload = Builder::new()
    .toml_file("app", TomlFile::new("config/app.toml"))
    .build_reloadable()
    .expect("initial load succeeds");

let outcome = reload.refresh();
println!("{outcome:?}");

let mut subscription = reload.subscribe();
let watcher = reload
    .start_watching(Duration::from_millis(250))
    .expect("a file source is watchable");
if let Ok(config) = subscription.recv_timeout(Duration::from_secs(5)) {
    println!("http.port = {}", config.get::<u16>("http.port").unwrap());
}
watcher.stop();
```

**Implement a custom source.** Any `Fn() -> Result<Value, SourceError> + Send + Sync` closure
implements `Source`. Errors carry only a `SourceErrorKind`, so provider errors never leak values.

```rust
use neotales_config::{Builder, SourceError, Value};

let config = Builder::new()
    .source("computed", || {
        Ok::<_, SourceError>(Value::map([("workers", Value::from(4_i64))]))
    })
    .build()
    .expect("configuration builds");

assert_eq!(config.get::<u8>("workers").unwrap(), 4);
```

See [docs/contracts.md](docs/contracts.md) for format dialects, dotenv interpolation rules, and the
full reload contract. Do not log a `Config` or `Value` that holds secrets, because snapshots keep
plaintext in memory.

## Licence

[MIT](LICENSE.md)
