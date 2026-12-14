use std::{
    fmt,
    fs::{self, File},
    io::Read as _,
    path::PathBuf,
};

use neotales_config::{Builder, SourceError};
use neotales_keepass::{KdbxCredentials, KdbxKeyFile, KdbxReadLimits, SecretBytes, SecretString};

use crate::{CredentialFactory, KeePassFile, Mapping};

/// The default size cap for key-file reads, in bytes (`64` KiB).
///
/// This matches the `neotales-keepass` [`KdbxKeyFile`] cap, so a key file larger than this is
/// rejected by the codec's own resource limit as well as by the bounded read here (which is
/// what prevents an oversized path from being read unbounded in the first place). Every caller
/// that needs a different budget passes `with_max_key_file_bytes`.
pub const DEFAULT_MAX_KEY_FILE_BYTES: usize = 64 * 1024;

/// Options for [`KeePassBuilderExt::with_keepass_options`].
///
/// All fields are private: configure the options with the `with_*` builders. When no explicit
/// mappings are added with [`Self::with_mapping`], the vault is mapped by group and entry title:
/// each entry's `Password` field maps to `<group>.<title>`. Entry `#<field>` keys are omitted
/// unless [`Self::with_include_fields`] is `true` or [`Self::with_allowed_field`] adds an
/// allowlist entry.
///
/// Entries without a `Password` field are not an error in tree mode: they contribute no password
/// key, and only their `#<field>` keys (when enabled) are emitted. Entries without a `Title`
/// field still reject the source unless they are excluded by an include-path filter.
///
/// The master password, when set, is held in a zeroizing [`SecretString`] for the lifetime of
/// the options value and, once registered, for the lifetime of the built source across every
/// reload; it is wiped when that value or source is dropped. The built source never retains the
/// password beyond that: each load derives fresh [`KdbxCredentials`] from the factory and drops
/// them when the load finishes.
///
/// # Secrets
///
/// [`fmt::Debug`] never prints the password, key-file path, root group, filters, mappings, or
/// credential factory. Only shape and non-secret configuration are reported.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the options value exposes independent boolean configuration flags"
)]
pub struct KeePassOptions {
    /// Registered source name in [`Builder`]. Defaults to `"keepass"`.
    name: String,
    /// Master password for opening the vault, zeroized on drop.
    password: Option<SecretString>,
    /// Key-file path for opening the vault (alone or combined with [`Self::with_password`]).
    key_file: Option<PathBuf>,
    /// Custom credential factory. Takes precedence over the password and [`Self::with_key_file`]
    /// when present.
    credentials: Option<Box<dyn CredentialFactory>>,
    /// KDBX read budgets passed unchanged to [`KeePassFile::new`]. The default rejects legacy
    /// KDBX 3 vaults; opt in with `.with_kdbx3(true)` on the limits.
    limits: KdbxReadLimits,
    /// Explicit entry-field mappings. Leave empty to walk the vault tree by group and entry title.
    mappings: Vec<Mapping>,
    /// Subgroup path to treat as the configuration root in tree mode.
    root_group: Option<String>,
    /// Path delimiter for explicit [`Mapping`] paths, [`Self::with_root_group`], and
    /// [`Self::with_include_path`]. Defaults to `.`.
    delimiter: char,
    /// Whether an absent vault file produces an empty source instead of an error.
    optional: bool,
    /// Whether the polling watcher monitors the vault file. Defaults to `true`.
    reload_on_change: bool,
    /// Whether the vault's recycle bin group is included in tree mode. Defaults to `false`.
    include_recycle_bin: bool,
    /// Whether all entry fields are exposed as `<title>#<field>` keys in tree mode. Defaults to
    /// `false`.
    include_fields: bool,
    /// Allowlist of exact entry field keys to expose as `<title>#<field>` in tree mode.
    allowed_fields: Vec<String>,
    /// Group or entry path prefixes to include in tree mode. Empty includes everything under the
    /// selected root.
    include_paths: Vec<String>,
    /// Maximum key-file bytes read for one load. Larger files are rejected, never truncated.
    max_key_file_bytes: usize,
}

impl Default for KeePassOptions {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "password, key_file, root_group, filters, mappings, and credentials are sensitive \
              and omitted"
)]
impl fmt::Debug for KeePassOptions {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("KeePassOptions")
            .field("name", &self.name)
            .field("has_password", &self.password.is_some())
            .field("has_key_file", &self.key_file.is_some())
            .field("has_credentials", &self.credentials.is_some())
            .field("mappings", &self.mappings.len())
            .field("has_root_group", &self.root_group.is_some())
            .field("delimiter", &self.delimiter)
            .field("limits", &self.limits)
            .field("optional", &self.optional)
            .field("reload_on_change", &self.reload_on_change)
            .field("include_recycle_bin", &self.include_recycle_bin)
            .field("include_fields", &self.include_fields)
            .field("allowed_fields", &self.allowed_fields.len())
            .field("include_paths", &self.include_paths.len())
            .field("max_key_file_bytes", &self.max_key_file_bytes)
            .finish_non_exhaustive()
    }
}

impl KeePassOptions {
    /// Creates default options.
    #[must_use]
    pub fn new() -> Self {
        Self {
            name: String::from("keepass"),
            password: None,
            key_file: None,
            credentials: None,
            limits: KdbxReadLimits::default(),
            mappings: Vec::new(),
            root_group: None,
            delimiter: '.',
            optional: false,
            reload_on_change: true,
            include_recycle_bin: false,
            include_fields: false,
            allowed_fields: Vec::new(),
            include_paths: Vec::new(),
            max_key_file_bytes: DEFAULT_MAX_KEY_FILE_BYTES,
        }
    }

    /// Creates options configured with a master password.
    #[must_use]
    pub fn password(password: impl Into<String>) -> Self {
        Self::default().with_password(password)
    }

    /// Creates options configured with a key-file path.
    #[must_use]
    pub fn key_file(path: impl Into<PathBuf>) -> Self {
        Self::default().with_key_file(path)
    }

    /// Creates options configured with a custom [`CredentialFactory`].
    #[must_use]
    pub fn credentials(factory: impl CredentialFactory + 'static) -> Self {
        Self::default().with_credentials(factory)
    }

    /// Sets the registered source name on the [`Builder`].
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Sets the master password.
    ///
    /// The password is stored in a zeroizing [`SecretString`] and wiped when the options value,
    /// or the source built from it, is dropped. It is read for every load (including reloads)
    /// until then.
    #[must_use]
    pub fn with_password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(SecretString::from_string(password.into()));
        self
    }

    /// Sets the key-file path.
    #[must_use]
    pub fn with_key_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.key_file = Some(path.into());
        self
    }

    /// Sets a custom [`CredentialFactory`].
    #[must_use]
    pub fn with_credentials(mut self, factory: impl CredentialFactory + 'static) -> Self {
        self.credentials = Some(Box::new(factory));
        self
    }

    /// Sets explicit KDBX read limits.
    #[must_use]
    pub const fn with_limits(mut self, limits: KdbxReadLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Appends one explicit entry-field mapping.
    #[must_use]
    pub fn with_mapping(mut self, mapping: Mapping) -> Self {
        self.mappings.push(mapping);
        self
    }

    /// Appends several explicit entry-field mappings.
    #[must_use]
    pub fn with_mappings(mut self, mappings: impl IntoIterator<Item = Mapping>) -> Self {
        self.mappings.extend(mappings);
        self
    }

    /// Scopes tree-mode mapping to a subgroup path.
    #[must_use]
    pub fn with_root_group(mut self, group: impl Into<String>) -> Self {
        self.root_group = Some(group.into());
        self
    }

    /// Sets the path delimiter used for explicit mappings and the root group.
    #[must_use]
    pub const fn with_delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = delimiter;
        self
    }

    /// Treats an absent vault file as an empty source when `true`.
    #[must_use]
    pub const fn with_optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    /// Controls whether the polling watcher monitors the vault file.
    #[must_use]
    pub const fn with_reload_on_change(mut self, reload_on_change: bool) -> Self {
        self.reload_on_change = reload_on_change;
        self
    }

    /// Controls whether the recycle bin group is included in tree mode.
    #[must_use]
    pub const fn with_include_recycle_bin(mut self, include: bool) -> Self {
        self.include_recycle_bin = include;
        self
    }

    /// Controls whether all entry fields are exposed as `<title>#<field>` keys in tree mode.
    #[must_use]
    pub const fn with_include_fields(mut self, include: bool) -> Self {
        self.include_fields = include;
        self
    }

    /// Adds one exact entry field key to expose as `<title>#<field>` in tree mode.
    #[must_use]
    pub fn with_allowed_field(mut self, field: impl Into<String>) -> Self {
        self.allowed_fields.push(field.into());
        self
    }

    /// Adds exact entry field keys to expose as `<title>#<field>` in tree mode.
    #[must_use]
    pub fn with_allowed_fields(
        mut self,
        fields: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.allowed_fields
            .extend(fields.into_iter().map(Into::into));
        self
    }

    /// Adds a group or entry path prefix to include in tree mode.
    #[must_use]
    pub fn with_include_path(mut self, path: impl Into<String>) -> Self {
        self.include_paths.push(path.into());
        self
    }

    /// Adds group or entry path prefixes to include in tree mode.
    #[must_use]
    pub fn with_include_paths(
        mut self,
        paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.include_paths.extend(paths.into_iter().map(Into::into));
        self
    }

    /// Sets the maximum key-file bytes read for one load.
    ///
    /// The default is [`DEFAULT_MAX_KEY_FILE_BYTES`]. Only regular files are opened: the path is
    /// checked before opening and the descriptor is re-checked after opening, the read is
    /// bounded at this limit, and a larger file is [`SourceError::invalid`], never truncated.
    #[must_use]
    pub const fn with_max_key_file_bytes(mut self, max_key_file_bytes: usize) -> Self {
        self.max_key_file_bytes = max_key_file_bytes;
        self
    }
}

/// Extends [`Builder`] with ergonomic KeePass KDBX registration methods.
pub trait KeePassBuilderExt: Sized {
    /// Registers a KeePass vault opened with `password` under source name `"keepass"`.
    ///
    /// The vault is mapped by group and entry title: each entry's `Password` field maps to
    /// `<group>.<title>`. Entry `#<field>` keys are omitted by default.
    #[must_use]
    fn with_keepass(self, path: impl Into<PathBuf>, password: impl Into<String>) -> Self;

    /// Registers a KeePass vault configured by [`KeePassOptions`].
    #[must_use]
    fn with_keepass_options(self, path: impl Into<PathBuf>, options: KeePassOptions) -> Self;
}

impl KeePassBuilderExt for Builder {
    fn with_keepass(self, path: impl Into<PathBuf>, password: impl Into<String>) -> Self {
        self.with_keepass_options(path, KeePassOptions::password(password))
    }

    fn with_keepass_options(self, path: impl Into<PathBuf>, options: KeePassOptions) -> Self {
        let KeePassOptions {
            name,
            password,
            key_file,
            credentials,
            limits,
            mappings,
            root_group,
            delimiter,
            optional,
            reload_on_change,
            include_recycle_bin,
            include_fields,
            allowed_fields,
            include_paths,
            max_key_file_bytes,
        } = options;

        let mut source = if let Some(factory) = credentials {
            KeePassFile::new(path, limits, BoxedFactory(factory))
        } else {
            KeePassFile::new(
                path,
                limits,
                OptionsCredentials {
                    password,
                    key_file,
                    max_key_file_bytes,
                },
            )
        }
        .delimiter(delimiter)
        .optional(optional)
        .reload_on_change(reload_on_change);

        if mappings.is_empty() {
            source = source
                .tree()
                .include_recycle_bin(include_recycle_bin)
                .include_fields(include_fields)
                .allow_fields(allowed_fields)
                .include_paths(include_paths);
            if let Some(group) = root_group {
                source = source.root_group(group);
            }
        } else {
            source = source.mappings(mappings);
        }

        self.source(name, source)
    }
}

struct BoxedFactory(Box<dyn CredentialFactory>);

impl CredentialFactory for BoxedFactory {
    fn credentials(&self) -> Result<KdbxCredentials, SourceError> {
        self.0.credentials()
    }
}

struct OptionsCredentials {
    password: Option<SecretString>,
    key_file: Option<PathBuf>,
    max_key_file_bytes: usize,
}

impl CredentialFactory for OptionsCredentials {
    fn credentials(&self) -> Result<KdbxCredentials, SourceError> {
        match (&self.password, &self.key_file) {
            (password, Some(key_file_path)) => {
                let bytes = read_key_file_bytes(key_file_path, self.max_key_file_bytes)?;
                let parsed =
                    KdbxKeyFile::parse(bytes.as_slice()).map_err(|_| SourceError::invalid())?;
                KdbxCredentials::from_parts(
                    password.as_ref().map(SecretString::as_bytes),
                    vec![Box::new(parsed)],
                )
                .map_err(|_| SourceError::invalid())
            }
            (Some(password), None) => {
                KdbxCredentials::password(password.as_bytes()).map_err(|_| SourceError::invalid())
            }
            (None, None) => Err(SourceError::invalid()),
        }
    }
}

/// Reads a key file as bytes, bounded at `max_key_file_bytes`.
///
/// Only regular files are opened: the path is checked with `metadata` before opening and the
/// opened descriptor is re-checked after opening, so a directory, FIFO, device, or socket fails
/// with [`SourceError::unavailable`] without blocking. The read is bounded at the limit plus
/// one byte; a file larger than the limit is [`SourceError::invalid`], never truncated. The raw
/// key-file bytes are held in a [`SecretBytes`] buffer and wiped when it is dropped.
fn read_key_file_bytes(
    path: &PathBuf,
    max_key_file_bytes: usize,
) -> Result<SecretBytes, SourceError> {
    match fs::metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {}
        _ => return Err(SourceError::unavailable()),
    }
    let file = File::open(path).map_err(|_| SourceError::unavailable())?;
    match file.metadata() {
        Ok(meta) if meta.file_type().is_file() => {}
        _ => return Err(SourceError::unavailable()),
    }
    let mut bytes = Vec::new();
    let limit = max_key_file_bytes.saturating_add(1);
    if file
        .take(limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| SourceError::unavailable())?
        > max_key_file_bytes
    {
        return Err(SourceError::invalid());
    }
    Ok(SecretBytes::from_vec(bytes))
}
