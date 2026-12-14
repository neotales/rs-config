use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry as MapEntry},
    fmt,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use neotales_config::{Source, SourceError, Value};
use neotales_keepass::{
    Entry, Group, KdbxCredentials, KdbxFailureKind, KdbxFile, KdbxReadLimits, KdbxUuid,
    ProtectedValue,
};

use crate::Mapping;

/// The path delimiters the core builder accepts.
///
/// The provider validates against the same fixed set so a mapping cannot be built with a
/// delimiter the builder would reject later. Extending the set is a deliberate change in the core
/// crate, not a per-caller option.
const SUPPORTED_DELIMITERS: [char; 5] = ['.', ':', '/', ',', '|'];

/// Mirrors the core crate's `source/file.rs` not-found test: on Windows a missing
/// ancestor that is not a directory also yields `NotFound`, which is not a true absence.
fn is_true_not_found(path: &Path, error: &io::Error) -> bool {
    if error.kind() != io::ErrorKind::NotFound {
        return false;
    }
    #[cfg(windows)]
    {
        for ancestor in path.ancestors().skip(1) {
            if let Ok(meta) = std::fs::symlink_metadata(ancestor)
                && !meta.is_dir()
            {
                return false;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    true
}

/// A caller-supplied source of KeePass credentials.
///
/// The provider calls [`CredentialFactory::credentials`] at most once for every **load**, after
/// the mappings validate and the file opens successfully. A load is the initial build, every
/// manual `neotales_config::Reload::refresh`, and a polling pass that actually loads because a
/// watched file changed, a watched path could not be read, or an earlier load failed. A polling
/// pass that loads for none of those reasons does not call the factory, and a load that fails
/// validation or cannot open the file calls it zero times. The reload watcher fingerprints only
/// the KDBX path, so a change in the credential source alone triggers no poll of its own; any load
/// reads the credentials again, and a manual `neotales_config::Reload::refresh` is the way to
/// rotate one. The returned credentials are dropped after that one load.
///
/// The factory is the only credential path. The provider never reads a password itself, never
/// opens a key file, never discovers a vault, and never prompts. Implement the factory with a value
/// the process already holds, or with a platform secret store, and do not make it interactive: it
/// runs on whichever thread performs the load, including the watcher thread.
///
/// The error type is [`SourceError`], which carries a kind and no message. That is deliberate: a
/// credential store's own error can hold a path, a user, or a token, and the provider must not be
/// able to forward it. Return [`SourceError::unavailable`] when the credentials could not be
/// obtained.
///
/// A blanket implementation covers a closure of type
/// `Fn() -> Result<KdbxCredentials, SourceError> + Send + Sync`.
///
/// ```
/// use neotales_config::SourceError;
/// use neotales_config_keepass::CredentialFactory;
/// use neotales_keepass::KdbxCredentials;
///
/// struct Fixed(Option<&'static [u8]>);
///
/// impl CredentialFactory for Fixed {
///     fn credentials(&self) -> Result<KdbxCredentials, SourceError> {
///         let password = self.0.ok_or(SourceError::unavailable())?;
///         KdbxCredentials::password(password).map_err(|_| SourceError::unavailable())
///     }
/// }
/// ```
pub trait CredentialFactory: Send + Sync {
    /// Returns fresh credentials for one load.
    ///
    /// # Errors
    ///
    /// Returns [`SourceError::unavailable`] when the credential value cannot be obtained, or
    /// another kind-only error. The text is never forwarded by the provider and must not carry a
    /// value.
    fn credentials(&self) -> Result<KdbxCredentials, SourceError>;
}

impl<F> CredentialFactory for F
where
    F: Fn() -> Result<KdbxCredentials, SourceError> + Send + Sync,
{
    fn credentials(&self) -> Result<KdbxCredentials, SourceError> {
        self()
    }
}

enum MappingMode {
    Explicit,
    Tree {
        root_group: Option<String>,
        include_recycle_bin: bool,
        include_fields: bool,
        allowed_fields: Vec<String>,
        include_paths: Vec<String>,
    },
}

impl MappingMode {
    fn into_tree(self) -> TreeConfig {
        match self {
            Self::Explicit => TreeConfig::default(),
            Self::Tree {
                root_group,
                include_recycle_bin,
                include_fields,
                allowed_fields,
                include_paths,
            } => TreeConfig {
                root_group,
                include_recycle_bin,
                include_fields,
                allowed_fields,
                include_paths,
            },
        }
    }
}

#[derive(Default)]
struct TreeConfig {
    root_group: Option<String>,
    include_recycle_bin: bool,
    include_fields: bool,
    allowed_fields: Vec<String>,
    include_paths: Vec<String>,
}

/// A KeePass KDBX file read as one configuration source.
///
/// Construct one with [`KeePassFile::new`], add explicit [`Mapping`]s or enable tree mapping via
/// [`KeePassFile::tree`], and register it with [`neotales_config::Builder::source`]. The
/// structure is:
///
/// - the KDBX path is read once per [`Source::load`], always read-only. Only regular files are
///   opened: the path is checked with `metadata` before opening and the opened descriptor is
///   re-checked after opening, so a directory, FIFO, device, or socket fails with
///   [`SourceError::unavailable`] without blocking or asking for credentials. The open file is
///   handed to the codec, which reads it within the supplied [`KdbxReadLimits`] budgets (see
///   `max_input_bytes`); the provider itself buffers nothing beyond what the codec holds during
///   one load;
/// - the credential factory is called at most once per load, after validation and a successful
///   file open, and the credentials it returns are dropped when that load finishes. A factory
///   that retains secret material (such as the options factory in `crate::ext`) therefore holds
///   it for the lifetime of the source, across every reload, until the source itself is dropped.
///   The provider never retains credentials between loads;
/// - the read limits are the ones supplied at construction. [`KdbxReadLimits::default`] rejects
///   legacy KDBX 3 vaults (`allow_kdbx3 == false`); opt in with `.with_kdbx3(true)`;
/// - every mapped field becomes a [`Value::String`] at the configured path.
///
/// In tree mode an entry without a `Password` field is not an error: it contributes no password
/// key, and only its `#<field>` keys (when enabled) are emitted. An entry without a `Title` field
/// still rejects the source (unless it is excluded by [`Self::include_path`]), because the title
/// is the map key. Entries and fields are included only after the tree-mode hardening rejects
/// any included group name, entry title, or emitted field key that contains the configured
/// delimiter, and any included entry title or emitted field key that contains `#` when `#<field>`
/// emission is enabled. Excluded branches are never hardened, so a filtered load does not reject
/// names it never emits.
///
/// By default the vault is required and its path is watched. [`Self::optional`] and
/// [`Self::reload_on_change`] change those two defaults independently. An optional vault that is
/// absent is an empty map, and the credential factory is not called because no file was opened. A
/// source with change watching off removes only its own contribution to the watched path list; a
/// poll loads every source when any watched path changes, and the path stays watched if another
/// source reports it. A path that is a directory, FIFO, device, or socket, a permission failure, a
/// corrupt or truncated document, wrong credentials, an exceeded limit, and a mapping that does
/// not resolve all still reject the source. An absent optional vault is not the same observation
/// as an unreadable one, so a poll
/// attempts a load when the path exists but cannot be read and reports the failure rather than
/// assuming the vault is unchanged.
///
/// # Configuration validation
///
/// Validation runs before the vault is opened and before the credential factory is called. The
/// source rejects, with [`SourceError::invalid`], an unsupported delimiter, a delimiter outside the
/// core set, no mappings at all (in explicit mode), an empty field key, an empty path or empty
/// path component, the same entry and field mapped twice, the same configuration path mapped twice,
/// and a path that is a prefix of another path (which would need one node to be both a scalar and
/// a map).
///
/// A mapping that names an absent entry, an absent field, or a field whose bytes are not UTF-8 also
/// rejects the source. A missing mapping is never skipped, so a partial tree is never published.
/// Presence is taken from the entry's ordered field list only: the provider does not populate a
/// missing field from a codec property. See the crate documentation for the `Title` limitation.
///
/// # Errors
///
/// A file that cannot be opened is [`SourceError::unavailable`], including an absent required
/// vault. With [`Self::optional`], only an actual [`std::io::ErrorKind::NotFound`] from opening
/// the path is an empty map instead. Wrong credentials, a malformed or truncated KDBX document,
/// exceeded read limits, and a mapping that does not resolve are [`SourceError::invalid`]. A
/// credential-factory error keeps the kind the factory chose. The provider never forwards the
/// `neotales-keepass` error text, which is why the error cannot name a path, an entry, a field, or
/// a value.
///
/// # Secrets
///
/// Every mapped value is stored in the published snapshot as plaintext. See the crate
/// documentation for the lifetime and the limits of that statement.
///
/// # Example
///
/// ```no_run
/// use neotales_config::{Builder, SourceError};
/// use neotales_config_keepass::{KeePassFile, Mapping};
/// use neotales_keepass::{KdbxCredentials, KdbxReadLimits, KdbxUuid};
///
/// # fn main() -> Result<(), neotales_config::Error> {
/// let entry = KdbxUuid::from_base64("EREREREREREREREREREREQ==").expect("fixed UUID");
/// let vault = KeePassFile::new(
///     "secrets/application.kdbx",
///     KdbxReadLimits::default(),
///     || {
///         KdbxCredentials::password(b"from-the-caller")
///             .map_err(|_| SourceError::unavailable())
///     },
/// )
/// .mapping(Mapping::new(entry, "UserName", "database.user"))
/// .mapping(Mapping::new(entry, "Password", "database.password"));
///
/// let config = Builder::new().source("vault", vault).build()?;
/// assert!(config.has("database.password")?);
/// # Ok(())
/// # }
/// ```
pub struct KeePassFile {
    path: PathBuf,
    limits: KdbxReadLimits,
    credentials: Box<dyn CredentialFactory>,
    mappings: Vec<Mapping>,
    mode: MappingMode,
    delimiter: char,
    optional: bool,
    reload_on_change: bool,
    /// Validated, split explicit mapping paths, computed once and reused across reloads.
    /// Invalidated whenever `delimiter`, `mapping`, or `mappings` changes the inputs.
    validated_paths: OnceLock<Result<Vec<Vec<String>>, ()>>,
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "the path, the credential factory, the root group, filters, and the mappings are \
              deliberately unreportable; only counts, mode, the delimiter, the flags, and the \
              non-secret limits are printed"
)]
impl fmt::Debug for KeePassFile {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (allowed_fields, include_paths) = match &self.mode {
            MappingMode::Explicit => (0, 0),
            MappingMode::Tree {
                allowed_fields,
                include_paths,
                ..
            } => (allowed_fields.len(), include_paths.len()),
        };
        output
            .debug_struct("KeePassFile")
            .field("mappings", &self.mappings.len())
            .field("tree_mode", &matches!(self.mode, MappingMode::Tree { .. }))
            .field("allowed_fields", &allowed_fields)
            .field("include_paths", &include_paths)
            .field("delimiter", &self.delimiter)
            .field("limits", &self.limits)
            .field("optional", &self.optional)
            .field("reload_on_change", &self.reload_on_change)
            .finish_non_exhaustive()
    }
}

impl KeePassFile {
    /// Registers one KDBX file with explicit read limits and a credential factory.
    ///
    /// The file is not opened here. The path is used by [`Source::load`] and, by default, reported
    /// by [`Source::watch_paths`]; it may be relative to the process's working directory. The
    /// vault is required and watched by default; see [`Self::optional`] and
    /// [`Self::reload_on_change`]. The provider never creates, replaces, or writes the file.
    ///
    /// Use [`KdbxReadLimits`] to set the input, header, KDF, block, decompression, XML, and binary
    /// budgets. The value is used unchanged for every load; the provider adds no bound of its own.
    /// [`KdbxReadLimits::default`] sets `allow_kdbx3` to `false`, so legacy KDBX 3 vaults are
    /// rejected unless the caller passes `.with_kdbx3(true)`. At load the file is opened
    /// read-only, after regular-file checks, and handed to the codec, which reads it within
    /// those budgets.
    #[must_use]
    pub fn new(
        path: impl Into<PathBuf>,
        limits: KdbxReadLimits,
        credentials: impl CredentialFactory + 'static,
    ) -> Self {
        Self {
            path: path.into(),
            limits,
            credentials: Box::new(credentials),
            mappings: Vec::new(),
            mode: MappingMode::Explicit,
            delimiter: '.',
            optional: false,
            reload_on_change: true,
            validated_paths: OnceLock::new(),
        }
    }

    /// Maps the entire vault tree into nested configuration maps using group names and entry
    /// titles instead of explicit UUID mappings.
    ///
    /// By default each entry's `Password` field maps to `<group>.<title>` (or `<title>` under the
    /// selected root) and extra `#<field>` keys are omitted unless enabled via
    /// [`Self::include_fields`] or [`Self::allow_field`].
    #[must_use]
    pub fn tree(mut self) -> Self {
        let config = self.mode.into_tree();
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Scopes tree-mode mapping to a subgroup path split by [`Self::delimiter`].
    ///
    /// Enables tree mode if explicit mappings were not configured.
    #[must_use]
    pub fn root_group(mut self, group: impl Into<String>) -> Self {
        let mut config = self.mode.into_tree();
        config.root_group = Some(group.into());
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Controls whether the vault's recycle bin group is included in tree mode.
    ///
    /// By default the recycle bin is skipped. Enables tree mode if explicit mappings were not
    /// configured.
    #[must_use]
    pub fn include_recycle_bin(mut self, include: bool) -> Self {
        let mut config = self.mode.into_tree();
        config.include_recycle_bin = include;
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Controls whether all entry fields are exposed as `<title>#<field>` keys in tree mode.
    ///
    /// Defaults to `false`, exposing only each entry's `Password` field at `<title>`. Enables tree
    /// mode if explicit mappings were not configured.
    #[must_use]
    pub fn include_fields(mut self, include: bool) -> Self {
        let mut config = self.mode.into_tree();
        config.include_fields = include;
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Adds one exact entry field key to expose as `<title>#<field>` in tree mode.
    ///
    /// When at least one field is allowlisted, only listed fields are exposed as `#<field>` keys.
    /// Enables tree mode if explicit mappings were not configured.
    #[must_use]
    pub fn allow_field(mut self, field: impl Into<String>) -> Self {
        let mut config = self.mode.into_tree();
        config.allowed_fields.push(field.into());
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Adds exact entry field keys to expose as `<title>#<field>` in tree mode.
    ///
    /// Enables tree mode if explicit mappings were not configured.
    #[must_use]
    pub fn allow_fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut config = self.mode.into_tree();
        config
            .allowed_fields
            .extend(fields.into_iter().map(Into::into));
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Adds a group or entry path prefix to include in tree mode.
    ///
    /// Paths are split on [`Self::delimiter`]. When at least one prefix is configured, only
    /// entries whose path starts with one of the prefixes are included. Enables tree mode if
    /// explicit mappings were not configured.
    #[must_use]
    pub fn include_path(mut self, path: impl Into<String>) -> Self {
        let mut config = self.mode.into_tree();
        config.include_paths.push(path.into());
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Adds group or entry path prefixes to include in tree mode.
    ///
    /// Enables tree mode if explicit mappings were not configured.
    #[must_use]
    pub fn include_paths(mut self, paths: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut config = self.mode.into_tree();
        config
            .include_paths
            .extend(paths.into_iter().map(Into::into));
        self.mode = MappingMode::Tree {
            root_group: config.root_group,
            include_recycle_bin: config.include_recycle_bin,
            include_fields: config.include_fields,
            allowed_fields: config.allowed_fields,
            include_paths: config.include_paths,
        };
        self
    }

    /// Treats an absent vault as an empty source instead of an error.
    ///
    /// The default is `false`, so an absent vault fails the load with
    /// [`SourceError::unavailable`] exactly as before. With `true`, only an actual
    /// [`std::io::ErrorKind::NotFound`] from the path becomes an empty map. The credential
    /// factory is not called for an absent optional vault, because no file was opened: the
    /// documented order is validation, regular-file checks plus a successful open, then one
    /// credential call. A path that is a directory, FIFO, device, or socket, a permission failure,
    /// a corrupt or truncated document, wrong credentials, an exceeded limit, and a mapping that
    /// does not resolve all still reject the source.
    ///
    /// An optional vault that is absent may appear later, and a watched optional vault that
    /// disappears is a change the next refresh observes: the values it contributed are dropped and
    /// any value from an earlier source shows through again. A corrupt replacement, wrong
    /// credentials, and an exceeded limit are not an absence; each fails the refresh and keeps the
    /// previous snapshot published.
    #[must_use]
    pub const fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    /// Reports the KDBX path to the polling watcher.
    ///
    /// The default is `true`. With `false`, [`Source::watch_paths`] returns an empty list for this
    /// source, so a poll does not watch the vault on this source's account. That removes **only
    /// this source's contribution** to the watched path list: any poll that performs a load for
    /// another reason — a change in another watched path, a watched path that cannot be
    /// fingerprinted, or a pending failure being retried — still loads every source, including
    /// this one, and a manual `Reload::refresh` always loads every source. If another source
    /// reports the same path, the path stays watched and a change to it is observed. If no source
    /// reports a path at all, `Reload::start_watching` returns `WatchError::NoWatchableSources`.
    ///
    /// This setting is independent of [`Self::optional`]: it changes what is observed, not whether
    /// an absent vault is accepted. A change in the credential source triggers no poll of its own,
    /// but any load reads it again; call `Reload::refresh` after rotating a credential.
    #[must_use]
    pub const fn reload_on_change(mut self, reload_on_change: bool) -> Self {
        self.reload_on_change = reload_on_change;
        self
    }

    /// Selects the delimiter used to split [`Mapping::path`] values.
    ///
    /// The default is `.`. The supported set is the core builder's: `.`, `:`, `/`, `,`, and `|`.
    /// Any other character makes [`Source::load`] fail with [`SourceError::invalid`] before the
    /// vault is opened. To read a mapped path back with a string path, configure the core builder
    /// with the same delimiter.
    ///
    /// The delimiter never changes a field key: keys are matched literally and are never split.
    #[must_use]
    pub fn delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = delimiter;
        self.validated_paths = OnceLock::new();
        self
    }

    /// Adds one explicit entry-field-to-path mapping.
    ///
    /// Mappings are validated together at load, because duplicate and prefix collisions depend on
    /// the whole set. Adding two mappings for the same entry and field, adding the same path twice,
    /// and mapping both a parent and a child path all reject the source rather than resolving by
    /// order.
    #[must_use]
    pub fn mapping(mut self, mapping: Mapping) -> Self {
        self.mappings.push(mapping);
        self.validated_paths = OnceLock::new();
        self
    }

    /// Adds several explicit mappings in iterator order.
    ///
    /// Order does not affect precedence: every mapping is placed in its own path, and collisions
    /// reject the source. It matters only for the order the tree is assembled.
    #[must_use]
    pub fn mappings(mut self, mappings: impl IntoIterator<Item = Mapping>) -> Self {
        self.mappings.extend(mappings);
        self.validated_paths = OnceLock::new();
        self
    }

    /// Returns the configured KDBX path.
    ///
    /// The path is not part of an error or of this type's [`fmt::Debug`].
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the configured read limits.
    ///
    /// The limits are not secret and are reported by [`fmt::Debug`].
    #[must_use]
    pub fn limits(&self) -> KdbxReadLimits {
        self.limits
    }

    /// Returns the validated, split explicit mapping paths, computing them once per configuration
    /// and reusing them across reloads.
    ///
    /// Nothing here reads the vault or the credentials.
    fn validated_paths(&self) -> Result<&[Vec<String>], SourceError> {
        self.validated_paths
            .get_or_init(|| self.compute_validated_paths().map_err(|_| ()))
            .as_ref()
            .map(Vec::as_slice)
            .map_err(|()| SourceError::invalid())
    }

    /// Validates the delimiter and the mappings, and returns one component list per mapping.
    ///
    /// Nothing here reads the vault or the credentials.
    fn compute_validated_paths(&self) -> Result<Vec<Vec<String>>, SourceError> {
        if !SUPPORTED_DELIMITERS.contains(&self.delimiter) {
            return Err(SourceError::invalid());
        }
        if self.mappings.is_empty() {
            return Err(SourceError::invalid());
        }

        let mut paths = Vec::with_capacity(self.mappings.len());
        let mut seen = BTreeSet::new();
        for mapping in &self.mappings {
            if mapping.field().is_empty() {
                return Err(SourceError::invalid());
            }
            if !seen.insert((mapping.entry(), mapping.field().to_owned())) {
                return Err(SourceError::invalid());
            }
            let components: Vec<String> = mapping
                .path()
                .split(self.delimiter)
                .map(str::to_owned)
                .collect();
            if components.iter().any(String::is_empty) {
                return Err(SourceError::invalid());
            }
            paths.push(components);
        }

        // Sorting puts a duplicate or a prefix immediately before the longer path it collides
        // with, so one adjacent comparison covers both cases.
        let mut sorted = paths.clone();
        sorted.sort();
        if sorted.windows(2).any(|pair| pair[1].starts_with(&pair[0])) {
            return Err(SourceError::invalid());
        }
        Ok(paths)
    }

    /// Validates configuration and reads the vault once to build the mapped tree.
    fn load_tree(&self) -> Result<BTreeMap<String, Value>, SourceError> {
        match &self.mode {
            MappingMode::Explicit => self.load_explicit_tree(),
            MappingMode::Tree {
                root_group,
                include_recycle_bin,
                include_fields,
                allowed_fields,
                include_paths,
            } => self.load_walked_tree(&TreePolicy {
                root_group: root_group.as_deref(),
                include_recycle_bin: *include_recycle_bin,
                include_fields: *include_fields,
                allowed_fields,
                include_paths,
            }),
        }
    }

    fn load_explicit_tree(&self) -> Result<BTreeMap<String, Value>, SourceError> {
        let paths = self.validated_paths()?;
        let Some(database) = self.open_and_load()? else {
            return Ok(BTreeMap::new());
        };

        let index = database.uuid_index();
        let mut root = BTreeMap::new();
        for (mapping, components) in self.mappings.iter().zip(paths) {
            let entry = index
                .find_entry(mapping.entry())
                .ok_or_else(SourceError::invalid)?;
            let text = field_text(entry, mapping.field())?;
            insert(&mut root, components, Value::String(text))?;
        }
        Ok(root)
    }

    fn load_walked_tree(
        &self,
        policy: &TreePolicy<'_>,
    ) -> Result<BTreeMap<String, Value>, SourceError> {
        if !SUPPORTED_DELIMITERS.contains(&self.delimiter) {
            return Err(SourceError::invalid());
        }
        if !self.mappings.is_empty() {
            return Err(SourceError::invalid());
        }
        if policy.allowed_fields.iter().any(String::is_empty) {
            return Err(SourceError::invalid());
        }
        let segments = match policy.root_group {
            Some(path) => Some(split_non_empty(path, self.delimiter)?),
            None => None,
        };
        let filters: Vec<Vec<&str>> = policy
            .include_paths
            .iter()
            .map(|path| split_non_empty(path, self.delimiter))
            .collect::<Result<Vec<_>, _>>()?;

        let Some(database) = self.open_and_load()? else {
            return Ok(BTreeMap::new());
        };

        let recycle_bin_id = (!policy.include_recycle_bin
            && database.meta.recycle_bin_enabled
            && database.meta.recycle_bin_uuid != KdbxUuid::ZERO)
            .then_some(database.meta.recycle_bin_uuid);

        let start = match segments {
            Some(parts) => resolve_group(&database.root, &parts, recycle_bin_id)?,
            None => &database.root,
        };

        let field_policy = FieldPolicy {
            include_all: policy.include_fields,
            allowed: policy.allowed_fields,
        };
        let mut root = BTreeMap::new();
        let mut current_path = Vec::new();
        walk_group(
            start,
            recycle_bin_id,
            &field_policy,
            &filters,
            self.delimiter,
            &mut current_path,
            &mut root,
        )?;
        Ok(root)
    }

    fn open_and_load(&self) -> Result<Option<neotales_keepass::KeePassDatabase>, SourceError> {
        // Regular-file checks mirror `config/src/source/file.rs`: a pre-open `metadata` check so a
        // directory, FIFO, device, or socket never reaches `File::open` (and never blocks it), an
        // open that preserves the `optional` not-found rule, and a post-open descriptor check
        // that defeats a swap between the pre-open check and the open. The credential factory is
        // not called until the descriptor is proven to be a regular file.
        match std::fs::metadata(&self.path) {
            Ok(meta) if meta.file_type().is_file() => {}
            Err(error) if self.optional && is_true_not_found(&self.path, &error) => {
                return Ok(None);
            }
            _ => return Err(SourceError::unavailable()),
        }
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if self.optional && is_true_not_found(&self.path, &error) => {
                return Ok(None);
            }
            Err(_) => return Err(SourceError::unavailable()),
        };
        match file.metadata() {
            Ok(meta) if meta.file_type().is_file() => {}
            _ => return Err(SourceError::unavailable()),
        }
        let mut credentials = self.credentials.credentials()?;
        let database = KdbxFile::load(file, &mut credentials, &self.limits)
            .map_err(|error| map_failure(error.kind))?;
        Ok(Some(database))
    }
}

struct TreePolicy<'a> {
    root_group: Option<&'a str>,
    include_recycle_bin: bool,
    include_fields: bool,
    allowed_fields: &'a [String],
    include_paths: &'a [String],
}

struct FieldPolicy<'a> {
    include_all: bool,
    allowed: &'a [String],
}

impl FieldPolicy<'_> {
    fn allows(&self, key: &str) -> bool {
        if self.allowed.is_empty() {
            self.include_all
        } else {
            self.allowed.iter().any(|allowed| allowed == key)
        }
    }
}

fn split_non_empty(path: &str, delimiter: char) -> Result<Vec<&str>, SourceError> {
    if path.is_empty() {
        return Err(SourceError::invalid());
    }
    let parts: Vec<&str> = path.split(delimiter).collect();
    if parts.iter().any(|segment| segment.is_empty()) {
        return Err(SourceError::invalid());
    }
    Ok(parts)
}

fn entry_included(path: &[String], filters: &[Vec<&str>]) -> bool {
    filters.is_empty()
        || filters.iter().any(|prefix| {
            path.len() >= prefix.len() && path.iter().zip(prefix).all(|(a, b)| a == b)
        })
}

fn group_may_match(path: &[String], filters: &[Vec<&str>]) -> bool {
    filters.is_empty()
        || filters
            .iter()
            .any(|prefix| path.iter().zip(prefix).all(|(a, b)| a == b))
}

fn resolve_group<'a>(
    mut current: &'a Group,
    segments: &[&str],
    recycle_bin_id: Option<KdbxUuid>,
) -> Result<&'a Group, SourceError> {
    for &segment in segments {
        let mut matches = current
            .groups
            .iter()
            .filter(|child| recycle_bin_id != Some(child.id) && child.name == segment);
        let found = matches.next().ok_or_else(SourceError::invalid)?;
        if matches.next().is_some() {
            return Err(SourceError::invalid());
        }
        current = found;
    }
    Ok(current)
}

fn walk_group(
    group: &Group,
    recycle_bin_id: Option<KdbxUuid>,
    field_policy: &FieldPolicy<'_>,
    filters: &[Vec<&str>],
    delimiter: char,
    current_path: &mut Vec<String>,
    target: &mut BTreeMap<String, Value>,
) -> Result<(), SourceError> {
    let hash_emission = field_policy.include_all || !field_policy.allowed.is_empty();
    let mut seen_titles = BTreeSet::new();

    for entry in &group.entries {
        let title = match field_text(entry, "Title") {
            Ok(title) if !title.is_empty() => title,
            Ok(_) | Err(_) if !filters.is_empty() => continue,
            Err(error) => return Err(error),
            Ok(_) => return Err(SourceError::invalid()),
        };

        current_path.push(title.clone());
        let included = entry_included(current_path, filters);
        current_path.pop();
        if !included {
            continue;
        }

        if title.contains(delimiter) {
            return Err(SourceError::invalid());
        }
        if hash_emission && title.contains('#') {
            return Err(SourceError::invalid());
        }

        if !seen_titles.insert(title.clone()) {
            return Err(SourceError::invalid());
        }

        if let Some(password) = entry.field("Password") {
            let text = reveal(&password.value)?;
            if target.contains_key(&title) {
                return Err(SourceError::invalid());
            }
            target.insert(title.clone(), Value::String(text));
        }

        for field in entry.fields() {
            if field.key().is_empty() {
                return Err(SourceError::invalid());
            }
            if !field_policy.allows(field.key()) {
                continue;
            }
            if field.key().contains(delimiter) {
                return Err(SourceError::invalid());
            }
            if hash_emission && field.key().contains('#') {
                return Err(SourceError::invalid());
            }
            let text = reveal(&field.value)?;
            let key = format!("{title}#{}", field.key());
            if target.contains_key(&key) {
                return Err(SourceError::invalid());
            }
            target.insert(key, Value::String(text));
        }
    }

    for child in &group.groups {
        if recycle_bin_id == Some(child.id) {
            continue;
        }
        if child.name.is_empty() {
            if filters.is_empty() {
                return Err(SourceError::invalid());
            }
            continue;
        }

        current_path.push(child.name.clone());
        if !group_may_match(current_path, filters) {
            current_path.pop();
            continue;
        }
        if child.name.contains(delimiter) {
            return Err(SourceError::invalid());
        }

        if target.contains_key(&child.name) || seen_titles.contains(&child.name) {
            current_path.pop();
            return Err(SourceError::invalid());
        }

        let mut child_map = BTreeMap::new();
        walk_group(
            child,
            recycle_bin_id,
            field_policy,
            filters,
            delimiter,
            current_path,
            &mut child_map,
        )?;
        current_path.pop();

        if filters.is_empty() || !child_map.is_empty() {
            target.insert(child.name.clone(), Value::Map(child_map));
        }
    }

    Ok(())
}

impl Source for KeePassFile {
    fn load(&self) -> Result<Value, SourceError> {
        self.load_tree().map(Value::Map)
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        // The path is reported even when the file is absent: creation, replacement, and deletion
        // are all changes the reload watcher should poll for. The credential source is not a path
        // and is not reported, so a credential-only change triggers no poll of its own; any load,
        // including a manual refresh, reads the credentials again.
        if self.reload_on_change {
            vec![self.path.clone()]
        } else {
            Vec::new()
        }
    }
}

/// Maps a KDBX failure to a kind-only source error without reading its message.
fn map_failure(kind: KdbxFailureKind) -> SourceError {
    if matches!(kind, KdbxFailureKind::Io) {
        SourceError::unavailable()
    } else {
        SourceError::invalid()
    }
}

/// Returns the exact field value as text.
///
/// Presence is exactly [`Entry::field`]: the codec keeps every KDBX `<String>` element in the
/// ordered field list, including the conventional `Title`, `UserName`, `Password`, `URL`, and
/// `Notes` elements.
/// An absent field is rejected rather than read from an [`Entry`] property; in-memory `Entry`
/// properties are never read directly by this provider. An explicitly empty field is present and
/// therefore yields an empty string.
fn field_text(entry: &Entry, name: &str) -> Result<String, SourceError> {
    let field = entry.field(name).ok_or_else(SourceError::invalid)?;
    reveal(&field.value)
}

/// Copies a protected value out as plaintext, rejecting non-UTF-8 bytes.
fn reveal(value: &ProtectedValue) -> Result<String, SourceError> {
    value
        .reveal_text()
        .map(|text| text.as_str().to_owned())
        .map_err(|_| SourceError::invalid())
}

/// Inserts one mapped value into the tree at `components`.
///
/// Validation has already rejected every prefix collision, so the walk never meets a scalar where
/// it needs a map. The check is kept rather than asserted: a provider that panics on a configuration
/// mistake is worse than one that rejects the load.
fn insert(
    root: &mut BTreeMap<String, Value>,
    components: &[String],
    value: Value,
) -> Result<(), SourceError> {
    let Some((leaf, parents)) = components.split_last() else {
        return Err(SourceError::invalid());
    };
    let mut map = root;
    for component in parents {
        if let MapEntry::Vacant(entry) = map.entry(component.clone()) {
            entry.insert(Value::Map(BTreeMap::new()));
        }
        match map.get_mut(component) {
            Some(Value::Map(child)) => map = child,
            _ => return Err(SourceError::invalid()),
        }
    }
    map.insert(leaf.clone(), value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use neotales_keepass::{Entry, Field, ProtectedValue};

    use super::field_text;

    fn field(key: &str, value: &str, protected: bool) -> Field {
        if protected {
            Field::from_protected(key, ProtectedValue::from_text(value))
        } else {
            Field::new(key, value)
        }
    }

    #[test]
    fn a_codec_property_does_not_answer_for_an_absent_field() {
        // `Entry::new` seeds one `Title` field; remove it to model an entry whose
        // ordered field list holds no conventional fields at all. A fallback to a
        // codec property would answer for these names, which is exactly what this
        // provider must not do: presence comes only from the field list.
        let mut entry = Entry::new("fixture title");
        entry.remove_field("Title");
        assert!(entry.fields().is_empty());

        for name in ["Title", "UserName", "Password", "URL", "Notes"] {
            assert!(
                field_text(&entry, name).is_err(),
                "an absent field must not be filled from a property: {name}"
            );
        }
    }

    #[test]
    fn a_memory_protected_title_answers_via_field_text_but_not_via_title() {
        // `Entry::title()` returns `None` for a memory-protected `Title`, which is
        // why the provider reads the ordered field list instead. `field_text`
        // reveals the protected bytes and must still answer.
        let mut entry = Entry::new("placeholder");
        let protected =
            ProtectedValue::from_text_protected("memory-protected-title").expect("encrypt title");
        entry.set_field(Field::from_protected("Title", protected));

        assert_eq!(entry.title(), None);
        assert_eq!(
            field_text(&entry, "Title").expect("the protected title reveals"),
            "memory-protected-title"
        );
    }

    #[test]
    fn an_explicit_field_answers_including_an_empty_value() {
        let mut entry = Entry::new("fixture title");
        for (name, value, protected) in [
            ("Title", "fixture title field", false),
            ("UserName", "fixture user field", false),
            ("Password", "fixture password field", true),
            ("URL", "fixture url field", false),
            ("Notes", "", false),
        ] {
            entry.set_field(field(name, value, protected));
            assert_eq!(
                field_text(&entry, name).expect("the explicit field answers"),
                value
            );
        }
    }

    #[test]
    fn an_unknown_field_is_rejected() {
        let entry = Entry::new("fixture title");
        assert!(field_text(&entry, "missing").is_err());
    }
}
