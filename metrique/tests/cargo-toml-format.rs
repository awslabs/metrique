use rstest::rstest;
use std::fs;
use std::path::PathBuf;

// The full version, patch included: `rust-version = "1.91"` would mean 1.91.0, and the
// MSRV-aware resolver would then avoid dependency versions that need 1.91.1.
const MSRV: &'static str = "1.91.1";

#[rstest]
/// Test that the Cargo.tomls do not have issues that make `cargo publish` hard
fn test_cargo_toml_format(
    // .. since workspace root is parent of package root
    // Use targeted globs instead of ../** to avoid walking into target/,
    // where transient rustc files cause flaky compile errors.
    #[files("../Cargo.toml")]
    #[files("../metrique*/**/Cargo.toml")]
    toml_path: PathBuf,
) {
    let content = fs::read_to_string(&toml_path)
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", toml_path.display(), e));

    let toml = toml::from_str::<toml::Value>(&content)
        .unwrap_or_else(|e| panic!("Failed to parse {}: {}", toml_path.display(), e));

    if let Some(deps) = toml.get("dependencies").and_then(|d| d.as_table()) {
        for (name, value) in deps {
            if name.starts_with("metrique") {
                let dep_table = value.as_table().unwrap_or_else(|| {
                    panic!(
                        "metrique dependency '{}' in {} must be a table",
                        name,
                        toml_path.display()
                    )
                });
                // workspace = true inherits path and version from [workspace.dependencies]
                if !dep_table.contains_key("workspace") {
                    assert!(
                        dep_table.contains_key("path"),
                        "metrique dependency '{}' in {} must have 'path' or 'workspace' property",
                        name,
                        toml_path.display()
                    );
                    assert!(
                        dep_table.contains_key("version"),
                        "metrique dependency '{}' in {} must have a 'version' or 'workspace' property to allow publishing",
                        name,
                        toml_path.display()
                    );
                }
            }
        }
    }

    if let Some(deps) = toml.get("dev-dependencies").and_then(|d| d.as_table()) {
        for (name, value) in deps {
            if name.starts_with("metrique") {
                let dep_table = value.as_table().unwrap_or_else(|| {
                    panic!(
                        "metrique dependency '{}' in {} must be a table",
                        name,
                        toml_path.display()
                    )
                });
                // workspace = true inherits path from [workspace.dependencies]
                if !dep_table.contains_key("workspace") {
                    assert!(
                        dep_table.contains_key("path"),
                        "metrique dependency '{}' in {} must have 'path' or 'workspace' property",
                        name,
                        toml_path.display()
                    );
                    assert!(
                        !dep_table.contains_key("version"),
                        "metrique dependency '{}' in {} must not use the 'version' property to prevent chicken-and-egg problems",
                        name,
                        toml_path.display()
                    );
                }
            }
        }
    }

    // Check that there is a consistent package.rust-version amongst all packages since proper
    // MSRV support requires it.
    let package = toml.get("package").and_then(|p| p.as_table());
    let workspace = toml.get("workspace").and_then(|p| p.as_table());

    if package.is_none() && workspace.is_none() {
        panic!(
            "{} is neither a package nor a workspace?",
            toml_path.display()
        );
    }

    if let Some(package) = package {
        let rust_version = package
            .get("rust-version")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| panic!("Missing package.rust-version in {}", toml_path.display()));

        assert_eq!(
            rust_version,
            MSRV,
            "package.rust-version in {} must equal MSRV ({})",
            toml_path.display(),
            MSRV
        );
    }

    // Check that each package has docs.rs metadata
    if package.is_some() {
        let metadata = toml
            .get("package")
            .and_then(|p| p.get("metadata"))
            .and_then(|m| m.get("docs"))
            .and_then(|d| d.get("rs"))
            .and_then(|r| r.as_table())
            .unwrap_or_else(|| {
                panic!(
                    "Missing [package.metadata.docs.rs] section in {}",
                    toml_path.display()
                )
            });

        // Crates with mutually exclusive features (metrics-rs-024 / metrics-rs-025) can't use
        // `all-features`, so they list their features explicitly instead.
        assert!(
            metadata.contains_key("all-features") || metadata.contains_key("features"),
            "[package.metadata.docs.rs] in {} must have an 'all-features' or 'features' key",
            toml_path.display()
        );

        assert!(
            metadata.contains_key("rustdoc-args"),
            "[package.metadata.docs.rs] in {} must have 'rustdoc-args' key",
            toml_path.display()
        );

        // Check for -Zrustdoc-scrape-examples in cargo-args
        let cargo_args = metadata
            .get("cargo-args")
            .and_then(|a| a.as_array())
            .unwrap_or_else(|| {
                panic!(
                    "[package.metadata.docs.rs] in {} must have 'cargo-args' array with '-Zrustdoc-scrape-examples'",
                    toml_path.display()
                )
            });

        let has_scrape_examples = cargo_args.iter().any(|arg| {
            arg.as_str()
                .map(|s| s == "-Zrustdoc-scrape-examples")
                .unwrap_or(false)
        });

        assert!(
            has_scrape_examples,
            "[package.metadata.docs.rs] cargo-args in {} must include '-Zrustdoc-scrape-examples'",
            toml_path.display()
        );
    }
}

#[rstest]
/// Check that the UI tests run on the MSRV
fn test_msrv_ui(
    // .. since workspace root is parent of package root
    #[files("../metrique/tests/ui.rs")] rs_path: PathBuf,
) {
    let msrv_string = format!("stable({MSRV})");
    let file = std::fs::read_to_string(rs_path).unwrap();
    assert!(
        file.contains("rustversion"),
        "ui.rs does not contain rustversion, this test needs to be updated to the new mechanism"
    );
    for line in file.lines() {
        if line.contains("rustversion") {
            assert!(
                line.contains(&msrv_string),
                "version {} does not contain msrv {}",
                line,
                msrv_string
            );
        }
    }
}

#[rstest]
/// Check that the CI workflow tests on the MSRV
fn test_ci_yml(
    // .. since workspace root is parent of package root
    #[files("../Cargo.toml")] base_path: PathBuf,
) {
    let rs_path = base_path.parent().unwrap().join(".github/workflows/ci.yml");
    let msrv_string = format!("- \"{MSRV}\" # Current MSRV");
    let file = std::fs::read_to_string(rs_path).unwrap();
    assert!(file.contains(&msrv_string), "ci.yml must run at the msrv");
}

/// Verify that the globs in test_cargo_toml_format cover every workspace member.
/// Catches drift if a crate is added that doesn't match the `metrique*` pattern.
#[test]
fn test_cargo_toml_glob_covers_all_members() {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let workspace_toml = fs::read_to_string(workspace_root.join("Cargo.toml")).unwrap();
    let workspace: toml::Value = toml::from_str(&workspace_toml).unwrap();

    let members = workspace["workspace"]["members"]
        .as_array()
        .expect("workspace.members must be an array");

    for member in members {
        let name = member.as_str().unwrap();
        assert!(
            name.starts_with("metrique"),
            "workspace member '{}' does not match the metrique* glob in test_cargo_toml_format; \
             update the #[files] pattern to cover it",
            name
        );
    }
}
