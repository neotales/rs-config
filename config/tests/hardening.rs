//! Regression tests for the 0.1.0 security hardening: bounded reads, depth limits, expansion
//! caps, duplicate-key rejection, and sanitized error display.
#![cfg_attr(
    not(any(
        feature = "json",
        feature = "json5",
        feature = "jsonc",
        feature = "toml",
        feature = "yaml",
        feature = "ini",
        feature = "dotenv",
        feature = "reload"
    )),
    allow(unused_imports, dead_code)
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use neotales_config::{Builder, Config, Source, SourceError, SourceErrorKind, Value};

#[cfg(feature = "dotenv")]
use neotales_config::DotenvFile;

fn temp_file(contents: &[u8]) -> tempfile::NamedTempFile {
    use std::io::Write;

    let mut file = tempfile::NamedTempFile::new().expect("a temporary file");
    file.write_all(contents).expect("the fixture is writable");
    file
}

#[cfg(feature = "json")]
#[test]
fn a_device_is_rejected_without_being_opened() {
    // Opening `/dev/zero` would read forever; the load must refuse it without opening.
    let error = neotales_config::JsonFile::new("/dev/zero")
        .load()
        .expect_err("a device is not a readable file");
    assert_eq!(error.kind(), SourceErrorKind::Unavailable);
}

#[cfg(all(unix, feature = "json"))]
#[test]
fn a_fifo_is_rejected_without_being_opened() {
    // Opening a FIFO with no writer blocks. The load must refuse it without opening.
    let directory = tempfile::tempdir().expect("a temporary directory");
    let fifo = directory.path().join("fifo");
    let created = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("`mkfifo` is available in the test environment");
    assert!(created.success(), "`mkfifo` created the fixture");
    let error = neotales_config::JsonFile::new(&fifo)
        .load()
        .expect_err("a FIFO is not a readable file");
    assert_eq!(error.kind(), SourceErrorKind::Unavailable);
}

#[cfg(any(feature = "json", feature = "ini"))]
#[test]
fn a_file_larger_than_its_cap_is_invalid() {
    let file = temp_file(b"{\"port\": 8080}");
    let error = neotales_config::JsonFile::new(file.path())
        .max_bytes(8)
        .load()
        .expect_err("a file over its cap is not truncated");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);

    // The same file with an ample cap loads.
    let value = neotales_config::JsonFile::new(file.path())
        .max_bytes(64)
        .load()
        .expect("the file under its cap loads");
    assert_eq!(value.as_map().unwrap()["port"], Value::Integer(8080));
}

#[cfg(feature = "json5")]
#[test]
fn json5_nesting_past_the_depth_bound_is_rejected_without_aborting() {
    let depth = 8_000_usize;
    let mut document = String::from("{ a:");
    for _ in 0..depth {
        document.push_str(" { a:");
    }
    document.push('1');
    for _ in 0..depth {
        document.push('}');
    }
    document.push('}');
    let path = temp_file(document.as_bytes());
    let error = neotales_config::Json5File::new(path.path())
        .load()
        .expect_err("nesting past MAX_DEPTH is rejected");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "json5")]
#[test]
fn brackets_inside_strings_and_comments_do_not_count_toward_depth() {
    // Brackets inside a string and inside a comment must not count as nesting.
    let mut document = String::from("{\"text\": \"");
    document.push_str("[[[[(((( ");
    document.push_str("\", /* comment } */ }");
    let file = temp_file(document.as_bytes());
    let value = neotales_config::Json5File::new(file.path())
        .load()
        .expect("brackets in strings and comments are not nesting");
    assert!(value.as_map().is_some());
}

#[test]
fn a_builder_tree_past_the_depth_bound_is_unrepresentable() {
    // Build a 20 000-deep nested map iteratively; the build must reject it and the tree must
    // drop without aborting.
    let depth = 20_000_usize;
    let mut tree = Value::from(1_i64);
    for _ in 0..depth {
        tree = Value::map([("a", tree)]);
    }
    let error = Builder::new()
        .memory("deep", tree)
        .build()
        .expect_err("nesting past MAX_DEPTH is rejected");
    assert!(error.is_unrepresentable(), "{error}");
}

#[test]
fn a_deeply_nested_tree_drops_without_overflowing_the_stack() {
    let depth = 20_000_usize;
    let mut tree = Value::from(1_i64);
    for _ in 0..depth {
        tree = Value::array([tree]);
    }
    drop(tree);
}

#[test]
fn deeply_nested_values_compare_without_overflowing_the_stack() {
    let depth = 20_000_usize;
    let mut left = Value::from(1_i64);
    for _ in 0..depth {
        left = Value::map([("a", left)]);
    }
    let mut right = Value::from(1_i64);
    for _ in 0..depth {
        right = Value::map([("a", right)]);
    }
    assert_eq!(left, right);
    let mut different = Value::from(2_i64);
    for _ in 0..depth {
        different = Value::map([("a", different)]);
    }
    assert_ne!(left, different);
    // Exact IEEE equality for floats: NaN is unequal, -0.0 equals 0.0.
    assert_ne!(Value::Float(f64::NAN), Value::Float(f64::NAN));
    assert_eq!(Value::Float(-0.0), Value::Float(0.0));
}

#[cfg(feature = "jsonc")]
#[test]
fn jsonc_nesting_past_the_depth_bound_is_rejected_without_aborting() {
    let depth = 8_000_usize;
    let mut document = String::new();
    for _ in 0..depth {
        document.push_str("{\"a\":");
    }
    document.push('1');
    for _ in 0..depth {
        document.push('}');
    }
    let path = temp_file(document.as_bytes());
    let error = neotales_config::JsoncFile::new(path.path())
        .load()
        .expect_err("nesting past MAX_DEPTH is rejected");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "toml")]
#[test]
fn toml_real_datetimes_and_quoted_private_datetime_tables_are_distinguished() {
    // A real TOML date remains a date-time.
    let file = temp_file(b"when = 1979-05-27\nday = 1979-05-27T07:32:00Z\n");
    let value = neotales_config::TomlFile::new(file.path())
        .load()
        .expect("real datetimes load");
    let map = value.as_map().expect("the document is a table");
    assert_eq!(
        map["when"].as_datetime().expect("a date").as_str(),
        "1979-05-27"
    );
    assert_eq!(
        map["day"]
            .as_datetime()
            .expect("an offset date-time")
            .as_str(),
        "1979-05-27T07:32:00Z"
    );
    // A literal table that quotes the private field name is a normal map, with
    // every entry kept.
    let file =
        temp_file(b"\"$__toml_private_datetime\" = \"1979-05-27\"\nother = 1\nthird = \"x\"\n");
    let value = neotales_config::TomlFile::new(file.path())
        .load()
        .expect("a literal table loads");
    let map = value.as_map().expect("the document is a table");
    assert_eq!(map.len(), 3);
    assert_eq!(map["$__toml_private_datetime"], Value::from("1979-05-27"));
    assert_eq!(map["other"], Value::Integer(1));
    assert_eq!(map["third"], Value::from("x"));
}

#[cfg(feature = "dotenv")]
#[test]
fn a_doubling_expansion_bomb_is_rejected_by_the_aggregate_cap() {
    // Each assignment doubles the previous value; ~24 doublings exceed the default 16 MiB cap.
    let mut document = String::from("APP_A0=");
    document.push_str(&"x".repeat(64));
    document.push('\n');
    for index in 1..=30_usize {
        write!(document, "APP_A{index}=").unwrap();
        let previous = format!("APP_A{}", index - 1);
        write!(document, "${{{previous}}}${{{previous}}}").unwrap();
        document.push('\n');
    }
    let file = temp_file(document.as_bytes());
    let error = DotenvFile::new(file.path())
        .prefix("APP_")
        .load()
        .expect_err("an exponential expansion exceeds the aggregate cap");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "json")]
#[test]
fn json_duplicate_member_names_are_rejected() {
    let file = temp_file(br#"{"port": 8080, "port": 9090}"#);
    let error = neotales_config::JsonFile::new(file.path())
        .load()
        .expect_err("a duplicate member name is ambiguous");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "json5")]
#[test]
fn json5_duplicate_member_names_are_rejected() {
    let file = temp_file(b"{ port: 8080, port: 9090 }");
    let error = neotales_config::Json5File::new(file.path())
        .load()
        .expect_err("a duplicate member name is ambiguous");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "jsonc")]
#[test]
fn jsonc_duplicate_member_names_are_rejected() {
    let file = temp_file(br#"{"port": 8080, "port": 9090}"#);
    let error = neotales_config::JsoncFile::new(file.path())
        .load()
        .expect_err("a duplicate member name is ambiguous");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "ini")]
#[test]
fn ini_duplicate_keys_are_rejected() {
    let file = temp_file(b"[s]\nk = 1\nk = 2\n");
    let error = neotales_config::IniFile::new(file.path())
        .load()
        .expect_err("a duplicate key in one section is ambiguous");
    assert_eq!(error.kind(), SourceErrorKind::Invalid);
}

#[cfg(feature = "reload")]
struct ZeroSource;

#[cfg(feature = "reload")]
impl neotales_config::Source for ZeroSource {
    fn load(&self) -> Result<Value, neotales_config::SourceError> {
        Ok(Value::map([("port", Value::from(8080_i64))]))
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        vec![PathBuf::from("/dev/zero")]
    }
}

#[cfg(feature = "reload")]
#[test]
fn fingerprinting_dev_zero_does_not_hang() {
    // A watched `/dev/zero` must fingerprint as unreadable without reading it forever.
    let reload = Builder::new()
        .source("zero", ZeroSource)
        .build_reloadable()
        .expect("the initial load succeeds");
    // The fingerprint is unreadable, so a poll loads (and finds the same snapshot).
    assert!(reload.refresh_if_changed().is_unchanged());
}

#[test]
fn error_display_escapes_control_characters_and_backticks() {
    // A source name carrying a newline and a backtick must not forge log lines.
    let error = Builder::new()
        .source("a\nb`c", || Err(SourceError::unavailable()))
        .build()
        .expect_err("the source fails");
    let shown = format!("{error}");
    assert!(!shown.contains('\n'), "{shown}");
    assert!(shown.contains("\\u{a}"), "{shown}");
    assert!(!shown.contains("b`c"), "{shown}");
    assert!(shown.contains("\\`"), "{shown}");

    // A missing path with a control character is escaped too.
    let config = Builder::new()
        .memory("defaults", Value::map([("port", Value::from(8080_i64))]))
        .build()
        .expect("the fixture builds");
    let error = config
        .get::<String>("miss\ning")
        .expect_err("the path is absent");
    let shown = format!("{error}");
    assert!(!shown.contains('\n'), "{shown}");
    assert!(shown.contains("\\u{a}"), "{shown}");
}

#[cfg(any(
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml"
))]
type BomCase = (&'static [u8], fn(&Path) -> Result<Value, SourceError>);

#[cfg(any(
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml"
))]
#[test]
fn a_leading_utf8_bom_is_stripped_from_text_formats() {
    let bom: [u8; 3] = [0xEF, 0xBB, 0xBF];
    let cases: &[BomCase] = &[
        #[cfg(feature = "json")]
        (br#"{"port": 8080}"#, |path| {
            neotales_config::JsonFile::new(path).load()
        }),
        #[cfg(feature = "json5")]
        (b"{ port: 8080 }", |path| {
            neotales_config::Json5File::new(path).load()
        }),
        #[cfg(feature = "jsonc")]
        (br#"{"port": 8080}"#, |path| {
            neotales_config::JsoncFile::new(path).load()
        }),
        #[cfg(feature = "toml")]
        (b"port = 8080", |path| {
            neotales_config::TomlFile::new(path).load()
        }),
    ];
    for (body, load) in cases {
        let mut bytes = bom.to_vec();
        bytes.extend_from_slice(body);
        let file = temp_file(&bytes);
        let value = load(file.path()).expect("the BOM carries no meaning");
        assert_eq!(value.as_map().unwrap()["port"], Value::Integer(8080));
    }
}

fn sample_config() -> Config {
    Builder::new()
        .memory(
            "defaults",
            Value::map([
                ("http", Value::map([("port", Value::from(8080_i64))])),
                ("name", Value::from("gateway")),
                ("nothing", Value::Null),
                ("flag", Value::Bool(true)),
                ("ratio", Value::Float(0.5)),
            ]),
        )
        .build()
        .expect("the fixture builds")
}

#[test]
fn get_optional_distinguishes_missing_from_present() {
    let config = sample_config();
    // Missing path: None.
    assert_eq!(config.get_optional::<String>("http.host").unwrap(), None);
    // Present null reads as None through the Option deserialization.
    assert_eq!(
        config.get_optional::<Option<String>>("nothing").unwrap(),
        None
    );
    assert_eq!(
        config.get_optional::<u64>("nothing").unwrap(),
        None,
        "a present null reads as absent through Option"
    );
    // A present value of the wrong type is still an error.
    let error = config
        .get_optional::<u64>("name")
        .expect_err("a string cannot read as an integer");
    assert!(error.is_type_mismatch(), "{error}");
    // Present value reads normally.
    assert_eq!(
        config.get_optional::<String>("name").unwrap(),
        Some("gateway".to_owned())
    );
    // Invalid path is an error, not a miss.
    let error = config
        .get_optional::<String>("http..port")
        .expect_err("an invalid path is rejected");
    assert!(error.is_invalid_path(), "{error}");
}

#[test]
fn focused_accessors_cover_maps_arrays_and_scalars() {
    let config = sample_config();
    let http = config.child("http").expect("the child focuses");
    assert_eq!(http.len(), 1);
    assert!(!http.is_empty());
    let keys: Vec<&str> = http.keys().collect();
    assert_eq!(keys, ["port"]);
    let entries: Vec<(&str, &Value)> = http.iter().collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "port");
    assert_eq!(entries[0].1, &Value::Integer(8080));

    // A scalar focus has no entries.
    let name = config.child("name").expect("the child focuses");
    assert_eq!(name.len(), 0);
    assert!(name.is_empty());
    assert_eq!(name.keys().count(), 0);
    assert_eq!(name.iter().count(), 0);

    // An array focus reports its length.
    let with_array = Builder::new()
        .memory(
            "defaults",
            Value::map([("items", Value::array([1_i64, 2_i64]))]),
        )
        .build()
        .expect("the fixture builds");
    let items = with_array.child("items").expect("the child focuses");
    assert_eq!(items.len(), 2);
    assert!(!items.is_empty());
}

#[test]
fn parent_root_and_focused_origin_walk_the_cursor() {
    let config = sample_config();
    assert!(config.parent().is_none());
    assert_eq!(config.focused_origin(), None);

    let http = config.child("http").expect("the child focuses");
    assert_eq!(http.focused_origin(), Some("defaults"));
    let port = http.child("port").expect("the child focuses");
    assert_eq!(port.focused_origin(), Some("defaults"));
    let parent = port.parent().expect("a focused child has a parent");
    assert_eq!(parent.focused_origin(), Some("defaults"));
    assert_eq!(
        parent.value().and_then(Value::as_map).map(BTreeMap::len),
        Some(1)
    );
    let root = port.root();
    assert_eq!(root.value().unwrap(), config.value().unwrap());
    assert_eq!(root.len(), 5);
}

#[test]
fn value_strict_accessors_read_only_their_kind() {
    assert_eq!(Value::from("x").as_str(), Some("x"));
    assert_eq!(Value::from("x").as_bool(), None);
    assert_eq!(Value::Bool(true).as_bool(), Some(true));
    assert_eq!(Value::Bool(true).as_str(), None);
    assert_eq!(Value::Integer(-5).as_i128(), Some(-5));
    assert_eq!(Value::Integer(-5).as_i64(), Some(-5));
    assert_eq!(Value::Integer(-5).as_u64(), None);
    assert_eq!(
        Value::Integer(i128::from(u64::MAX)).as_u64(),
        Some(u64::MAX)
    );
    assert_eq!(Value::Integer(-5).as_i64(), Some(-5));
    assert_eq!(Value::Float(0.5).as_f64(), Some(0.5));
    assert_eq!(Value::Float(0.5).as_i64(), None);
    assert!(Value::Null.is_null());
    assert!(!Value::from(0_i64).is_null());
    let date_time = Value::from(neotales_config::DateTime::new("1979-05-27"));
    assert_eq!(date_time.as_datetime().unwrap().as_str(), "1979-05-27");
    assert_eq!(Value::from("x").as_datetime(), None);
    // `From<usize>` and `From<isize>` hold their value exactly.
    let wide = Value::from(usize::MAX);
    assert_eq!(wide.as_i128(), Some(i128::try_from(usize::MAX).unwrap()));
    assert_eq!(Value::from(-9_isize).as_i128(), Some(-9));
}

#[cfg(feature = "args")]
#[test]
fn arguments_from_strs_builds_a_source() {
    let config = Builder::new()
        .arguments(
            "arguments",
            neotales_config::Arguments::from_strs(["--port=8080", "--verbose"]),
        )
        .build()
        .expect("the fixture builds");
    assert_eq!(config.get::<String>("port").unwrap(), "8080");
    assert!(config.get::<bool>("verbose").unwrap());
}

#[test]
fn deeply_nested_paths_resolve_through_the_borrowed_segments() {
    // Depths past the small inline segment buffer must still work for `get`, `origin`, `child`.
    let depth = 12_usize;
    let mut tree = Value::from(42_i64);
    for _ in 0..depth {
        tree = Value::map([("a", tree)]);
    }
    let config = Builder::new()
        .memory("defaults", tree)
        .build()
        .expect("depth 12 is within MAX_DEPTH");
    let path = vec!["a"; depth].join(".");
    assert_eq!(config.get::<i64>(&path).unwrap(), 42);
    assert_eq!(config.origin(&path).unwrap(), "defaults");
    let child = config.child(&path).expect("the child focuses");
    assert_eq!(child.value().unwrap(), &Value::Integer(42));
}

#[test]
fn max_depth_is_exported_with_the_documented_value() {
    assert_eq!(neotales_config::MAX_DEPTH, 128);
}

#[cfg(any(
    feature = "dotenv",
    feature = "json",
    feature = "json5",
    feature = "jsonc",
    feature = "toml",
    feature = "yaml",
    feature = "ini"
))]
#[test]
fn the_file_cap_is_exported_with_the_documented_value() {
    assert_eq!(neotales_config::DEFAULT_MAX_FILE_BYTES, 16 * 1024 * 1024);
}

#[test]
fn the_borrowed_path_describes_dotted_keys_without_splitting_them() {
    // A literal dotted key is a single component: a path that splits on `.` must not answer for
    // a nested path of the same spelling.
    let mut map = BTreeMap::new();
    map.insert("a.b".to_owned(), Value::from(1_i64));
    let config = Builder::new()
        .memory("defaults", Value::Map(map))
        .build()
        .expect("the fixture builds");
    assert!(config.get::<i64>("a.b").is_err());
}
