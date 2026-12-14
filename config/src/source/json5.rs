//! The opt-in JSON5 file source.
//!
//! JSON5 is a distinct dialect from JSONC. It adds comments, trailing commas, single-quoted
//! strings, unquoted member names, hexadecimal numbers, a unary plus, a bare leading or trailing
//! decimal point, `Infinity`/`NaN`, and multi-line strings. Those forms are accepted here; JSONC
//! accepts only comments beyond JSON.

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

// The scanner's whitespace and line-terminator tests are the parser's own predicates rather than
// a hand-written copy: a copy of the set dropped the Unicode space separators and the Unicode line
// terminators, and the token scan then disagreed with a parse of the same document.
use json5::char::{is_json5_line_terminator, is_json5_whitespace};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};

use crate::{SourceError, Value};

use super::{Source, file::read_text};

/// A JSON5 document read as one configuration source.
///
/// The dialect is JSON5 1.0 in UTF-8: comments, trailing commas, single-quoted strings, unquoted
/// member names, hexadecimal numbers, a unary plus, a bare decimal point, `Infinity`, `NaN`,
/// multi-line strings, and the dialect's Unicode whitespace are accepted. That whitespace set is
/// every Unicode space separator (`Zs`) plus U+0009..=U+000D, U+2028, U+2029, and U+FEFF.
///
/// The file is read again on every [`Source::load`]; there is no watcher and no cached document.
/// The document root must be an object. A repeated member name rejects the source, and the
/// resulting map is sorted by name. An array root, a scalar root, and an empty document reject
/// the source. Nesting deeper than [`crate::MAX_DEPTH`] is rejected before the parser runs.
///
/// By default the file is required and its path is watched. [`Self::optional`] and
/// [`Self::reload_on_change`] change those two defaults independently: an optional source treats
/// only a genuine not-found as an empty document, and a source with change watching off removes
/// only its own contribution to the watched path list. A poll loads every source when any watched
/// path changes, and the path stays watched if another source reports it.
///
/// Numbers are exact where the value model allows it. An integer literal is held as
/// [`Value::Integer`] up to `i128`; a larger integer literal rejects the source instead of being
/// rounded. A finite float literal is held as [`Value::Float`]. `Infinity`, `-Infinity`, `NaN`,
/// and a decimal literal that overflows to infinity are rejected as unrepresentable.
///
/// # Errors
///
/// Returns [`SourceError::unavailable`] when the file cannot be read (including when it is
/// absent, unless [`Self::optional`] is enabled), [`SourceError::invalid`] when it is not UTF-8,
/// is not valid JSON5, or does not have an object root, and [`SourceError::unrepresentable`]
/// when a number does not fit the value model. The error carries the kind only; it never carries
/// a path, a line, a member name, or a value.
///
/// # Examples
///
/// ```no_run
/// use neotales_config::{Builder, Json5File};
///
/// // { http: { port: 0x1F90 }, } // unquoted names, hex, and a trailing comma
/// let config = Builder::new()
///     .json5_file("json5", Json5File::new("config/defaults.json5"))
///     .build()?;
/// assert_eq!(config.get::<u16>("http.port")?, 8080);
/// # Ok::<(), neotales_config::Error>(())
/// ```
///
/// # Secrets
///
/// Do not log a [`Value`] built from this source; a configuration file may hold a secret. Its
/// error and its [`fmt::Debug`] omit the path and the contents.
#[derive(Clone)]
pub struct Json5File {
    path: PathBuf,
    optional: bool,
    reload_on_change: bool,
    max_bytes: usize,
}

#[allow(
    clippy::missing_fields_in_debug,
    reason = "the path may identify a host and the contents may hold secrets; only the two \
              behavior flags are reportable"
)]
impl fmt::Debug for Json5File {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("Json5File")
            .field("optional", &self.optional)
            .field("reload_on_change", &self.reload_on_change)
            .finish_non_exhaustive()
    }
}

impl Json5File {
    /// Registers `path` to be read when the source loads.
    ///
    /// The path is opened once per load and is never written. The file is required and watched by
    /// default; see [`Self::optional`] and [`Self::reload_on_change`].
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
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
    /// a directory, a permission failure, a non-UTF-8 file, a parse failure, and a number the model
    /// cannot hold all still reject the source. The open result itself decides: there is no
    /// separate existence check for a file to appear or vanish between.
    ///
    /// An optional file that is absent may appear later, and a watched optional file that
    /// disappears is a change the next refresh observes: the values it contributed are dropped and
    /// any value from an earlier source shows through again. A parse failure is not an absence; it
    /// fails the refresh and keeps the previous snapshot published.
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

    /// Sets the size cap for the file read, in bytes.
    ///
    /// The default is [`crate::DEFAULT_MAX_FILE_BYTES`] (`16` MiB). A file larger than the cap
    /// rejects the source instead of being read unbounded.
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
}

impl Source for Json5File {
    fn load(&self) -> Result<Value, SourceError> {
        let Some(text) = read_text(&self.path, self.optional, self.max_bytes)? else {
            return Ok(Value::Map(BTreeMap::new()));
        };
        let value = parse(&text)?;
        if value.as_map().is_none() {
            return Err(SourceError::invalid());
        }
        Ok(value)
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        if self.reload_on_change {
            vec![self.path.clone()]
        } else {
            Vec::new()
        }
    }
}

/// Parses one JSON5 document and keeps every number exact where the model can.
///
/// The lexical depth pre-scan runs first: nesting deeper than [`crate::MAX_DEPTH`] is rejected
/// without calling `json5`, so a hostile document cannot recurse the parser into a stack abort.
fn parse(text: &str) -> Result<Value, SourceError> {
    if !within_depth_bound(text) {
        return Err(SourceError::invalid());
    }
    let mut tokens = Tokens::new(text);
    let mut deserializer = json5::Deserializer::from_str(text);
    let parsed = Json5Seed {
        tokens: &mut tokens,
    }
    .deserialize(&mut deserializer);
    if tokens.unrepresentable {
        return Err(SourceError::unrepresentable());
    }
    let value = parsed.map_err(|_| SourceError::invalid())?;
    if tokens.index != tokens.list.len() {
        // The token scan and the parser disagreed about the document; do not guess which is right.
        return Err(SourceError::invalid());
    }
    match <de::IgnoredAny as de::Deserialize>::deserialize(&mut deserializer) {
        Err(error) if error.code() == Some(json5::ErrorCode::EofParsingValue) => Ok(value),
        _ => Err(SourceError::invalid()),
    }
}

/// Reports whether the nesting of `{`/`[` never exceeds [`crate::MAX_DEPTH`].
///
/// The scan is O(n): single- and double-quoted strings (with backslash escapes) and `//` and
/// `/* */` comments are skipped, so a bracket inside a string or a comment cannot count. It stops
/// as soon as the bound is passed.
fn within_depth_bound(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 0_usize;
    let mut index = 0_usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => index = skip_string(bytes, index),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                index = skip_line_comment(text, index + 2);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > crate::MAX_DEPTH {
                    return false;
                }
                index += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            _ => index += 1,
        }
    }
    true
}

/// One number token, taken from the document text in order.
enum NumberToken {
    /// An integer literal that fits the value model.
    Integer(i128),
    /// A number literal that does not fit the value model.
    Unrepresentable,
    /// A float literal, possibly non-finite. The builder reports a non-finite value.
    Float(f64),
}

/// The number tokens of one document, consumed in the order the parser visits them.
struct Tokens {
    list: Vec<NumberToken>,
    index: usize,
    unrepresentable: bool,
}

impl Tokens {
    fn new(text: &str) -> Self {
        let mut list = Vec::new();
        let mut unrepresentable = false;
        for token in number_tokens(text) {
            match token {
                NumberToken::Float(number) if !number.is_finite() => {
                    unrepresentable = true;
                    list.push(NumberToken::Unrepresentable);
                }
                token => {
                    if matches!(token, NumberToken::Unrepresentable) {
                        unrepresentable = true;
                    }
                    list.push(token);
                }
            }
        }
        Self {
            list,
            index: 0,
            unrepresentable,
        }
    }

    /// The next number.
    ///
    /// The token, not the visitor's argument, decides the value: the parser reports an integer
    /// beyond `u64` through `visit_f64`, and that float has already been rounded.
    fn number(&mut self) -> Result<Value, &'static str> {
        match self.next()? {
            NumberToken::Integer(number) => Ok(Value::Integer(*number)),
            NumberToken::Float(number) => Ok(Value::Float(*number)),
            NumberToken::Unrepresentable => Err("a number the value model cannot hold"),
        }
    }

    fn next(&mut self) -> Result<&NumberToken, &'static str> {
        let token = self.list.get(self.index);
        self.index += 1;
        token.ok_or("a number token in document order")
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'$')
}

fn is_ident_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

/// Advances past one identifier, including Unicode identifier characters.
///
/// JSON5 whitespace ends an identifier, so `Infinity\u{00A0}:` is the member name `Infinity`
/// followed by whitespace and a colon, not one long identifier.
fn skip_ident(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    while index < bytes.len() {
        if is_ident_continue(bytes[index]) {
            index += 1;
        } else if bytes[index] >= 0x80 {
            let Some(character) = text[index..].chars().next() else {
                break;
            };
            if is_json5_whitespace(character) {
                break;
            }
            index += character.len_utf8();
        } else {
            break;
        }
    }
    index
}

/// Advances past the body of a `//` line comment, stopping before its line terminator.
///
/// A JSON5 line comment ends at the first line terminator, and that is not only CR and LF:
/// U+2028 LINE SEPARATOR and U+2029 PARAGRAPH SEPARATOR end it too. The terminator test is the
/// parser's own, so a comment the parser ends here ends here as well. The terminator itself is
/// left for the caller as whitespace.
fn skip_line_comment(text: &str, mut index: usize) -> usize {
    while index < text.len() {
        let Some(character) = text[index..].chars().next() else {
            break;
        };
        if is_json5_line_terminator(character) {
            break;
        }
        index += character.len_utf8();
    }
    index
}

/// Scans the document for number tokens, outside strings and comments, in document order.
///
/// The document is parsed afterwards, so the scan only has to recognise the numbers the parser
/// will visit. An unquoted identifier that merely contains digits is skipped whole. A disagreement
/// is caught by comparing the token count at the end, and fails closed.
fn number_tokens(text: &str) -> Vec<NumberToken> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        // A non-ASCII character is either JSON5 whitespace or part of an identifier. Handling it
        // before the byte match keeps a UTF-8 continuation byte from being read as an identifier
        // start that then swallows the number after it.
        if bytes[index] >= 0x80 {
            let Some(character) = text[index..].chars().next() else {
                break;
            };
            if is_json5_whitespace(character) {
                index += character.len_utf8();
            } else {
                index = skip_ident(text, index);
            }
            continue;
        }
        match bytes[index] {
            b'"' | b'\'' => index = skip_string(bytes, index),
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                index = skip_line_comment(text, index + 2);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            byte if is_ident_start(byte) => {
                let start = index;
                index = skip_ident(text, index);
                let word = &text[start..index];
                if matches!(word, "Infinity" | "NaN") && next_significant(text, index) != Some(b':')
                {
                    tokens.push(NumberToken::Float(if word == "NaN" {
                        f64::NAN
                    } else {
                        f64::INFINITY
                    }));
                }
            }
            b'+' | b'-' | b'0'..=b'9' | b'.' => {
                index = scan_number(text, index, &mut tokens);
            }
            _ => index += 1,
        }
    }
    tokens
}

/// Advances past a quoted string, including a backslash escape and a line continuation.
fn skip_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            byte if byte == quote => return index + 1,
            _ => index += 1,
        }
    }
    index
}

/// The next byte after JSON5 whitespace and comments, without moving the caller's cursor.
fn next_significant(text: &str, mut index: usize) -> Option<u8> {
    let bytes = text.as_bytes();
    loop {
        while index < bytes.len() {
            let character = text[index..].chars().next()?;
            if is_json5_whitespace(character) {
                index += character.len_utf8();
            } else {
                break;
            }
        }
        match (bytes.get(index), bytes.get(index + 1)) {
            (Some(b'/'), Some(b'/')) => index = skip_line_comment(text, index + 2),
            (Some(b'/'), Some(b'*')) => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            (byte, _) => return byte.copied(),
        }
    }
}

/// Scans one number starting at `start`, pushes its token, and returns the next index.
///
/// A malformed number pushes nothing; the parser reports it as invalid. A literal the model cannot
/// hold pushes `Unrepresentable`.
fn scan_number(text: &str, start: usize, tokens: &mut Vec<NumberToken>) -> usize {
    let bytes = text.as_bytes();
    let mut index = start;
    let negative = match bytes[index] {
        b'+' => {
            index += 1;
            false
        }
        b'-' => {
            index += 1;
            true
        }
        _ => false,
    };
    if index >= bytes.len() {
        return index;
    }

    if text[index..].starts_with("Infinity") {
        tokens.push(NumberToken::Float(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
        return index + "Infinity".len();
    }
    if text[index..].starts_with("NaN") {
        tokens.push(NumberToken::Float(f64::NAN));
        return index + "NaN".len();
    }

    if bytes[index] == b'0' && matches!(bytes.get(index + 1), Some(b'x' | b'X')) {
        index += 2;
        let digits_start = index;
        while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
            index += 1;
        }
        if digits_start == index {
            return index;
        }
        tokens.push(hex_token(&text[digits_start..index], negative));
        return index;
    }

    let mut is_float = false;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        is_float = true;
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
    }
    if index < bytes.len() && matches!(bytes[index], b'e' | b'E') {
        is_float = true;
        index += 1;
        if index < bytes.len() && matches!(bytes[index], b'+' | b'-') {
            index += 1;
        }
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
    }
    if index == start || (index == start + 1 && negative) {
        return index;
    }

    let literal = &text[start..index];
    if is_float {
        if let Ok(number) = literal.parse::<f64>() {
            tokens.push(NumberToken::Float(number));
        }
    } else if negative && literal.bytes().all(|byte| matches!(byte, b'-' | b'0')) {
        // JSON5 represents negative zero as a float, and so does this source.
        tokens.push(NumberToken::Float(-0.0));
    } else {
        tokens.push(
            literal
                .parse::<i128>()
                .map_or(NumberToken::Unrepresentable, NumberToken::Integer),
        );
    }
    index
}

/// Converts a hexadecimal literal exactly, without the parser's `u128`-then-float fallback.
fn hex_token(digits: &str, negative: bool) -> NumberToken {
    let Ok(magnitude) = u128::from_str_radix(digits, 16) else {
        return NumberToken::Unrepresentable;
    };
    if negative {
        if magnitude == 0 {
            return NumberToken::Float(-0.0);
        }
        if magnitude == i128::MIN.unsigned_abs() {
            return NumberToken::Integer(i128::MIN);
        }
        i128::try_from(magnitude).map_or(NumberToken::Unrepresentable, |value| {
            NumberToken::Integer(-value)
        })
    } else {
        i128::try_from(magnitude).map_or(NumberToken::Unrepresentable, NumberToken::Integer)
    }
}

/// Carries the token cursor through `json5`'s deserializer.
struct Json5Seed<'a> {
    tokens: &'a mut Tokens,
}

impl<'de> DeserializeSeed<'de> for Json5Seed<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(Json5Visitor {
            tokens: self.tokens,
        })
    }
}

struct Json5Visitor<'a> {
    tokens: &'a mut Tokens,
}

impl<'de> Visitor<'de> for Json5Visitor<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON5 value")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, _value: i64) -> Result<Value, E> {
        self.tokens.number().map_err(E::custom)
    }

    fn visit_u64<E: de::Error>(self, _value: u64) -> Result<Value, E> {
        self.tokens.number().map_err(E::custom)
    }

    fn visit_f64<E: de::Error>(self, _value: f64) -> Result<Value, E> {
        self.tokens.number().map_err(E::custom)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element_seed(Json5Seed {
            tokens: &mut *self.tokens,
        })? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut entries = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(Json5Seed {
                tokens: &mut *self.tokens,
            })?;
            // A repeated member name is ambiguous; reject rather than keep the later one.
            if entries.insert(key, value).is_some() {
                return Err(de::Error::custom("a duplicate member name"));
            }
        }
        Ok(Value::Map(entries))
    }
}

#[cfg(test)]
mod tests {
    use json5::char::is_json5_whitespace;

    use super::parse;
    use crate::{SourceErrorKind, Value};

    fn map(text: &str) -> std::collections::BTreeMap<String, Value> {
        parse(text)
            .expect("the document parses")
            .as_map()
            .expect("the document is an object")
            .clone()
    }

    /// The complete JSON5 white space grammar, category by category.
    ///
    /// It is ASCII tab through carriage return, space, every Unicode space separator (`Zs`), both
    /// Unicode line terminators, and the byte-order mark. U+2003 is included on purpose: a
    /// hand-written set that mirrored only the ASCII-adjacent characters dropped the `Zs` block.
    const JSON5_WHITESPACE: [char; 25] = [
        '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{00A0}',
        '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
        '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
        '\u{202F}', '\u{205F}', '\u{3000}', '\u{FEFF}',
    ];

    #[test]
    fn the_whitespace_list_covers_the_parsers_whole_grammar() {
        for value in 0..=0x0010_FFFF_u32 {
            let Some(character) = char::from_u32(value) else {
                continue;
            };
            if is_json5_whitespace(character) {
                assert!(
                    JSON5_WHITESPACE.contains(&character),
                    "the grammar list omits U+{value:04X}, which the parser accepts"
                );
            }
        }
    }

    #[test]
    fn accepts_every_json5_whitespace_character_around_a_number() {
        for whitespace in JSON5_WHITESPACE {
            assert!(
                is_json5_whitespace(whitespace),
                "U+{:04X} is not JSON5 whitespace",
                u32::from(whitespace)
            );
            let document = map(&format!(
                "{{ port:{whitespace}8080, big:{whitespace}18446744073709551617, \
                 hex:{whitespace}0x1F90, plus:{whitespace}+42, fraction:{whitespace}.5, \
                 negative:{whitespace}-42 }}"
            ));
            assert_eq!(
                document["port"],
                Value::Integer(8080),
                "U+{:04X} before an integer",
                u32::from(whitespace)
            );
            assert_eq!(
                document["big"],
                Value::Integer(18_446_744_073_709_551_617),
                "U+{:04X} before a large integer",
                u32::from(whitespace)
            );
            assert_eq!(document["hex"], Value::Integer(8080));
            assert_eq!(document["plus"], Value::Integer(42));
            assert_eq!(document["fraction"], Value::Float(0.5));
            assert_eq!(document["negative"], Value::Integer(-42));
        }
    }

    #[test]
    fn infinity_and_nan_member_names_take_every_json5_whitespace_before_the_colon() {
        for whitespace in JSON5_WHITESPACE {
            let document = map(&format!(
                "{{ Infinity{whitespace}: 1, NaN{whitespace}: 2 }}"
            ));
            assert_eq!(
                document["Infinity"],
                Value::Integer(1),
                "U+{:04X} before a colon",
                u32::from(whitespace)
            );
            assert_eq!(
                document["NaN"],
                Value::Integer(2),
                "U+{:04X} before a colon",
                u32::from(whitespace)
            );
        }
    }

    #[test]
    fn a_line_comment_ends_at_either_unicode_line_terminator() {
        for terminator in ['\u{2028}', '\u{2029}'] {
            let document = map(&format!(
                "{{ first: 1, // note{terminator}second: 8080, // note{terminator}third: -42, \
                 fourth: 0x1F90 }}"
            ));
            assert_eq!(
                document["second"],
                Value::Integer(8080),
                "U+{:04X} ends the first comment",
                u32::from(terminator)
            );
            assert_eq!(
                document["third"],
                Value::Integer(-42),
                "U+{:04X} ends the second comment",
                u32::from(terminator)
            );
            assert_eq!(document["fourth"], Value::Integer(8080));
        }
    }

    #[test]
    fn a_number_after_a_unicode_line_comment_is_scanned() {
        for terminator in ['\u{2028}', '\u{2029}'] {
            let document = map(&format!(
                "{{ after: // note{terminator}8080.5, whole: // note{terminator}18446744073709551617 }}"
            ));
            assert_eq!(
                document["after"],
                Value::Float(8080.5),
                "U+{:04X} ends the comment",
                u32::from(terminator)
            );
            assert_eq!(
                document["whole"],
                Value::Integer(18_446_744_073_709_551_617)
            );
        }
    }

    #[test]
    fn a_non_finite_value_after_a_unicode_line_comment_is_unrepresentable() {
        for terminator in ['\u{2028}', '\u{2029}'] {
            for literal in ["Infinity", "-Infinity", "NaN"] {
                let error =
                    parse(&format!("{{ value: // note{terminator}{literal} }}")).unwrap_err();
                assert_eq!(
                    error.kind(),
                    SourceErrorKind::Unrepresentable,
                    "U+{:04X} ends the comment before {literal}",
                    u32::from(terminator)
                );
            }
        }
    }

    #[test]
    fn infinity_and_nan_member_names_after_a_unicode_line_comment_are_not_numbers() {
        for terminator in ['\u{2028}', '\u{2029}'] {
            let document = map(&format!(
                "{{ Infinity // note{terminator}: 1, NaN // note{terminator}: 2 }}"
            ));
            assert_eq!(
                document["Infinity"],
                Value::Integer(1),
                "U+{:04X} ends the comment after a member name",
                u32::from(terminator)
            );
            assert_eq!(document["NaN"], Value::Integer(2));
        }
    }

    #[test]
    fn reads_the_json5_extensions() {
        let document = map(r#"{
                // line comment
                unquoted: 'single quoted',
                hex: 0x1F90,
                plus: +42,
                leading: .5,
                trailing: 5.,
                trailingComma: [1, 2,],
                /* block comment */
                multi: "a\
b",
            }"#);
        assert_eq!(document["unquoted"], Value::from("single quoted"));
        assert_eq!(document["hex"], Value::Integer(8080));
        assert_eq!(document["plus"], Value::Integer(42));
        assert_eq!(document["leading"], Value::Float(0.5));
        assert_eq!(document["trailing"], Value::Float(5.0));
        assert_eq!(
            document["trailingComma"],
            Value::array([Value::Integer(1), Value::Integer(2)])
        );
        assert_eq!(document["multi"], Value::from("ab"));
    }

    #[test]
    fn keeps_integers_beyond_u64_exactly() {
        let document = map("{
                above: 18446744073709551617,
                max: 170141183460469231731687303715884105727,
                min: -170141183460469231731687303715884105728,
                hex: 0x7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF,
            }");
        assert_eq!(
            document["above"],
            Value::Integer(18_446_744_073_709_551_617)
        );
        assert_eq!(document["max"], Value::Integer(i128::MAX));
        assert_eq!(document["min"], Value::Integer(i128::MIN));
        assert_eq!(document["hex"], Value::Integer(i128::MAX));
    }

    #[test]
    fn an_integer_beyond_i128_is_unrepresentable_not_rounded() {
        for document in [
            "{ value: 170141183460469231731687303715884105728 }",
            "{ value: 0x80000000000000000000000000000000 }",
        ] {
            let error = parse(document).unwrap_err();
            assert_eq!(error.kind(), SourceErrorKind::Unrepresentable, "{document}");
            assert!(!format!("{error}").contains("170141183460469231731687303715884105728"));
        }
    }

    #[test]
    fn non_finite_numbers_are_unrepresentable() {
        for document in [
            "{ value: Infinity }",
            "{ value: -Infinity }",
            "{ value: NaN }",
            "{ value: 1e400 }",
        ] {
            let error = parse(document).unwrap_err();
            assert_eq!(error.kind(), SourceErrorKind::Unrepresentable, "{document}");
        }
    }

    #[test]
    fn negative_zero_keeps_its_float_kind() {
        let document = map("{ value: -0 }");
        let Value::Float(number) = document["value"] else {
            panic!("expected a float");
        };
        assert_eq!(number.to_bits(), (-0.0_f64).to_bits());
    }

    #[test]
    fn an_infinity_member_name_is_not_mistaken_for_a_number_token() {
        let document = map("{ Infinity: 1, NaN: 2 }");
        assert_eq!(document["Infinity"], Value::Integer(1));
        assert_eq!(document["NaN"], Value::Integer(2));
    }

    #[test]
    fn accepts_json5_unicode_whitespace_around_numbers() {
        let document = map("{ port:\u{00A0}8080, big:\u{2028}18446744073709551617, \
             hex:\u{2029}0x1F90, plus:\u{00A0}+42, negative:\u{2029}-42 }");
        assert_eq!(document["port"], Value::Integer(8080));
        assert_eq!(document["big"], Value::Integer(18_446_744_073_709_551_617));
        assert_eq!(document["hex"], Value::Integer(8080));
        assert_eq!(document["plus"], Value::Integer(42));
        assert_eq!(document["negative"], Value::Integer(-42));
    }

    #[test]
    fn a_unicode_whitespace_before_a_member_colon_does_not_make_it_a_number() {
        let document = map("{ Infinity\u{00A0}: 1, NaN\u{2028}: 2 }");
        assert_eq!(document["Infinity"], Value::Integer(1));
        assert_eq!(document["NaN"], Value::Integer(2));
    }

    #[test]
    fn a_number_after_unicode_whitespace_keeps_its_kind() {
        let document = map("{ whole:\u{00A0}8080, fraction:\u{00A0}8080.5 }");
        assert_eq!(document["whole"], Value::Integer(8080));
        assert_eq!(document["fraction"], Value::Float(8080.5));
    }

    #[test]
    fn a_malformed_document_does_not_echo_its_text() {
        let error = parse("{ value: fixture-secret-9f3a2c }").unwrap_err();
        assert_eq!(error.kind(), SourceErrorKind::Invalid);
        assert!(!format!("{error:?}").contains("fixture-secret"));
    }

    #[test]
    fn a_second_value_after_the_first_is_invalid() {
        assert!(parse("{ a: 1 } { b: 2 }").is_err());
        assert!(parse("{ a: 1 } trailing").is_err());
    }

    #[test]
    fn a_duplicate_member_is_rejected() {
        let error = parse("{ port: 8080, port: 9090 }").unwrap_err();
        assert_eq!(error.kind(), SourceErrorKind::Invalid);
    }

    #[test]
    fn nesting_past_the_depth_bound_is_rejected_before_parsing() {
        let depth = crate::MAX_DEPTH + 1;
        let mut document = String::from("{ a:");
        for _ in 0..depth {
            document.push_str(" { a:");
        }
        document.push('1');
        for _ in 0..depth {
            document.push('}');
        }
        document.push('}');
        let error = parse(&document).unwrap_err();
        assert_eq!(error.kind(), SourceErrorKind::Invalid);
    }
}
