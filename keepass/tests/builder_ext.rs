//! Tests for `KeePassBuilderExt`, `KeePassOptions`, and tree-mode vault mapping.

#![allow(missing_docs)]

mod support;

use std::{fs, path::Path};

use neotales_config::{Builder, SourceErrorKind};
use neotales_config_keepass::{KeePassBuilderExt, KeePassOptions, Mapping};
use neotales_keepass::{
    Entry, Field, Group, KdbxCredentials, KdbxFile, KdbxKeyFile, KdbxReadLimits, KdbxUuid,
    KdbxWriteOptions, KeePassDatabase, ProtectedValue,
};
use support::{ENTRY_A, Fixture, MASTER_PASSWORD, TOKEN_A, WRONG_PASSWORD};
use tempfile::TempDir;

fn text_field(key: &str, value: &str, protected: bool) -> Field {
    Field {
        key: key.into(),
        value: ProtectedValue::from_text(value),
        protected,
        protect_in_memory: protected,
    }
}

fn entry_with_title(title: &str, password: Option<&str>) -> Entry {
    let mut entry = Entry::new(title);
    entry.set_field(text_field("Title", title, false));
    if let Some(pw) = password {
        entry.password = ProtectedValue::from_text(pw);
        entry.set_field(text_field("Password", pw, true));
    }
    entry
}

fn save_vault(path: &Path, database: &KeePassDatabase, mut credentials: KdbxCredentials) {
    let mut bytes = Vec::new();
    KdbxFile::save(
        database,
        &mut bytes,
        &mut credentials,
        KdbxWriteOptions {
            aes_kdf_rounds: 8,
            ..KdbxWriteOptions::default()
        },
        &KdbxReadLimits::default(),
    )
    .expect("save fixture vault");
    fs::write(path, bytes).expect("write fixture vault");
}

fn tree_database() -> (KeePassDatabase, KdbxUuid) {
    let mut database = KeePassDatabase::default();

    let mut root_entry = entry_with_title("api_key", Some("root-secret"));
    root_entry.set_field(text_field("URL", "https://api.example", false));
    database.root.add_entry(root_entry);

    let mut group = Group::new("group");
    let mut child_group = Group::new("child-group");
    let mut nested = entry_with_title("title", Some("nested-secret"));
    nested.set_field(text_field("UserName", "svc-user", false));
    nested.set_field(text_field("field", "custom-value", false));
    child_group.add_entry(nested);

    let mut no_password = entry_with_title("metadata_only", None);
    no_password.set_field(text_field("endpoint", "https://db.internal", false));
    child_group.add_entry(no_password);

    group.add_group(child_group);
    database.root.add_group(group);

    let mut recycle = Group::new("Recycle Bin");
    recycle.add_entry(entry_with_title("trashed", Some("old-secret")));
    let recycle_id = recycle.id;
    database.meta.recycle_bin_enabled = true;
    database.meta.recycle_bin_uuid = recycle_id;
    database.root.add_group(recycle);

    (database, recycle_id)
}

#[test]
fn with_keepass_maps_passwords_only_by_default() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let config = Builder::new()
        .with_keepass(&vault, MASTER_PASSWORD)
        .build()
        .expect("vault loads via with_keepass");

    assert_eq!(config.get::<String>("api_key").unwrap(), "root-secret");
    assert_eq!(
        config.get::<String>("group.child-group.title").unwrap(),
        "nested-secret"
    );

    // Extra `#<field>` keys are disabled by default unless opted into via KeePassOptions.
    for hidden in [
        "api_key#URL",
        "api_key#Title",
        "api_key#Password",
        "group.child-group.title#Password",
        "group.child-group.title#UserName",
        "group.child-group.title#field",
        "group.child-group.title#Title",
        "group.child-group.metadata_only",
        "group.child-group.metadata_only#endpoint",
    ] {
        assert!(
            !config.has(hidden).unwrap(),
            "{hidden} must be hidden by default"
        );
    }

    // Recycle Bin is excluded by default.
    assert!(!config.has("Recycle Bin.trashed").unwrap());
    assert_eq!(config.origin("group.child-group.title").unwrap(), "keepass");
}

#[test]
fn with_keepass_options_can_enable_all_fields_or_allowlist_fields() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let all_fields = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions {
                password: Some(MASTER_PASSWORD.into()),
                include_fields: true,
                ..KeePassOptions::default()
            },
        )
        .build()
        .expect("all fields load");

    assert_eq!(
        all_fields.get::<String>("api_key#URL").unwrap(),
        "https://api.example"
    );
    assert_eq!(
        all_fields
            .get::<String>("group.child-group.title#Password")
            .unwrap(),
        "nested-secret"
    );
    assert_eq!(
        all_fields
            .get::<String>("group.child-group.title#UserName")
            .unwrap(),
        "svc-user"
    );
    assert_eq!(
        all_fields
            .get::<String>("group.child-group.title#field")
            .unwrap(),
        "custom-value"
    );
    assert_eq!(
        all_fields
            .get::<String>("group.child-group.title#Title")
            .unwrap(),
        "title"
    );
    assert!(!all_fields.has("group.child-group.metadata_only").unwrap());
    assert_eq!(
        all_fields
            .get::<String>("group.child-group.metadata_only#endpoint")
            .unwrap(),
        "https://db.internal"
    );

    let allowlisted = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD)
                .with_allowed_field("UserName")
                .with_allowed_field("field"),
        )
        .build()
        .expect("allowlisted fields load");

    assert_eq!(
        allowlisted
            .get::<String>("group.child-group.title")
            .unwrap(),
        "nested-secret"
    );
    assert_eq!(
        allowlisted
            .get::<String>("group.child-group.title#UserName")
            .unwrap(),
        "svc-user"
    );
    assert_eq!(
        allowlisted
            .get::<String>("group.child-group.title#field")
            .unwrap(),
        "custom-value"
    );
    assert!(!allowlisted.has("group.child-group.title#Password").unwrap());
    assert!(!allowlisted.has("group.child-group.title#Title").unwrap());
    assert!(!allowlisted.has("api_key#URL").unwrap());
}

#[test]
fn with_keepass_options_filters_by_prefix_and_exact_paths() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (mut db, _) = tree_database();

    // Add a duplicate title in an excluded group; filtering must ignore that subtree cleanly.
    let mut ignored = Group::new("ignored");
    ignored.add_entry(entry_with_title("dup", Some("one")));
    ignored.add_entry(entry_with_title("dup", Some("two")));
    db.root.add_group(ignored);

    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let by_group_and_entry = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD)
                .with_include_path("group.child-group")
                .with_include_path("api_key"),
        )
        .build()
        .expect("filtered vault loads");

    assert_eq!(
        by_group_and_entry.get::<String>("api_key").unwrap(),
        "root-secret"
    );
    assert_eq!(
        by_group_and_entry
            .get::<String>("group.child-group.title")
            .unwrap(),
        "nested-secret"
    );
    assert!(!by_group_and_entry.has("ignored").unwrap());

    let exact_entry = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions {
                password: Some(MASTER_PASSWORD.into()),
                include_paths: vec!["group.child-group.title".into()],
                allowed_fields: vec!["UserName".into()],
                ..KeePassOptions::default()
            },
        )
        .build()
        .expect("exact entry filter loads");

    assert_eq!(
        exact_entry
            .get::<String>("group.child-group.title")
            .unwrap(),
        "nested-secret"
    );
    assert_eq!(
        exact_entry
            .get::<String>("group.child-group.title#UserName")
            .unwrap(),
        "svc-user"
    );
    assert!(!exact_entry.has("api_key").unwrap());

    let no_matches = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_include_path("nonexistent.branch"),
        )
        .build()
        .expect("non-matching prefix yields empty tree");
    assert!(no_matches.value().unwrap().as_map().unwrap().is_empty());

    let combined_root_and_prefix = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD)
                .with_root_group("group")
                .with_include_path("child-group.title"),
        )
        .build()
        .expect("root_group plus relative include_path loads");
    assert_eq!(
        combined_root_and_prefix
            .get::<String>("child-group.title")
            .unwrap(),
        "nested-secret"
    );
    assert!(!combined_root_and_prefix.has("api_key").unwrap());
}

#[test]
fn with_keepass_options_supports_struct_literal_and_optional_and_root_group() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let scoped = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions {
                name: "secrets".into(),
                password: Some(MASTER_PASSWORD.into()),
                root_group: Some("group.child-group".into()),
                include_recycle_bin: false,
                include_fields: true,
                ..KeePassOptions::default()
            },
        )
        .build()
        .expect("scoped tree loads");

    assert_eq!(scoped.get::<String>("title").unwrap(), "nested-secret");
    assert_eq!(scoped.get::<String>("title#field").unwrap(), "custom-value");
    assert_eq!(scoped.origin("title").unwrap(), "secrets");
    assert!(!scoped.has("api_key").unwrap());

    let missing_path = dir.path().join("missing.kdbx");
    let optional = Builder::new()
        .with_keepass_options(
            &missing_path,
            KeePassOptions {
                password: Some(MASTER_PASSWORD.into()),
                optional: true,
                reload_on_change: false,
                ..KeePassOptions::default()
            },
        )
        .build()
        .expect("missing optional vault is empty");

    assert!(!optional.has("title").unwrap());
}

#[test]
fn with_keepass_options_can_include_recycle_bin() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let config = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_include_recycle_bin(true),
        )
        .build()
        .expect("recycle bin included");

    assert_eq!(
        config.get::<String>("Recycle Bin.trashed").unwrap(),
        "old-secret"
    );
}

#[test]
fn with_keepass_options_supports_key_file_and_password_plus_key_file() {
    let dir = TempDir::new().expect("tempdir");
    let key_path = dir.path().join("vault.key");
    let key_bytes = [0x42_u8; 32];
    fs::write(&key_path, key_bytes).expect("write key file");

    let (db, _) = tree_database();

    let key_only_vault = dir.path().join("key-only.kdbx");
    let parsed_key = KdbxKeyFile::parse(&key_bytes).expect("valid raw 32-byte key file");
    save_vault(
        &key_only_vault,
        &db,
        KdbxCredentials::from_parts(None, vec![Box::new(parsed_key)]).unwrap(),
    );

    let config = Builder::new()
        .with_keepass_options(&key_only_vault, KeePassOptions::key_file(&key_path))
        .build()
        .expect("key-file-only vault opens");
    assert_eq!(
        config.get::<String>("group.child-group.title").unwrap(),
        "nested-secret"
    );

    let combined_vault = dir.path().join("combined.kdbx");
    let parsed_key_2 = KdbxKeyFile::parse(&key_bytes).expect("valid raw 32-byte key file");
    save_vault(
        &combined_vault,
        &db,
        KdbxCredentials::from_parts(
            Some(MASTER_PASSWORD.as_bytes()),
            vec![Box::new(parsed_key_2)],
        )
        .unwrap(),
    );

    let combined = Builder::new()
        .with_keepass_options(
            &combined_vault,
            KeePassOptions::password(MASTER_PASSWORD).with_key_file(&key_path),
        )
        .build()
        .expect("password + key file vault opens");
    assert_eq!(combined.get::<String>("api_key").unwrap(), "root-secret");
}

#[test]
fn with_keepass_options_supports_explicit_mappings() {
    let fixture = Fixture::new();

    let config = Builder::new()
        .with_keepass_options(
            fixture.path(),
            KeePassOptions::password(MASTER_PASSWORD)
                .with_name("vault")
                .with_mapping(Mapping::new(ENTRY_A, "config.token", "app.token")),
        )
        .build()
        .expect("explicit mapping through KeePassOptions loads");

    assert_eq!(config.get::<String>("app.token").unwrap(), TOKEN_A);
    assert_eq!(config.origin("app.token").unwrap(), "vault");
}

#[test]
fn missing_or_wrong_credentials_and_bad_root_group_fail_closed() {
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("tree.kdbx");
    let (db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let missing_creds = Builder::new()
        .with_keepass_options(&vault, KeePassOptions::default())
        .build()
        .expect_err("no credentials configured");
    assert_eq!(missing_creds.source_kind(), Some(SourceErrorKind::Invalid));

    let wrong_creds = Builder::new()
        .with_keepass(&vault, WRONG_PASSWORD)
        .build()
        .expect_err("wrong password");
    assert_eq!(wrong_creds.source_kind(), Some(SourceErrorKind::Invalid));

    let missing_root = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_root_group("does.not.exist"),
        )
        .build()
        .expect_err("missing root group");
    assert_eq!(missing_root.source_kind(), Some(SourceErrorKind::Invalid));

    let empty_segment = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_root_group("group..child"),
        )
        .build()
        .expect_err("empty root_group segment");
    assert_eq!(empty_segment.source_kind(), Some(SourceErrorKind::Invalid));

    let bad_include_path = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_include_path("group..child"),
        )
        .build()
        .expect_err("empty include_path segment");
    assert_eq!(
        bad_include_path.source_kind(),
        Some(SourceErrorKind::Invalid)
    );

    let empty_allowed_field = Builder::new()
        .with_keepass_options(
            &vault,
            KeePassOptions::password(MASTER_PASSWORD).with_allowed_field(""),
        )
        .build()
        .expect_err("empty allowed_field");
    assert_eq!(
        empty_allowed_field.source_kind(),
        Some(SourceErrorKind::Invalid)
    );
}

#[test]
fn duplicate_titles_and_group_collisions_are_rejected() {
    let dir = TempDir::new().expect("tempdir");

    let mut dup_entries = KeePassDatabase::default();
    dup_entries
        .root
        .add_entry(entry_with_title("dup", Some("one")));
    dup_entries
        .root
        .add_entry(entry_with_title("dup", Some("two")));
    let dup_path = dir.path().join("dup.kdbx");
    save_vault(
        &dup_path,
        &dup_entries,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let err = Builder::new()
        .with_keepass(&dup_path, MASTER_PASSWORD)
        .build()
        .expect_err("duplicate entry titles must fail");
    assert_eq!(err.source_kind(), Some(SourceErrorKind::Invalid));

    let mut collision = KeePassDatabase::default();
    collision
        .root
        .add_entry(entry_with_title("app", Some("secret")));
    collision.root.add_group(Group::new("app"));
    let collision_path = dir.path().join("collision.kdbx");
    save_vault(
        &collision_path,
        &collision,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let err = Builder::new()
        .with_keepass(&collision_path, MASTER_PASSWORD)
        .build()
        .expect_err("entry title colliding with group name must fail");
    assert_eq!(err.source_kind(), Some(SourceErrorKind::Invalid));

    let mut dup_groups = KeePassDatabase::default();
    dup_groups.root.add_group(Group::new("same"));
    dup_groups.root.add_group(Group::new("same"));
    let dup_group_path = dir.path().join("dup-groups.kdbx");
    save_vault(
        &dup_group_path,
        &dup_groups,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let err = Builder::new()
        .with_keepass(&dup_group_path, MASTER_PASSWORD)
        .build()
        .expect_err("duplicate group names must fail");
    assert_eq!(err.source_kind(), Some(SourceErrorKind::Invalid));
}

#[test]
fn debug_on_keepass_options_redacts_secrets_and_paths() {
    let options = KeePassOptions::password("super-secret-SENTINEL")
        .with_key_file("/secret/path/vault.key")
        .with_root_group("secret-group")
        .with_allowed_field("secret-allowed-field")
        .with_include_path("secret-include-prefix")
        .with_mapping(Mapping::new(ENTRY_A, "secret-field", "secret.path"));

    let debug = format!("{options:?}");
    for forbidden in [
        "super-secret-SENTINEL",
        "/secret/path/vault.key",
        "secret-group",
        "secret-allowed-field",
        "secret-include-prefix",
        "secret-field",
        "secret.path",
    ] {
        assert!(!debug.contains(forbidden), "Debug leaked {forbidden}");
    }
    assert!(debug.contains("KeePassOptions"));
}

#[cfg(feature = "reload")]
#[test]
fn with_keepass_works_with_reloadable_watcher() {
    use std::time::Duration;
    let dir = TempDir::new().expect("tempdir");
    let vault = dir.path().join("reload.kdbx");
    let (mut db, _) = tree_database();
    save_vault(
        &vault,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );

    let reload = Builder::new()
        .with_keepass(&vault, MASTER_PASSWORD)
        .build_reloadable()
        .expect("initial load succeeds");
    assert_eq!(
        reload
            .config()
            .get::<String>("group.child-group.title")
            .unwrap(),
        "nested-secret"
    );

    let sub = reload.subscribe();
    let watcher = reload
        .start_watching(Duration::from_millis(25))
        .expect("vault path is watchable");

    db.root.groups[0].groups[0].entries[0].set_field(text_field(
        "Password",
        "rotated-secret",
        true,
    ));
    let tmp = dir.path().join("reload.tmp");
    save_vault(
        &tmp,
        &db,
        KdbxCredentials::password(MASTER_PASSWORD).unwrap(),
    );
    fs::rename(&tmp, &vault).expect("atomic vault replace");

    let updated = sub
        .recv_timeout(Duration::from_secs(5))
        .expect("watcher observed replacement");
    assert_eq!(
        updated.get::<String>("group.child-group.title").unwrap(),
        "rotated-secret"
    );
    watcher.stop();
}
