//! Each optional provider feature adds only its own parser/expander crates.

use std::process::Command;

const OPTIONAL_DEPS: [&str; 10] = [
    "neotales-dotenv",
    "neotales-env",
    "serde_json",
    "json5",
    "jsonc-parser",
    "toml",
    "saphyr",
    "saphyr-parser",
    "winnow",
    "tempfile",
];

fn cargo_tree_for_feature(target_dir: &std::path::Path, feature: Option<&str>) -> String {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .parent()
        .expect("the crate directory is inside the workspace root");

    let mut command = Command::new(env!("CARGO"));
    command
        .args([
            "tree",
            "-p",
            "neotales-config",
            "--no-default-features",
            "--prefix",
            "none",
            "--edges",
            "normal",
        ])
        .current_dir(workspace)
        .env("CARGO_TARGET_DIR", target_dir);

    if let Some(feature) = feature {
        command.args(["--features", feature]);
    }

    let output = command.output().expect("cargo tree runs");
    assert!(
        output.status.success(),
        "cargo tree failed for feature {feature:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("cargo tree prints UTF-8")
}

fn has_crate(graph: &str, name: &str) -> bool {
    graph
        .lines()
        .any(|line| line.split_whitespace().next() == Some(name))
}

#[test]
fn each_provider_feature_compiles_only_its_own_dependencies() {
    let target = tempfile::tempdir().expect("a temporary target directory");

    let cases: [(Option<&str>, &[&str]); 11] = [
        (None, &[]),
        (Some("args"), &[]),
        (Some("environment"), &[]),
        (Some("ini"), &[]),
        (Some("reload"), &[]),
        (Some("json"), &["serde_json"]),
        (Some("json5"), &["json5"]),
        (Some("jsonc"), &["jsonc-parser"]),
        (Some("toml"), &["toml", "winnow"]),
        (Some("yaml"), &["saphyr", "saphyr-parser"]),
        (Some("dotenv"), &["neotales-dotenv", "neotales-env"]),
    ];

    for (feature, expected) in cases {
        let graph = cargo_tree_for_feature(target.path(), feature);
        assert!(
            has_crate(&graph, "serde"),
            "serde missing for feature {feature:?}:\n{graph}"
        );

        for crate_name in expected {
            assert!(
                has_crate(&graph, crate_name),
                "expected {crate_name} for feature {feature:?}:\n{graph}"
            );
        }

        for optional in OPTIONAL_DEPS {
            if !expected.contains(&optional) {
                assert!(
                    !has_crate(&graph, optional),
                    "unexpected {optional} for feature {feature:?}:\n{graph}"
                );
            }
        }
    }
}
