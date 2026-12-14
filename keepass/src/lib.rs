#![allow(
    clippy::doc_markdown,
    reason = "KeePass is the product name and reads correctly as plain text; the acronyms used \
              here (KDBX, KDF, UUID) are not flagged by the lint"
)]

//! KeePass KDBX configuration source for [`neotales_config`].
//!
//! Register a vault directly on [`neotales_config::Builder`] via [`KeePassBuilderExt::with_keepass`]
//! or [`KeePassBuilderExt::with_keepass_options`], or construct [`KeePassFile`] with explicit
//! [`Mapping`] rules when you need a strict UUID allowlist.
//!
//! This crate is separate from `neotales-config` on purpose. The core crate has no dependency on
//! `neotales-keepass`; a program that never registers this provider compiles no KDBX codec and no
//! cryptography.
//!
//! # Contract
//!
//! - The KDBX path is explicit. The provider never searches a directory, reads a key file, or
//!   prompts. Only regular files are opened: the path is checked with `metadata` before opening
//!   and the descriptor is re-checked after opening, so directories, FIFOs, devices, and sockets
//!   fail with [`neotales_config::SourceError::unavailable`] without blocking or asking for
//!   credentials. The open file is read-only, never written, and handed to the codec, which
//!   reads it within the supplied [`neotales_keepass::KdbxReadLimits`] budgets.
//! - [`CredentialFactory`] is called at most once for every load, after the mappings validate and
//!   the file opens successfully. A load is the initial build, a manual
//!   `neotales_config::Reload::refresh`, or a polling pass that actually loads because a watched
//!   file changed, a watched path could not be read, or an earlier load failed. A polling pass
//!   that loads for none of those reasons does not call the factory, and neither does a load that
//!   fails validation or cannot open the file. A credential-only change triggers no poll of its
//!   own, but any load reads the credentials again; call `Reload::refresh` after rotating a
//!   credential. The returned [`neotales_keepass::KdbxCredentials`] is dropped after that load.
//! - [`KeePassFile::new`] requires [`neotales_keepass::KdbxReadLimits`]. [`KeePassOptions`]
//!   defaults to [`neotales_keepass::KdbxReadLimits::default`] and lets callers override budgets
//!   explicitly. The default has `allow_kdbx3 == false`, so legacy KDBX 3 vaults are rejected
//!   unless the caller opts in with `.with_kdbx3(true)`. The password, when configured through
//!   [`KeePassOptions`], is held in a zeroizing `SecretString` for the lifetime of the options
//!   value and the built source across every reload, then wiped on drop; each load derives fresh
//!   credentials from the factory and drops them when the load finishes.
//! - With explicit [`Mapping`] rules, every mapping names an entry UUID, a field key, and a
//!   configuration path. A mapped entry that is absent, a mapped field that is absent or not UTF-8,
//!   a duplicate mapping, a duplicate path, a path that is a prefix of another path, an invalid
//!   path, and an unsupported delimiter all reject the source. A rejected source never contributes a
//!   partial tree.
//! - In tree mode (used by [`KeePassBuilderExt::with_keepass`], [`KeePassBuilderExt::with_keepass_options`]
//!   with no explicit mappings, or [`KeePassFile::tree`]), groups become nested maps and each
//!   entry's `Password` field maps to `<group>.<title>`. Entry `#<field>` keys are omitted by
//!   default; enable them with [`KeePassOptions::with_include_fields`] (`true` for all fields) or
//!   [`KeePassOptions::with_allowed_field`] (allowlist of exact field keys). Use
//!   [`KeePassOptions::with_include_path`] to include only entries matching at least one group or
//!   entry path prefix. Duplicate titles, group/entry name collisions, and included entries without
//!   a `Title` field reject the source. Tree mode also rejects an included group name, entry title,
//!   or emitted field key that contains the configured delimiter, and rejects an included title or
//!   field key that contains `#` when `#<field>` emission is enabled; excluded branches are not
//!   checked. Tune budgets with [`KeePassOptions::with_limits`] (including `.with_kdbx3(true)` to
//!   opt in to legacy KDBX 3) and the key-file cap with
//!   [`KeePassOptions::with_max_key_file_bytes`]. The recycle bin is skipped unless
//!   [`KeePassOptions::with_include_recycle_bin`] is `true`.
//! - A field value becomes [`neotales_config::Value::String`]. A field key is matched exactly and
//!   case-sensitively against the entry's ordered field list. Presence comes from that list, not
//!   from the codec's entry properties: an absent field rejects the source, and an explicitly
//!   empty field is a present empty string. An entry without a `Password` field contributes no
//!   password key in tree mode rather than failing. See [Field presence](#field-presence) for
//!   `Title`.
//! - Paths are split on [`KeePassFile::delimiter`], `.` by default. The supported set is the core
//!   builder's: `.`, `:`, `/`, `,`, and `|`. To read the mapped paths back with a string path, the
//!   core builder must use the same delimiter.
//! - [`KeePassFile::optional`] with `true` makes only an actual not-found from opening the KDBX
//!   path an empty source. The credential factory is not called for an absent optional vault,
//!   because no file was opened. A directory, a permission failure, a corrupt or truncated
//!   document, wrong credentials, an exceeded limit, and a mapping that does not resolve still
//!   reject the source. The default is `false`: the vault is required.
//! - [`Source::watch_paths`](neotales_config::Source::watch_paths) reports the KDBX path even when
//!   the file does not exist yet. [`KeePassFile::reload_on_change`] with `false` keeps the path out
//!   of the polling watcher on this source's account only: any poll that performs a load for
//!   another reason still loads the vault, and a manual `neotales_config::Reload::refresh` always
//!   loads it. The path stays watched if another source reports it. The default is `true`.
//!   With the core `reload` feature, the explicit polling watcher therefore notices a replacement
//!   and a failed reload leaves the previous good snapshot in place. This crate's own `reload`
//!   feature only forwards that core feature.
//!
//! # Field presence
//!
//! The published `neotales-keepass` codec keeps every KDBX `<String>` element in
//! [`neotales_keepass::Entry::field`]. That includes the conventional `Title`, `UserName`,
//! `Password`, `URL`, and `Notes` elements, so they distinguish an absent field from an explicitly
//! empty one: absent is `None` and rejects the source, while present-but-empty is `Some` with an
//! empty value and reads as `""`.
//!
//! KeePassXC's KDBX XML writes the entry title as a normal
//! `<String><Key>Title</Key><Value>…</Value></String>` element, so `Title` is a field-list entry
//! like any other key. The codec also exposes [`neotales_keepass::Entry::title`], which returns
//! the `Title` field only when it is present as plain unprotected text, and `None` when it is
//! absent, memory-protected, or not UTF-8. This provider never reads `Entry::title`: a
//! memory-protected `Title` must still map in tree mode, and only the field list distinguishes
//! an absent `Title` (which fails closed) from a present-but-protected one. A vault without a
//! literal `Title` field fails closed.
//!
//! # Secrets
//!
//! **A published snapshot contains the mapped field values in plaintext.**
//! [`neotales_config::Value::String`] has no
//! protection: it is ordinary, un-zeroized memory, it is copied into the immutable snapshot, and
//! the snapshot stays alive as long as any [`neotales_config::Config`] clone or reload subscriber
//! notification references it. This crate makes no claim about memory zeroization, page locking,
//! swap, hibernation, core dumps, or a process that is inspected while it runs. Do not log a value
//! tree or a configuration snapshot that contains a vault field, and do not keep one longer than
//! the process needs it.
//!
//! Errors and [`fmt::Debug`](std::fmt::Debug) are redacted. The provider does not put a path, an
//! entry UUID, a field key, a mapped value, or a `neotales-keepass` error message on an error. A
//! [`neotales_config::SourceError`] carries a kind only, and the credential factory is required to
//! use that same kind-only type, so a caller's credential-store text cannot leak through this
//! crate either.
//!
//! # Examples
//!
//! ```no_run
//! use neotales_config::Builder;
//! use neotales_config_keepass::{KeePassBuilderExt, KeePassOptions};
//!
//! # fn main() -> Result<(), neotales_config::Error> {
//! let config = Builder::new()
//!     .with_keepass("secrets/application.kdbx", "from-the-caller")
//!     .build()?;
//! let _password = config.get::<String>("database.primary")?;
//!
//! let filtered_vault = Builder::new()
//!     .with_keepass_options(
//!         "secrets/local.kdbx",
//!         KeePassOptions::password("from-the-caller")
//!             .with_allowed_field("UserName")
//!             .with_include_path("database")
//!             .with_optional(true),
//!     )
//!     .build()?;
//! # let _user = filtered_vault.get::<String>("database.primary#UserName")?;
//! # Ok(())
//! # }
//! ```

mod ext;
mod mapping;
mod source;

pub use self::ext::{DEFAULT_MAX_KEY_FILE_BYTES, KeePassBuilderExt, KeePassOptions};
pub use self::mapping::Mapping;
pub use self::source::{CredentialFactory, KeePassFile};

#[cfg(all(doctest, feature = "reload"))]
#[doc = include_str!("../README.md")]
mod readme_doctests {}
