//! The immutable configuration value tree.

use std::{collections::BTreeMap, fmt};

use serde::{
    Deserialize,
    de::{self, Deserializer, Visitor},
};

/// The greatest nesting depth a merged tree may have.
///
/// A source tree deeper than this is rejected at build, so no later recursion over it can
/// overflow the stack.
pub const MAX_DEPTH: usize = 128;

/// A format-neutral configuration value.
///
/// Maps use [`BTreeMap`], so iteration order is deterministic and does not depend on the order a
/// source produced. A map is the only valid root for a source.
///
/// # Secrets
///
/// [`std::fmt::Debug`] prints the contents, because a value tree is diagnostic data. Do not log a
/// [`Value`] that holds a secret. [`crate::Config`]'s `Debug` never prints values.
///
/// Cloning is an explicit worklist traversal, so cloning a deeply nested tree does not overflow
/// the stack. Dropping is iterative for the same reason; see the [`Drop`] impl below. Equality
/// is an explicit worklist traversal for the same reason; see the [`PartialEq`] impl below.
#[derive(Debug)]
#[non_exhaustive]
pub enum Value {
    /// Absence of a value.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer.
    ///
    /// Holds every `i128`. A typed read narrows it to the target integer type and fails when the
    /// target cannot hold it. It is never read as a float, and a float is never read as an
    /// integer, even when the number has no fraction.
    Integer(i128),
    /// A floating-point number.
    ///
    /// A source that would produce a non-finite number is rejected at build, so this variant is
    /// always finite in a published snapshot. A typed read reads it only as a narrower float that
    /// holds it exactly.
    Float(f64),
    /// A string. A secret reference stays a string and is never resolved.
    String(String),
    /// A date, time, or offset date-time.
    ///
    /// Only a TOML document produces this variant. It preserves the canonical RFC 3339 spelling
    /// the parser produced, so a local date such as `1979-05-27`, a local time such as
    /// `07:32:00`, and an offset date-time all keep their exact form. A typed read requires
    /// [`DateTime`]; it is never read as a [`String`] and a string is never read as this, and it
    /// is never read as a map and a map is never read as this.
    DateTime(DateTime),
    /// An ordered list. Lists replace during a merge; they never concatenate.
    Array(Vec<Self>),
    /// A string-keyed map. Nested maps merge during a build; every other value replaces.
    Map(BTreeMap<String, Self>),
}

impl Value {
    /// Builds a map from string-like keys and values.
    #[must_use]
    pub fn map<K, V>(entries: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<Self>,
    {
        Self::Map(
            entries
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        )
    }

    /// Builds an array from values.
    #[must_use]
    pub fn array<V>(entries: impl IntoIterator<Item = V>) -> Self
    where
        V: Into<Self>,
    {
        Self::Array(entries.into_iter().map(Into::into).collect())
    }

    /// Returns this value as a map.
    #[must_use]
    pub const fn as_map(&self) -> Option<&BTreeMap<String, Self>> {
        match self {
            Self::Map(map) => Some(map),
            _ => None,
        }
    }

    /// Returns this value as an array.
    #[must_use]
    pub const fn as_array(&self) -> Option<&Vec<Self>> {
        match self {
            Self::Array(array) => Some(array),
            _ => None,
        }
    }

    /// Returns this value as a string, when it is one.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// Returns this value as a boolean, when it is one.
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// Returns this value as a wide integer, when it is one.
    #[must_use]
    pub const fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Integer(number) => Some(*number),
            _ => None,
        }
    }

    /// Returns this value as a 64-bit integer, when it holds one.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(number) => i64::try_from(*number).ok(),
            _ => None,
        }
    }

    /// Returns this value as a 64-bit unsigned integer, when it holds one.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Integer(number) => u64::try_from(*number).ok(),
            _ => None,
        }
    }

    /// Returns this value as a float, when it is one.
    #[must_use]
    pub const fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(number) => Some(*number),
            _ => None,
        }
    }

    /// Returns this value as a date-time, when it is one.
    #[must_use]
    pub const fn as_datetime(&self) -> Option<&DateTime> {
        match self {
            Self::DateTime(date_time) => Some(date_time),
            _ => None,
        }
    }

    /// Whether this value is null.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Returns this value's type without formatting its contents.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Integer(_) => "integer",
            Self::Float(_) => "float",
            Self::String(_) => "string",
            Self::DateTime(_) => "datetime",
            Self::Array(_) => "array",
            Self::Map(_) => "map",
        }
    }

    /// Takes this value as a map, leaving null behind.
    ///
    /// `Value` drops iteratively, so a map cannot be moved out of it by destructuring; this takes
    /// the map through a mutable reference instead. `None` means this was not a map.
    #[must_use]
    pub(crate) fn into_map(self) -> Option<BTreeMap<String, Self>> {
        let mut this = self;
        match &mut this {
            Self::Map(map) => Some(std::mem::take(map)),
            _ => None,
        }
    }

    /// Takes this value as an array, leaving null behind. See [`Self::into_map`].
    #[must_use]
    pub(crate) fn into_array(self) -> Option<Vec<Self>> {
        let mut this = self;
        match &mut this {
            Self::Array(items) => Some(std::mem::take(items)),
            _ => None,
        }
    }

    /// Walks `segments` from this value. An empty sequence returns this value.
    pub(crate) fn descend<'a, 'b>(
        &'a self,
        segments: impl Iterator<Item = &'b str>,
    ) -> Option<&'a Self> {
        let mut current = self;
        for segment in segments {
            match current {
                Self::Map(map) => current = map.get(segment)?,
                _ => return None,
            }
        }
        Some(current)
    }
}

/// A date, time, or offset date-time, preserved without conversion.
///
/// A TOML document keeps the canonical RFC 3339 spelling the parser produced: a local date such
/// as `1979-05-27`, a local time such as `07:32:00`, a local date-time, or an offset date-time.
/// Whether the value carries a date, a time, and an offset is observable in the text, so nothing
/// is dropped when a document is read into a [`Value`].
///
/// A typed read uses this type, `get::<DateTime>("started")`. It is never read as a [`String`],
/// a string is never read as this type, and it is never read as a map: the marker this type hands
/// its deserializer names the date-time kind rather than the one-field map an earlier version
/// used, so a map that happens to contain a `text` key cannot become a [`DateTime`] and a
/// [`DateTime`] cannot become a generic map.
///
/// ```
/// use neotales_config::{Builder, DateTime, Value};
///
/// let config = Builder::new()
///     .memory(
///         "defaults",
///         Value::map([("started", Value::from(DateTime::new("1979-05-27")))]),
///     )
///     .build()?;
/// assert_eq!(config.get::<DateTime>("started")?.as_str(), "1979-05-27");
/// # Ok::<(), neotales_config::Error>(())
/// ```
///
/// # Secrets
///
/// [`std::fmt::Debug`] shows the text, like the rest of a [`Value`] tree. Do not log a date-time
/// that came from a document you would not log.
#[derive(Clone, Eq, PartialEq)]
pub struct DateTime {
    text: String,
}

impl DateTime {
    /// Wraps RFC 3339 text without validating it.
    ///
    /// A value produced by a TOML source always holds canonical text. This constructor exists so
    /// an in-memory or caller-supplied source can build a [`Value::DateTime`]; the caller owns the
    /// spelling.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    /// Returns the canonical RFC 3339 text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for DateTime {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(&self.text)
    }
}

impl fmt::Debug for DateTime {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.debug_tuple("DateTime").field(&self.text).finish()
    }
}

/// The marker `DateTime`'s `Deserialize` hands its deserializer.
///
/// The value cursor treats this name as the date-time kind. It is not a map member and it is not
/// a generic newtype, so neither a map nor a string can satisfy a [`DateTime`] read, and a
/// [`DateTime`] cannot satisfy a generic map read.
pub(crate) const DESERIALIZE_NAME: &str = "$neotales_config::DateTime";

impl<'de> de::Deserialize<'de> for DateTime {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        /// Reads the exact text the value cursor hands a date-time.
        struct DateTimeVisitor;

        impl<'de> Visitor<'de> for DateTimeVisitor {
            type Value = DateTime;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a date-time")
            }

            fn visit_newtype_struct<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                // The cursor hands the preserved RFC 3339 text, which is the only content a
                // `DateTime` holds.
                Ok(DateTime::new(String::deserialize(deserializer)?))
            }
        }

        deserializer.deserialize_newtype_struct(DESERIALIZE_NAME, DateTimeVisitor)
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<DateTime> for Value {
    fn from(value: DateTime) -> Self {
        Self::DateTime(value)
    }
}

impl From<i8> for Value {
    fn from(value: i8) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<i16> for Value {
    fn from(value: i16) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<i32> for Value {
    fn from(value: i32) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<i64> for Value {
    fn from(value: i64) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<i128> for Value {
    fn from(value: i128) -> Self {
        Self::Integer(value)
    }
}

impl From<u8> for Value {
    fn from(value: u8) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<u16> for Value {
    fn from(value: u16) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<u64> for Value {
    fn from(value: u64) -> Self {
        Self::Integer(i128::from(value))
    }
}

impl From<f32> for Value {
    fn from(value: f32) -> Self {
        Self::Float(f64::from(value))
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<usize> for Value {
    fn from(value: usize) -> Self {
        Self::Integer(i128::try_from(value).expect("usize fits in i128"))
    }
}

impl From<isize> for Value {
    fn from(value: isize) -> Self {
        Self::Integer(i128::try_from(value).expect("isize fits in i128"))
    }
}

impl From<Vec<Self>> for Value {
    fn from(value: Vec<Self>) -> Self {
        Self::Array(value)
    }
}

impl From<BTreeMap<String, Self>> for Value {
    fn from(value: BTreeMap<String, Self>) -> Self {
        Self::Map(value)
    }
}

/// Iterative clone so a deeply nested tree cannot overflow the stack.
///
/// The derived clone recurses through maps and arrays; a caller-constructed tree nested past the
/// stack depth would abort instead of cloning. This worklist clones each node after its children
/// and assembles containers from the cloned results.
impl Clone for Value {
    fn clone(&self) -> Self {
        enum Work<'a> {
            Enter(&'a Value),
            Array(usize),
            Map(Vec<String>),
        }
        let mut work: Vec<Work<'_>> = vec![Work::Enter(self)];
        let mut done: Vec<Value> = Vec::new();
        while let Some(item) = work.pop() {
            match item {
                Work::Enter(value) => match value {
                    Self::Null => done.push(Self::Null),
                    Self::Bool(flag) => done.push(Self::Bool(*flag)),
                    Self::Integer(number) => done.push(Self::Integer(*number)),
                    Self::Float(number) => done.push(Self::Float(*number)),
                    Self::String(text) => done.push(Self::String(text.clone())),
                    Self::DateTime(date_time) => done.push(Self::DateTime(date_time.clone())),
                    Self::Array(items) => {
                        work.push(Work::Array(items.len()));
                        for child in items.iter().rev() {
                            work.push(Work::Enter(child));
                        }
                    }
                    Self::Map(map) => {
                        let keys: Vec<String> = map.keys().cloned().collect();
                        work.push(Work::Map(keys));
                        for child in map.values().rev() {
                            work.push(Work::Enter(child));
                        }
                    }
                },
                Work::Array(len) => {
                    let mut items = Vec::with_capacity(len);
                    for _ in 0..len {
                        items.push(done.pop().expect("every child was cloned"));
                    }
                    items.reverse();
                    done.push(Self::Array(items));
                }
                Work::Map(keys) => {
                    let mut entries = BTreeMap::new();
                    for key in keys.iter().rev() {
                        entries.insert(key.clone(), done.pop().expect("every child was cloned"));
                    }
                    done.push(Self::Map(entries));
                }
            }
        }
        done.pop().expect("the root was cloned")
    }
}

/// Iterative equality so a deeply nested tree cannot overflow the stack.
///
/// The derived equality recurses through maps and arrays; a caller-constructed tree nested past
/// the stack depth would abort instead of comparing. This worklist compares pairs of nodes,
/// short-circuiting on a mismatched variant, length, or key. Floats compare with `==`, so exact
/// IEEE equality holds: `NaN` is unequal to itself and `-0.0` equals `0.0`.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        let mut work: Vec<(&Self, &Self)> = vec![(self, other)];
        while let Some((left, right)) = work.pop() {
            match (left, right) {
                (Self::Null, Self::Null) => {}
                (Self::Bool(a), Self::Bool(b)) if a == b => {}
                (Self::Integer(a), Self::Integer(b)) if a == b => {}
                (Self::Float(a), Self::Float(b)) if a == b => {}
                (Self::String(a), Self::String(b)) if a == b => {}
                (Self::DateTime(a), Self::DateTime(b)) if a == b => {}
                (Self::Array(a), Self::Array(b)) => {
                    if a.len() != b.len() {
                        return false;
                    }
                    for pair in a.iter().zip(b.iter()) {
                        work.push(pair);
                    }
                }
                (Self::Map(a), Self::Map(b)) => {
                    if a.len() != b.len() {
                        return false;
                    }
                    for ((key_a, value_a), (key_b, value_b)) in a.iter().zip(b.iter()) {
                        if key_a != key_b {
                            return false;
                        }
                        work.push((value_a, value_b));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

/// Iterative drop so a deeply nested tree cannot overflow the stack.
///
/// The default drop recurses through maps and arrays; a caller-constructed tree nested past the
/// stack depth would abort instead of dropping. Each child is moved onto an explicit work stack
/// and dropped one at a time.
impl Drop for Value {
    fn drop(&mut self) {
        // Anything that is not a non-empty container has nothing to descend into: its contents
        // drop naturally. The early return also makes an emptied husk (null, or an empty
        // container) terminate instead of re-entering here forever.
        match self {
            Self::Null
            | Self::Bool(_)
            | Self::Integer(_)
            | Self::Float(_)
            | Self::String(_)
            | Self::DateTime(_) => return,
            Self::Map(map) if map.is_empty() => return,
            Self::Array(items) if items.is_empty() => return,
            _ => {}
        }
        let mut stack: Vec<Value> = Vec::new();
        let mut current = std::mem::replace(self, Self::Null);
        stack.push(std::mem::replace(&mut current, Self::Null));
        while let Some(value) = stack.pop() {
            if matches!(value, Self::Map(_)) {
                stack.extend(value.into_map().expect("checked").into_values());
            } else if matches!(value, Self::Array(_)) {
                stack.extend(value.into_array().expect("checked"));
            }
            // The popped value is an emptied husk or a leaf; dropping it re-enters `drop`, which
            // returns immediately for either. Leaf payloads still drop in that call.
        }
    }
}
