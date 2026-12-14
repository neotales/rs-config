//! The opt-in dotenv file source.
//!
//! The file is read and parsed by `neotales-dotenv`; this crate maps assignments into a value
//! tree and expands `${NAME}` references with `neotales-env`. Expansion is sequential: an earlier
//! assignment is visible to a later one, and the process environment is the fallback. Nothing is
//! written to the process environment.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

use neotales_dotenv::QuoteStyle;
use neotales_env::ExpandOptions;

use crate::{SourceError, Value};

use super::{
    Source,
    file::read_bytes,
    keys::{Keys, insert},
};

/// A dotenv file read as one configuration source.
///
/// The file is read once per load and parsed as a dotenv document, never as a shell script.
/// `export KEY=value`, unquoted, single-quoted, double-quoted, and backtick values are accepted.
/// A single-quoted value is a literal: its escapes are never processed. A backtick value escapes
/// like a double-quoted value. Every value stays a string after expansion, including a numeric or
/// boolean spelling.
///
/// Assignment order is significant. Each assignment is expanded in source order before the prefix
/// selects it, and its expanded value is kept under its exact key for later assignments. A lookup
/// checks those earlier values first and then the process environment. An unselected assignment
/// therefore still affects a later selected one, a duplicate key sees the earlier value before
/// replacing it, and a forward reference reads the environment because the later assignment has
/// not run yet. [`Self::with_environment`] replaces the process lookup with a fixed set, which is
/// how a test or a captured environment stays out of the process.
///
/// Interpolation is on by default. [`Self::interpolate`] with `false` keeps every value literal,
/// for a document that is not a template. An unquoted or double-quoted value expands; a
/// single-quoted or backtick value stays literal. The accepted forms are `$NAME`, `${NAME}`,
/// `${NAME:-text}`, `${NAME:text}`, `${NAME:=text}`, and `${NAME:?text}`. `$$` and `\$` produce a
/// literal `$`. `${NAME:=text}` expands `text` before storing it in the per-load local scope,
/// so a later assignment can read the expanded value; it never writes the process environment.
/// Command substitution, Windows `%NAME%` references, arithmetic, word splitting, globbing, and
/// the other Bash parameter forms are not evaluated. Variable names are ASCII identifiers of the
/// form `[A-Za-z_][A-Za-z0-9_]*`; a non-ASCII name rejects the source. See
/// [Interpolation](#interpolation) for the exact subset and its escape limitations.
///
/// A selected key is split into path components. With [`Self::prefix`] `APP_`, the builder's
/// delimiter `.`, and a file containing `APP_http.port=8080`, the result is the nested map
/// `{"http": {"port": "8080"}}`. A later assignment to the same path wins; a line that is not an
/// assignment, an empty key, an empty path component, an empty separator, a non-UTF-8 file, and a
/// scalar/map conflict each reject the source.
///
/// By default the file is required and its path is watched. [`Self::optional`] and
/// [`Self::reload_on_change`] change those two defaults independently: an optional source treats
/// only a genuine not-found as an empty document, and a source with change watching off removes
/// only its own contribution to the watched path list. A poll loads every source when any watched
/// path changes, and the path stays watched if another source reports it. The key policy is still
/// validated before the file is opened, so an invalid separator fails even when an optional file
/// is absent.
///
/// # Interpolation
///
/// The parser runs before expansion: it removes the outer quotes and decodes the escapes it
/// defines, so expansion sees the decoded text. An unquoted or double-quoted `\$NAME` reaches the
/// expander as `\$NAME` and becomes the literal `$NAME`. A single-quoted value is a literal:
/// escapes are never processed inside it, and it is not expanded. A backtick value is not expanded
/// either; its escapes decode like a double-quoted value's.
///
/// A malformed reference, an unterminated reference, and a `${NAME:?text}` whose value is missing
/// or empty reject the whole source, even when the prefix selects no assignment. No expansion
/// error text, including the `text` after `:?`, is stored on the error or printed.
///
/// `${NAME:=text}` expands `text` and stores the expanded result. `neotales-env 0.1` expands the
/// operand once before storing it, so a later assignment reads the expanded value. Use a literal
/// default when a later assignment should read something unexpanded.
///
/// A reference may be nested inside the `text` of a default, assign, or required operand:
/// `${A:-${B:-fallback}}`, `${A:${B:-fallback}}`, `${A:=${B:-fallback}}`, and
/// `${A:${B:${C:-fallback}}}` all resolve. The outer operator is the first `:` outside a nested
/// `${…}`, so an operator inside the operand never becomes the outer one, and the operand is
/// expanded after the outer value is found missing. When the outer value is present, the operand
/// is not expanded at all, so a `${…:?…}` or `${…:=…}` inside it has no effect.
///
/// Nesting is bounded, not unlimited: nesting deeper than [`Self::MAX_NESTING_DEPTH`] is rejected
/// as [`SourceError::invalid`] by the expander's depth limit. Each expanded value is bounded by
/// the file cap, and the expanded bytes of a whole load are bounded in aggregate by the same cap,
/// so a value that references earlier values repeatedly cannot grow without bound.
///
/// This is not a shell. The parser and expander never execute a command, never perform word
/// splitting or globbing, and never read a positional parameter or an array. `${NAME-default}`
/// without the colon is a malformed name. A colon always introduces the default, assign, or
/// required form above: `${NAME:+text}` is not an alternate-value operator and
/// `${NAME:offset:length}` is not a substring operator.
///
/// # Errors
///
/// Returns [`SourceError::unavailable`] when the file cannot be read (including when it is absent,
/// unless [`Self::optional`] is enabled), and [`SourceError::invalid`] when it is not UTF-8, does
/// not parse, or holds a reference the expander rejects. The key policy is checked before the file is opened, so an empty separator is
/// invalid even when the file is missing or holds no assignment. The error carries the kind only;
/// it never carries a path, a line, a variable name, or a value.
///
/// # Examples
///
/// ```no_run
/// use neotales_config::{Builder, DotenvFile};
///
/// let config = Builder::new()
///     .dotenv_file("dotenv", DotenvFile::new("config/.env").prefix("APP_"))
///     .build()?;
/// assert_eq!(config.get::<String>("http.port")?, "8080");
/// # Ok::<(), neotales_config::Error>(())
/// ```
///
/// # Secrets
///
/// Do not log a [`Value`] built from this source; a dotenv file usually holds secrets. Its error
/// and its [`fmt::Debug`] omit the path, the environment values, and any value from the document.
#[derive(Clone)]
pub struct DotenvFile {
    path: PathBuf,
    keys: Keys,
    interpolate: bool,
    environment: Option<BTreeMap<String, String>>,
    optional: bool,
    reload_on_change: bool,
    max_bytes: usize,
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "the path may identify a host and the fixed environment may hold secrets; only counts \
              and flags are reportable"
)]
impl fmt::Debug for DotenvFile {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("DotenvFile")
            .field("keys", &self.keys)
            .field("interpolate", &self.interpolate)
            .field("environment", &self.environment.as_ref().map(BTreeMap::len))
            .field("optional", &self.optional)
            .field("reload_on_change", &self.reload_on_change)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl DotenvFile {
    /// The greatest number of `${…}` references a value may have open at once.
    ///
    /// A reference can sit inside another reference's operand, so a value can nest. Expansion is
    /// recursive, so this source bounds the depth: a value that nests deeper is rejected with an
    /// invalid source before any expansion begins. The bound applies to the whole value, so both
    /// this source's brace-aware split and the recursive operand expansion of `neotales-env` stay
    /// inside it.
    pub const MAX_NESTING_DEPTH: usize = 16;

    /// Registers `path` to be read when the source loads.
    ///
    /// The path is opened once per load. It is never followed into another file and never
    /// written. Only regular files of at most [`crate::DEFAULT_MAX_FILE_BYTES`] (`16` MiB) are
    /// read; see [`Self::max_bytes`].
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            keys: Keys::default(),
            interpolate: true,
            environment: None,
            optional: false,
            reload_on_change: true,
            max_bytes: crate::DEFAULT_MAX_FILE_BYTES,
        }
    }

    /// Treats an absent file as an empty document instead of an error.
    ///
    /// The default is `false`, so an absent file fails the load with
    /// [`SourceError::unavailable`] exactly as before. With `true`, only an actual
    /// [`std::io::ErrorKind::NotFound`] from opening the path becomes an empty map. A path that is
    /// a directory, a permission failure, a non-UTF-8 file, a parse failure, and a reference the
    /// expander rejects all still reject the source. The open result itself decides: there is no
    /// separate existence check for a file to appear or vanish between.
    ///
    /// The key policy is validated before the file is opened, so an empty separator still fails
    /// when the file is absent. An optional file that is absent may appear later, and a watched
    /// optional file that disappears is a change the next refresh observes: the values it
    /// contributed are dropped and any value from an earlier source shows through again. A parse
    /// failure is not an absence; it fails the refresh and keeps the previous snapshot published.
    #[must_use]
    pub const fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    /// Reports the configured path to the polling watcher.
    ///
    /// The default is `true`. With `false`, [`Source::watch_paths`] returns an empty list for this
    /// source, so a poll does not watch the file on this source's account. That removes **only this
    /// source's contribution** to the watched path list: a poll that loads for any other reason
    /// still loads every source, including this one, and a manual `Reload::refresh` always loads
    /// every source. If another source reports the same path, the path stays watched and a change
    /// to it is observed. If no source reports a path at all, `Reload::start_watching` returns
    /// `WatchError::NoWatchableSources`.
    ///
    /// This setting is independent of [`Self::optional`]: it changes what is observed, not whether
    /// an absent file is accepted.
    #[must_use]
    pub const fn reload_on_change(mut self, reload_on_change: bool) -> Self {
        self.reload_on_change = reload_on_change;
        self
    }

    /// Keeps only assignments whose key starts with `prefix`, and removes it from every selected
    /// key.
    ///
    /// An empty prefix selects every assignment. A key that equals the prefix has an empty key
    /// and is rejected. The prefix does not affect expansion: every assignment is expanded and
    /// kept for later lookups before selection.
    #[must_use]
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.keys = self.keys.prefix(prefix);
        self
    }

    /// Splits a selected key on `separator` into nested maps.
    ///
    /// An explicit separator overrides the builder's delimiter. An empty separator rejects the
    /// source when it loads, even when the file holds no selected assignment.
    #[must_use]
    pub fn separator(mut self, separator: impl Into<String>) -> Self {
        self.keys = self.keys.separator(separator);
        self
    }

    /// Keeps a selected key as one component instead of splitting it.
    #[must_use]
    pub fn flat(mut self) -> Self {
        self.keys = self.keys.flat();
        self
    }

    /// Uses `delimiter` as the default key separator.
    ///
    /// [`crate::Builder::dotenv_file`] replaces it with the builder's final delimiter when the
    /// snapshot is built, whatever order the two calls were made in. Registering the source
    /// through [`crate::Builder::source`] keeps this value; that path keeps `.` unless this
    /// method, an explicit separator, or [`Self::flat`] is used.
    #[must_use]
    pub fn delimiter(mut self, delimiter: char) -> Self {
        self.keys = self.keys.delimiter(delimiter);
        self
    }

    /// Enables or disables `${NAME}` expansion.
    ///
    /// The default is `true`. With `false`, every value is used exactly as the parser decoded it,
    /// including a `$`, and the process environment is not read. This is the explicit opt-out for
    /// a document that is not a template.
    #[must_use]
    pub fn interpolate(mut self, enabled: bool) -> Self {
        self.interpolate = enabled;
        self
    }

    /// Replaces the process-environment lookup used by interpolation with a fixed set of pairs.
    ///
    /// It is for a test or a captured environment: when it is set, the source never reads the
    /// process environment. It affects interpolation only; it never selects an assignment and
    /// never changes an output path. A repeated name keeps its last value. Names are matched
    /// exactly, including on Windows, where a process lookup is case-insensitive.
    /// `${NAME:=text}` writes only the local expansion scope, not this set. It is ignored when
    /// [`Self::interpolate`] is disabled.
    #[must_use]
    pub fn with_environment<K, V>(mut self, pairs: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        self.environment = Some(
            pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        );
        self
    }

    /// Sets the size cap for the file read, in bytes.
    ///
    /// The default is [`crate::DEFAULT_MAX_FILE_BYTES`] (`16` MiB). A file larger than the cap
    /// rejects the source instead of being read unbounded. The same cap also bounds each expanded
    /// value and, in aggregate, every expanded value in one load.
    #[must_use]
    pub const fn max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Returns the configured path.
    ///
    /// The path is not part of any error or of this type's [`fmt::Debug`].
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Expands one value against the current local scope and the configured environment.
    ///
    /// Every lookup goes through this method's callbacks. The default lookup is the process
    /// environment, read with [`neotales_env::process::get_var`]; [`Self::with_environment`]
    /// substitutes a fixed map. The setter writes only `scope`, so a `${NAME:=text}` assignment
    /// is visible to a later value in the same load and never reaches the process.
    ///
    /// `neotales-env 0.1` enforces per-expansion input and output byte caps; this source passes
    /// its own cap as both, so one value cannot expand without bound. Nesting is bounded by
    /// [`Self::MAX_NESTING_DEPTH`] through the expander's depth limit.
    fn expand_value(
        &self,
        value: &str,
        scope: &RefCell<BTreeMap<String, String>>,
    ) -> Result<String, SourceError> {
        let environment = self.environment.as_ref();
        let cap = self.max_bytes;
        let mut options = ExpandOptions::new()
            .with_max_input_bytes(cap)
            .with_max_output_bytes(cap)
            .with_max_depth(Self::MAX_NESTING_DEPTH)
            .with_get(|name| lookup_local(scope, environment, name))
            .with_set(|name, value| {
                store_local(scope, name, value);
                Ok(())
            });
        options.expand(value).map_err(|_| SourceError::invalid())
    }

    fn build(&self) -> Result<Value, SourceError> {
        // Check the policy before the file is read: an empty separator is a caller error even when
        // the file is empty, absent and optional, or the prefix selects none of its assignments.
        self.keys.validate().map_err(|_| SourceError::invalid())?;

        let Some(bytes) = read_bytes(&self.path, self.optional, self.max_bytes)? else {
            return Ok(Value::Map(BTreeMap::new()));
        };
        let text = String::from_utf8(bytes).map_err(|_| SourceError::invalid())?;
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_owned();
        let document = neotales_dotenv::parse(&text);
        if document.first_invalid().is_some() {
            return Err(SourceError::invalid());
        }

        // The scope is per load. A reload starts empty, so it never observes a value from the
        // previous generation.
        let scope = RefCell::new(BTreeMap::new());
        let mut root = BTreeMap::new();
        let mut expanded_total: usize = 0;
        for assignment in document.assignments() {
            let key = assignment.key();
            if key.is_empty() {
                return Err(SourceError::invalid());
            }
            let decoded = assignment.value();

            let expands = self.interpolate
                && matches!(
                    assignment.quote(),
                    QuoteStyle::Unquoted | QuoteStyle::Double
                );
            let value = if expands {
                let expanded = self.expand_value(decoded, &scope)?;
                expanded_total = expanded_total
                    .checked_add(expanded.len())
                    .filter(|total| *total <= self.max_bytes)
                    .ok_or_else(SourceError::invalid)?;
                expanded
            } else {
                decoded.to_owned()
            };

            // Every assignment enters the lookup scope, including one the prefix does not select:
            // a later value may refer to it.
            scope.borrow_mut().insert(key.to_owned(), value.clone());

            let Some(components) = self
                .keys
                .components(key)
                .map_err(|_| SourceError::invalid())?
            else {
                continue;
            };
            insert(&mut root, &components, Value::String(value))
                .map_err(|_| SourceError::invalid())?;
        }
        Ok(Value::Map(root))
    }
}

/// Looks a name up in the per-load local scope first and then the configured environment.
///
/// The process environment is read only when [`DotenvFile::with_environment`] supplied no fixed
/// set, matching the callbacks an unmodified `neotales-env` expansion uses.
fn lookup_local(
    scope: &RefCell<BTreeMap<String, String>>,
    environment: Option<&BTreeMap<String, String>>,
    name: &str,
) -> Option<String> {
    if let Some(value) = scope.borrow().get(name) {
        return Some(value.clone());
    }
    match environment {
        Some(pairs) => pairs.get(name).cloned(),
        None => neotales_env::process::get_var(name),
    }
}

/// Stores a value in the per-load local scope only.
///
/// It is the same effect as the setter given to `neotales-env`: a `${NAME:=text}` assignment is
/// visible to a later value in the same load and never reaches the process or the fixed set.
fn store_local(scope: &RefCell<BTreeMap<String, String>>, name: &str, value: &str) {
    scope.borrow_mut().insert(name.to_owned(), value.to_owned());
}

impl Source for DotenvFile {
    fn load(&self) -> Result<Value, SourceError> {
        self.build()
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        if self.reload_on_change {
            vec![self.path.clone()]
        } else {
            Vec::new()
        }
    }
}
