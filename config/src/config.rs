//! The builder, the immutable snapshot, and the typed read API.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt,
    sync::Arc,
};

use serde::Deserialize as _;
use serde::de::DeserializeOwned;

use crate::{
    de::{Cursor, DeError, Node, PathPart},
    error::{Error, SUPPORTED_DELIMITERS},
    source::{PendingSource, ResolvedSource, Source},
    value::{MAX_DEPTH, Value},
};

#[cfg(any(feature = "args", feature = "environment", feature = "dotenv"))]
use crate::source::Deferred;

/// The source name reported for a node that no source wrote. Only the root has no source, and the
/// root is not addressable by a path, so this is not observable through [`Config::origin`].
const NO_ORIGIN: &str = "configuration";

/// One node's provenance, with a child entry per map key below it.
///
/// The tree mirrors the merged value tree. Replacing a subtree replaces its provenance node in
/// O(1) by dropping the old one, and lookups walk borrowed `&str` segments with no allocation.
#[derive(PartialEq)]
pub(crate) struct OriginNode {
    source: Arc<str>,
    children: BTreeMap<String, OriginNode>,
}

impl OriginNode {
    /// A node for `value` and everything below it, owned by `source`.
    fn from_tree(value: &Value, source: &Arc<str>) -> Self {
        let mut children = BTreeMap::new();
        if let Value::Map(map) = value {
            for (key, child) in map {
                children.insert(key.clone(), Self::from_tree(child, source));
            }
        }
        Self {
            source: Arc::clone(source),
            children,
        }
    }

    /// The node at `segments` below this one, or `None` when it is absent.
    fn lookup(&self, segments: &[&str]) -> Option<&Self> {
        let mut node = self;
        for segment in segments {
            node = node.children.get(*segment)?;
        }
        Some(node)
    }
}

/// One immutable merged value tree with per-node source attribution.
#[derive(PartialEq)]
pub(crate) struct Snapshot {
    pub(crate) value: Value,
    pub(crate) origin: OriginNode,
}

/// Builds one process-local configuration snapshot.
///
/// Each registration method adds one source. Registration order is precedence: the later source
/// wins per key, nested maps merge, and any other value replaces. There are no profiles and no
/// implicit discovery.
///
/// # Secrets
///
/// [`fmt::Debug`] reports the number of sources and the delimiter, not their contents.
pub struct Builder {
    sources: Vec<PendingSource>,
    delimiter: char,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "a source list is reported by size, never by contents"
)]
impl fmt::Debug for Builder {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("Builder")
            .field("sources", &self.sources.len())
            .field("delimiter", &self.delimiter)
            .finish()
    }
}

impl Builder {
    /// Starts an empty builder with `.` as its path delimiter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
            delimiter: '.',
        }
    }

    /// Selects the delimiter for string paths.
    ///
    /// The delimiter separates components for [`Config::child`], [`Config::has`],
    /// [`Config::get`], [`Config::get_or`], and [`Config::origin`]. With `:`, `http:port` and
    /// `http.port` are different paths: the first is two components and the second is one
    /// component whose name happens to contain a dot.
    ///
    /// # Supported delimiters
    ///
    /// The delimiter must be one of `.` (the default), `:`, `/`, `,`, or `|`. The set is fixed and
    /// documented rather than caller-defined: each entry is one ASCII byte that is not
    /// alphanumeric, not whitespace, and not a control character, so the split is predictable and
    /// a path reads the same in a message and in a log line. Any other character fails
    /// [`Builder::build`] with [`Error::is_invalid_delimiter`] before a source is loaded. The
    /// builder keeps the value until then, so this method is never the failing call.
    ///
    /// A source key that contains the delimiter, or is empty, is not addressable through a
    /// string path, because the path splits on the delimiter and rejects an empty component. It
    /// stays in the tree and is readable through [`Config::load`] or [`Config::value`].
    ///
    /// With the default `.`, the path `http.port` always means the nested map `http` then `port`.
    /// A top-level key whose name is literally `http.port` is not selected by it, and a missing
    /// nested map is [`Error::is_missing`], not the literal key.
    ///
    /// A provider registered through `arguments`, `environment`, or `dotenv_file` takes the final
    /// value as its default key separator, whatever order the registration and the delimiter were
    /// given in. A source registered through [`Builder::source`] keeps its own policy.
    ///
    /// ```
    /// use neotales_config::{Builder, Value};
    ///
    /// let config = Builder::new()
    ///     .delimiter('|')
    ///     .memory(
    ///         "defaults",
    ///         Value::map([("http", Value::map([("port", Value::from(8080_i64))]))]),
    ///     )
    ///     .build()?;
    /// assert_eq!(config.get::<u16>("http|port")?, 8080);
    ///
    /// let error = Builder::new()
    ///     .delimiter('a')
    ///     .build()
    ///     .expect_err("an alphanumeric delimiter is not supported");
    /// assert!(error.is_invalid_delimiter());
    /// # Ok::<(), neotales_config::Error>(())
    /// ```
    #[must_use]
    pub const fn delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = delimiter;
        self
    }

    /// Registers an in-memory source.
    ///
    /// `value` must be a [`Value::Map`]; any other root fails [`Builder::build`] with
    /// [`Error::is_root_not_map`].
    #[must_use]
    pub fn memory(self, name: impl Into<String>, value: Value) -> Self {
        let value = Arc::new(value);
        self.source(name, move || Ok(value.as_ref().clone()))
    }

    /// Registers a process argument source. Requires the `args` feature.
    ///
    /// The provider receives the builder's final delimiter as its default key separator, whatever
    /// order this method and [`Builder::delimiter`] are called in: `--http.port=8080` maps to
    /// `http` then `port` under the default `.`, and to one literal key under a custom delimiter
    /// unless [`crate::Arguments::separator`] or [`crate::Arguments::flat`] is chosen. See
    /// [`crate::Arguments`] for the accepted switches and errors.
    #[cfg(feature = "args")]
    #[must_use]
    pub fn arguments(self, name: impl Into<String>, arguments: crate::Arguments) -> Self {
        self.provider(name, Deferred::Arguments(arguments))
    }

    /// Registers a process environment source. Requires the `environment` feature.
    ///
    /// The provider receives the builder's final delimiter as its default key separator, whatever
    /// order this method and [`Builder::delimiter`] are called in. See [`crate::Environment`] for
    /// prefix, case, collision, duplicate, and error behavior.
    #[cfg(feature = "environment")]
    #[must_use]
    pub fn environment(self, name: impl Into<String>, environment: crate::Environment) -> Self {
        self.provider(name, Deferred::Environment(environment))
    }

    /// Registers a dotenv file source. Requires the `dotenv` feature.
    ///
    /// The provider receives the builder's final delimiter as its default key separator, whatever
    /// order this method and [`Builder::delimiter`] are called in. The file is read at build, and
    /// `${NAME}` expansion reads earlier assignments and then the process environment. No call
    /// writes the process environment. See [`crate::DotenvFile`].
    ///
    /// The file is required and watched by default; see [`crate::DotenvFile::optional`] and
    /// [`crate::DotenvFile::reload_on_change`].
    #[cfg(feature = "dotenv")]
    #[must_use]
    pub fn dotenv_file(self, name: impl Into<String>, file: crate::DotenvFile) -> Self {
        self.provider(name, Deferred::DotenvFile(file))
    }

    /// Registers a JSON file source. Requires the `json` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. It is read as RFC 8259
    /// JSON; comments and trailing commas are not accepted. See [`crate::JsonFile`].
    ///
    /// The file is required and watched by default; see [`crate::JsonFile::optional`] and
    /// [`crate::JsonFile::reload_on_change`].
    #[cfg(feature = "json")]
    #[must_use]
    pub fn json_file(self, name: impl Into<String>, file: crate::JsonFile) -> Self {
        self.source(name, file)
    }

    /// Registers a JSON5 file source. Requires the `json5` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. JSON5 is a distinct
    /// dialect from JSONC: it accepts unquoted names, single-quoted strings, hexadecimal numbers,
    /// trailing commas, `Infinity`, and `NaN`. See [`crate::Json5File`].
    ///
    /// The file is required and watched by default; see [`crate::Json5File::optional`] and
    /// [`crate::Json5File::reload_on_change`].
    #[cfg(feature = "json5")]
    #[must_use]
    pub fn json5_file(self, name: impl Into<String>, file: crate::Json5File) -> Self {
        self.source(name, file)
    }

    /// Registers a JSONC file source. Requires the `jsonc` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. JSONC is standard JSON
    /// plus `//` and `/* */` comments; JSON5-only syntax and trailing commas are rejected. See
    /// [`crate::JsoncFile`].
    ///
    /// The file is required and watched by default; see [`crate::JsoncFile::optional`] and
    /// [`crate::JsoncFile::reload_on_change`].
    #[cfg(feature = "jsonc")]
    #[must_use]
    pub fn jsonc_file(self, name: impl Into<String>, file: crate::JsoncFile) -> Self {
        self.source(name, file)
    }

    /// Registers a TOML file source. Requires the `toml` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. A TOML date or time is
    /// kept as [`crate::DateTime`]. See [`crate::TomlFile`].
    ///
    /// The file is required and watched by default; see [`crate::TomlFile::optional`] and
    /// [`crate::TomlFile::reload_on_change`].
    #[cfg(feature = "toml")]
    #[must_use]
    pub fn toml_file(self, name: impl Into<String>, file: crate::TomlFile) -> Self {
        self.source(name, file)
    }

    /// Registers a YAML file source. Requires the `yaml` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. Anchors, aliases, tags,
    /// duplicate keys, non-string keys, and multiple documents are rejected. See
    /// [`crate::YamlFile`].
    ///
    /// The file is required and watched by default; see [`crate::YamlFile::optional`] and
    /// [`crate::YamlFile::reload_on_change`].
    #[cfg(feature = "yaml")]
    #[must_use]
    pub fn yaml_file(self, name: impl Into<String>, file: crate::YamlFile) -> Self {
        self.source(name, file)
    }

    /// Registers an INI file source. Requires the `ini` feature.
    ///
    /// The file is read at build and again whenever the source is loaded. Values stay strings and
    /// no interpolation is performed. See [`crate::IniFile`].
    ///
    /// The file is required and watched by default; see [`crate::IniFile::optional`] and
    /// [`crate::IniFile::reload_on_change`].
    #[cfg(feature = "ini")]
    #[must_use]
    pub fn ini_file(self, name: impl Into<String>, file: crate::IniFile) -> Self {
        self.source(name, file)
    }

    /// Registers a built-in provider whose default key separator is the builder's final delimiter.
    ///
    /// The delimiter is applied at build, not here, so registration order cannot decide the
    /// separator.
    #[cfg(any(feature = "args", feature = "environment", feature = "dotenv"))]
    fn provider(mut self, name: impl Into<String>, provider: Deferred) -> Self {
        self.sources
            .push(PendingSource::deferred(name.into(), provider));
        self
    }

    /// Registers a caller-supplied source in precedence order.
    ///
    /// The source returns a value tree whose root is a [`Value::Map`], or a
    /// [`crate::SourceError`]. Its error text is not forwarded, so a provider in another crate
    /// cannot leak a value through this one. A closure of type
    /// `Fn() -> Result<Value, SourceError>` implements [`Source`].
    ///
    /// A provider registered here is used as-is. Unlike the dedicated provider methods, this
    /// method cannot pass the builder's delimiter to it, so the provider keeps `.` as its default
    /// key separator unless it was configured explicitly.
    ///
    /// A source is loaded once, at build. It is not called again for the life of the snapshot.
    #[must_use]
    pub fn source(mut self, name: impl Into<String>, source: impl Source + 'static) -> Self {
        self.sources.push(PendingSource::ready(name.into(), source));
        self
    }

    /// Builds the fixed immutable snapshot.
    ///
    /// The delimiter is checked first, then source names, then the delimiter is applied to every
    /// registered provider before any of them is loaded. Sources are loaded in registration order
    /// before any value is merged. A source may therefore fail without a partial result being
    /// observable, and a bad delimiter fails before a source is loaded.
    ///
    /// # Errors
    ///
    /// - [`Error::is_invalid_delimiter`] when the builder's delimiter is not in the supported
    ///   set. This is checked before any source is loaded.
    /// - [`Error::is_empty_source_name`] when a source has an empty name.
    /// - [`Error::is_duplicate_source`] when two sources share a name.
    /// - [`Error::is_source_failure`] when a source cannot load, contains a non-finite number, or
    ///   returns a root that is not a map.
    pub fn build(self) -> Result<Config, Error> {
        let (sources, delimiter) = self.prepare()?;
        let roots = load_roots(&sources)?;
        Ok(Config::from_snapshot(
            Arc::new(merge_roots(&sources, roots)),
            delimiter,
        ))
    }

    /// Builds a cloneable holder that can refresh the snapshot from the same sources.
    ///
    /// Requires the `reload` feature. The returned [`crate::Reload`] owns the resolved sources,
    /// the current immutable snapshot, and the list of watched files. [`crate::Reload::refresh`]
    /// loads every source again and publishes a new snapshot only when the merged value tree or
    /// its provenance differs from the current one. A failed load leaves the previous snapshot in
    /// place.
    ///
    /// The watched-file baseline is captured **before** the initial load completes. A change that
    /// happens while the initial load is running is therefore seen by the next poll rather than
    /// being mistaken for the baseline.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Builder::build`]. No holder is created when the initial load
    /// fails.
    #[cfg(feature = "reload")]
    pub fn build_reloadable(self) -> Result<crate::Reload, Error> {
        let (sources, delimiter) = self.prepare()?;
        let watch_paths = collect_watch_paths(&sources);
        let baseline = crate::reload::Fingerprints::capture(&watch_paths);
        let roots = load_roots(&sources)?;
        let snapshot = merge_roots(&sources, roots);
        Ok(crate::Reload::new(
            sources,
            delimiter,
            Arc::new(snapshot),
            watch_paths,
            baseline,
        ))
    }

    /// Checks the delimiter and names, then applies the delimiter to every provider.
    fn prepare(self) -> Result<(Vec<ResolvedSource>, char), Error> {
        check_delimiter(self.delimiter)?;
        check_names(&self.sources)?;
        let Self { sources, delimiter } = self;

        // Resolve the delimiter before loading: a built-in provider's default key separator is the
        // builder's final delimiter, so registration order relative to `delimiter` cannot change
        // how its keys are split.
        let sources = sources
            .into_iter()
            .map(|pending| pending.resolve(delimiter))
            .collect();
        Ok((sources, delimiter))
    }
}

/// Loads every source in registration order, before any value is merged.
///
/// A source that fails therefore cannot leave a partially merged tree to reason about. Every root
/// is checked for depth and finite floats in one iterative traversal, covering file parsers,
/// custom [`Source`]s, and [`Builder::memory`] alike.
pub(crate) fn load_roots(
    sources: &[ResolvedSource],
) -> Result<Vec<BTreeMap<String, Value>>, Error> {
    let mut roots = Vec::with_capacity(sources.len());
    for source in sources {
        let value = source
            .load()
            .map_err(|error| Error::from_source(source.name.as_str(), error))?;
        // `Value` drops iteratively, so a map cannot be destructured by moving fields out; it is
        // taken through `into_map` instead.
        let root = if matches!(value, Value::Map(_)) {
            value.into_map().expect("checked to be a map")
        } else {
            return Err(Error::root_not_map(source.name.as_str()));
        };
        if !within_model(&root) {
            return Err(Error::unrepresentable(source.name.as_str()));
        }
        roots.push(root);
    }
    Ok(roots)
}

/// Whether a root stays within the value model: nesting depth at most [`MAX_DEPTH`] and every
/// float finite. The traversal is iterative, so a hostile tree cannot overflow the stack.
fn within_model(root: &BTreeMap<String, Value>) -> bool {
    let mut stack: Vec<(&Value, usize)> = root.values().map(|value| (value, 1)).collect();
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return false;
        }
        match value {
            Value::Float(number) => {
                if !number.is_finite() {
                    return false;
                }
            }
            Value::Array(items) => stack.extend(items.iter().map(|item| (item, depth + 1))),
            Value::Map(map) => stack.extend(map.values().map(|item| (item, depth + 1))),
            Value::Null
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::String(_)
            | Value::DateTime(_) => {}
        }
    }
    true
}

/// Merges already loaded roots into one snapshot, recording provenance.
pub(crate) fn merge_roots(
    sources: &[ResolvedSource],
    roots: Vec<BTreeMap<String, Value>>,
) -> Snapshot {
    let mut snapshot = Snapshot {
        value: Value::Map(BTreeMap::new()),
        origin: OriginNode {
            source: Arc::from(NO_ORIGIN),
            children: BTreeMap::new(),
        },
    };
    for (source, root) in sources.iter().zip(roots) {
        let name: Arc<str> = Arc::from(source.name.as_str());
        merge_root(&mut snapshot, root, &name);
    }
    snapshot
}

/// The distinct files named by the registered sources, in registration order.
#[cfg(feature = "reload")]
fn collect_watch_paths(sources: &[ResolvedSource]) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    for source in sources {
        for path in source.watch_paths() {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

/// Rejects a delimiter outside the documented set before any source is loaded.
fn check_delimiter(delimiter: char) -> Result<(), Error> {
    if SUPPORTED_DELIMITERS.contains(&delimiter) {
        Ok(())
    } else {
        Err(Error::invalid_delimiter())
    }
}

/// Rejects an empty or repeated source name before any source is loaded.
fn check_names(sources: &[PendingSource]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for source in sources {
        if source.name.is_empty() {
            return Err(Error::empty_source_name());
        }
        if !seen.insert(source.name.as_str()) {
            return Err(Error::duplicate_source(&source.name));
        }
    }
    Ok(())
}

/// Merges one source root map into the snapshot, recording provenance.
fn merge_root(snapshot: &mut Snapshot, later: BTreeMap<String, Value>, source: &Arc<str>) {
    let Value::Map(base) = &mut snapshot.value else {
        return;
    };
    merge_map(base, &mut snapshot.origin, later, source);
}

/// Merges map entries recursively.
fn merge_map(
    base: &mut BTreeMap<String, Value>,
    origin: &mut OriginNode,
    later: BTreeMap<String, Value>,
    source: &Arc<str>,
) {
    for (key, later_value) in later {
        match base.entry(key.clone()) {
            Entry::Occupied(mut entry) => {
                let base_is_map = matches!(entry.get(), Value::Map(_));
                let later_is_map = matches!(later_value, Value::Map(_));
                if base_is_map && later_is_map {
                    let later_map = later_value
                        .into_map()
                        .expect("the value was checked to be a map");
                    let Value::Map(base_map) = entry.get_mut() else {
                        unreachable!("the entry was just checked to hold a map")
                    };
                    let child = origin.children.entry(key.clone()).or_insert_with(|| {
                        OriginNode::from_tree(&Value::Map(BTreeMap::new()), source)
                    });
                    merge_map(base_map, child, later_map, source);
                } else {
                    origin
                        .children
                        .insert(key.clone(), OriginNode::from_tree(&later_value, source));
                    entry.insert(later_value);
                }
            }
            Entry::Vacant(entry) => {
                origin
                    .children
                    .insert(key.clone(), OriginNode::from_tree(&later_value, source));
                entry.insert(later_value);
            }
        }
    }
}

/// Joins path components for display.
fn join(cursor: &[String], delimiter: char) -> String {
    let mut output = String::new();
    for (index, component) in cursor.iter().enumerate() {
        if index > 0 {
            output.push(delimiter);
        }
        output.push_str(component);
    }
    output
}

/// Parses a path into borrowed segments, spilling to a `Vec` only past depth 8.
///
/// Validation happens here: an empty component fails before any lookup.
pub(crate) enum Segments<'a> {
    Inline { buf: [&'a str; 8], len: usize },
    Spill(Vec<&'a str>),
}

impl Segments<'_> {
    fn as_slice(&self) -> &[&str] {
        match self {
            Self::Inline { buf, len } => &buf[..*len],
            Self::Spill(values) => values,
        }
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        self.as_slice().iter().copied()
    }
}

/// Splits `path` on `delimiter`, rejecting an empty path or an empty component.
pub(crate) fn split_segments<'a>(path: &'a str, delimiter: char) -> Result<Segments<'a>, Error> {
    let mut buf: [&'a str; 8] = ["", "", "", "", "", "", "", ""];
    let mut len = 0_usize;
    let mut spill: Option<Vec<&'a str>> = None;
    for part in path.split(delimiter) {
        if part.is_empty() {
            return Err(Error::invalid_path(path));
        }
        if let Some(values) = &mut spill {
            values.push(part);
        } else if len < buf.len() {
            buf[len] = part;
            len += 1;
        } else {
            let mut values = Vec::with_capacity(len + 1);
            values.extend_from_slice(&buf[..len]);
            values.push(part);
            spill = Some(values);
        }
    }
    Ok(match spill {
        Some(values) => Segments::Spill(values),
        None => Segments::Inline { buf, len },
    })
}

/// An immutable configuration snapshot, focused at a path.
///
/// Cloning is two `Arc` reference-count increments: one for the snapshot and one for the cursor.
/// The value tree is never copied, and the snapshot never changes.
#[derive(Clone)]
pub struct Config {
    snapshot: Arc<Snapshot>,
    cursor: Arc<[String]>,
    delimiter: char,
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "a snapshot is reported by path and type, never by value"
)]
impl fmt::Debug for Config {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("Config")
            .field("path", &join(&self.cursor, self.delimiter))
            .field("type", &self.focused().map(Value::type_name))
            .finish()
    }
}

impl Config {
    pub(crate) fn from_snapshot(snapshot: Arc<Snapshot>, delimiter: char) -> Self {
        Self {
            snapshot,
            cursor: Arc::from(Vec::new()),
            delimiter,
        }
    }

    /// Focuses a child of this snapshot. A missing child is an error, not an empty document.
    ///
    /// The result is a cursor over the same snapshot; no part of the tree is cloned. Descent
    /// starts at the focused node, not at the root.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component, and
    /// [`Error::is_missing`] when the path is absent.
    pub fn child(&self, path: &str) -> Result<Self, Error> {
        let segments = split_segments(path, self.delimiter)?;
        let found = self
            .focused()
            .and_then(|focused| focused.descend(segments.iter()));
        if found.is_none() {
            return Err(Error::missing(self.full_path(path)));
        }
        let mut cursor: Vec<String> = self.cursor.to_vec();
        cursor.extend(segments.iter().map(str::to_owned));
        Ok(Self {
            snapshot: Arc::clone(&self.snapshot),
            cursor: cursor.into(),
            delimiter: self.delimiter,
        })
    }

    /// Tests whether a path is present, without deserializing it.
    ///
    /// Null, false, zero, and empty are present.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component.
    pub fn has(&self, path: &str) -> Result<bool, Error> {
        let segments = split_segments(path, self.delimiter)?;
        Ok(self.resolve_segments(segments.as_slice()).is_some())
    }

    /// Deserializes a present value.
    ///
    /// Numeric kinds are strict. A [`Value::Integer`] reads as an integer type and a
    /// [`Value::Float`] reads as a float type: an integer is never read as a float and a float is
    /// never read as an integer, even when the float has no fraction. Within the integer kinds a
    /// value narrows only when the target type holds it, and within the float kinds a value reads
    /// only when the target type holds it exactly. A string is never parsed as a number.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component,
    /// [`Error::is_missing`] when the path is absent, and [`Error::is_type_mismatch`] when the
    /// value cannot be read as `T`. The mismatch names the expected shape, never the value and
    /// never a caller-supplied serde message or expectation. Its source is the one that wrote the
    /// failing leaf when the snapshot records one, otherwise the nearest recorded ancestor: a
    /// failure below a struct field is attributed to that field's source, not to the map that
    /// contains it, and a failure inside an externally tagged enum payload is attributed through
    /// the variant key that holds the payload.
    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let segments = split_segments(path, self.delimiter)?;
        let Some(value) = self.resolve_segments(segments.as_slice()) else {
            return Err(Error::missing(self.full_path(path)));
        };
        let mut leaf = Vec::new();
        T::deserialize(Cursor::new(Node::Value(value), &mut leaf))
            .map_err(|error| self.mismatch(&segments, &error))
    }

    /// Deserializes a present value, or returns `None` when the path is absent.
    ///
    /// An invalid path is still an error, and a present value of the wrong type is still an
    /// error. A present [`Value::Null`] reads through `Option<T>` as `None`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component, and
    /// [`Error::is_type_mismatch`] when the value is present and cannot be read as `T`.
    pub fn get_optional<T: DeserializeOwned>(&self, path: &str) -> Result<Option<T>, Error> {
        let segments = split_segments(path, self.delimiter)?;
        let Some(value) = self.resolve_segments(segments.as_slice()) else {
            return Ok(None);
        };
        let mut leaf = Vec::new();
        Option::<T>::deserialize(Cursor::new(Node::Value(value), &mut leaf))
            .map_err(|error| self.mismatch(&segments, &error))
    }

    /// Returns `default` only when the path is absent.
    ///
    /// A present null, false, zero, or empty value is returned as-is, and a present value of the
    /// wrong type is still an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component, and
    /// [`Error::is_type_mismatch`] when the value is present and cannot be read as `T`.
    pub fn get_or<T: DeserializeOwned>(&self, path: &str, default: T) -> Result<T, Error> {
        let segments = split_segments(path, self.delimiter)?;
        if self.resolve_segments(segments.as_slice()).is_some() {
            self.get(path)
        } else {
            Ok(default)
        }
    }

    /// Deserializes the focused document.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_type_mismatch`] when the document is not shaped like `T`. The source
    /// named is the one that wrote the failing leaf when the snapshot records one.
    pub fn load<T: DeserializeOwned>(&self) -> Result<T, Error> {
        let Some(value) = self.focused() else {
            return Err(Error::missing(join(&self.cursor, self.delimiter)));
        };
        let mut leaf = Vec::new();
        T::deserialize(Cursor::new(Node::Value(value), &mut leaf))
            .map_err(|error| self.mismatch_focused(&error))
    }

    /// Returns the focused node without deserializing it.
    ///
    /// `None` only when the focused path is absent, which a `Config` obtained from
    /// [`Self::child`] or from [`Builder::build`] cannot be.
    #[must_use]
    pub fn value(&self) -> Option<&Value> {
        self.focused()
    }

    /// Returns the keys of the focused node, when it is a map.
    ///
    /// Yields nothing when the focused node is not a map.
    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        Box::new(
            self.focused()
                .and_then(Value::as_map)
                .map_or_else(Vec::new, |map| {
                    map.keys().map(String::as_str).collect::<Vec<&str>>()
                })
                .into_iter(),
        )
    }

    /// Returns the entries of the focused node, when it is a map.
    ///
    /// Yields nothing when the focused node is not a map.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> + '_ {
        Box::new(
            self.focused()
                .and_then(Value::as_map)
                .map_or_else(Vec::new, |map| {
                    map.iter()
                        .map(|(key, value)| (key.as_str(), value))
                        .collect::<Vec<(&str, &Value)>>()
                })
                .into_iter(),
        )
    }

    /// The number of entries of the focused node.
    ///
    /// A map yields its entry count, an array its length, and any other focused node `0`.
    #[must_use]
    pub fn len(&self) -> usize {
        match self.focused() {
            Some(Value::Map(map)) => map.len(),
            Some(Value::Array(items)) => items.len(),
            _ => 0,
        }
    }

    /// Whether the focused node holds no entries.
    ///
    /// A map or array is empty when its count is zero; any other focused node is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The parent of the focused node, or `None` at the root.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        if self.cursor.is_empty() {
            None
        } else {
            let cursor: Vec<String> = self.cursor[..self.cursor.len() - 1].to_vec();
            Some(Self {
                snapshot: Arc::clone(&self.snapshot),
                cursor: cursor.into(),
                delimiter: self.delimiter,
            })
        }
    }

    /// A cursor over the root of this snapshot.
    #[must_use]
    pub fn root(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            cursor: Arc::from(Vec::new()),
            delimiter: self.delimiter,
        }
    }

    /// Returns the provenance of the focused node itself.
    ///
    /// `None` at the root, which no source wrote.
    #[must_use]
    pub fn focused_origin(&self) -> Option<&str> {
        if self.cursor.is_empty() {
            return None;
        }
        let segments: Vec<&str> = self.cursor.iter().map(String::as_str).collect();
        self.snapshot
            .origin
            .lookup(&segments)
            .map(|node| node.source.as_ref())
    }

    /// Returns the source that introduced or last replaced the node at `path`.
    ///
    /// A map created by an earlier source keeps that source when a later source only merges
    /// children into it. A later source that replaces a map with a scalar, or a scalar with a map,
    /// owns the whole subtree, and the stale provenance below it is dropped.
    ///
    /// A literal key that contains the delimiter has its own identity. It never answers for a
    /// nested path of the same spelling, because the path split decides which node is meant.
    ///
    /// # Errors
    ///
    /// Returns [`Error::is_invalid_path`] when `path` is empty or has an empty component, and
    /// [`Error::is_missing`] when the path is absent.
    pub fn origin(&self, path: &str) -> Result<&str, Error> {
        let segments = split_segments(path, self.delimiter)?;
        if self.resolve_segments(segments.as_slice()).is_none() {
            return Err(Error::missing(self.full_path(path)));
        }
        Ok(self.origin_for(segments.as_slice()).unwrap_or(NO_ORIGIN))
    }

    /// Resolves already-parsed segments relative to this cursor.
    fn resolve_segments(&self, segments: &[&str]) -> Option<&Value> {
        self.snapshot.value.descend(
            self.cursor
                .iter()
                .map(String::as_str)
                .chain(segments.iter().copied()),
        )
    }

    fn focused(&self) -> Option<&Value> {
        self.snapshot
            .value
            .descend(self.cursor.iter().map(String::as_str))
    }

    /// Returns the source for already-parsed segments.
    fn origin_for(&self, segments: &[&str]) -> Option<&str> {
        let mut cursor: Vec<&str> = self.cursor.iter().map(String::as_str).collect();
        cursor.extend_from_slice(segments);
        self.snapshot
            .origin
            .lookup(&cursor)
            .map(|node| node.source.as_ref())
    }

    /// Builds a type-mismatch error for the value at `segments`.
    fn mismatch(&self, segments: &Segments<'_>, error: &DeError<'_>) -> Error {
        Error::type_mismatch(
            self.error_path(segments),
            self.origin_below_segments(segments, error.leaf()),
            error.expected(),
        )
    }

    /// Builds a type-mismatch error for the focused document.
    fn mismatch_focused(&self, error: &DeError<'_>) -> Error {
        let segments = Segments::Inline {
            buf: ["", "", "", "", "", "", "", ""],
            len: 0,
        };
        self.mismatch(&segments, error)
    }

    /// The display path of segments.
    fn error_path(&self, segments: &Segments<'_>) -> String {
        let mut output = join(&self.cursor, self.delimiter);
        for segment in segments.iter() {
            if !output.is_empty() {
                output.push(self.delimiter);
            }
            output.push_str(segment);
        }
        output
    }

    /// The source of the deepest node at or above the failing path that has one.
    fn origin_below_segments(
        &self,
        segments: &Segments<'_>,
        leaf: Option<&[PathPart<'_>]>,
    ) -> Option<&str> {
        let mut node = &self.snapshot.origin;
        let mut found: Option<&str> = None;
        for component in self.cursor.iter().map(String::as_str) {
            match node.children.get(component) {
                Some(child) => {
                    node = child;
                    found = Some(&node.source);
                }
                None => return found,
            }
        }
        for segment in segments.iter() {
            match node.children.get(segment) {
                Some(child) => {
                    node = child;
                    found = Some(&node.source);
                }
                None => return found,
            }
        }
        if let Some(parts) = leaf {
            for part in parts {
                match part {
                    PathPart::Key(key) => match node.children.get(*key) {
                        Some(child) => {
                            node = child;
                            found = Some(&node.source);
                        }
                        None => return found,
                    },
                    // An array element has no provenance of its own; the array answers.
                    PathPart::Index(_) => {}
                }
            }
        }
        found
    }

    /// The full path of `path` relative to this cursor, for an error.
    fn full_path(&self, path: &str) -> String {
        let mut output = join(&self.cursor, self.delimiter);
        if !output.is_empty() {
            output.push(self.delimiter);
        }
        output.push_str(path);
        output
    }
}
