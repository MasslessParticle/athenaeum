//! This fork runs beside the normal Athenaeum on one computer, so everything the OS keys by the app's identity (data
//! folder, cache, credentials, installer) must be the fork's own, and the same in every place that carries it. The sweep
//! also catches a carrier that a merge from upstream adds. `docs/fork.md`.

use std::path::{Path, PathBuf};

use athenaeum_core::paths::{APP_DATA_DIR_NAME_DEV, APP_DATA_DIR_NAME_RELEASE};

const UPSTREAM: &str = "com.vsharifov.athenaeum";

/// Files that name upstream's identifier on purpose.
const NAMES_UPSTREAM: [&str; 6] = [
    // Reads the normal Athenaeum's catalog, never writes there.
    "scripts/dev-db-refresh.mjs",
    "scripts/dev-db-refresh.test.mjs",
    "crates/athenaeum-core/tests/fork_identity.rs",
    // Lab tests: a path on the upstream author's machine.
    "crates/athenaeum-core/tests/blind_gate.rs",
    "crates/athenaeum-core/tests/blind_index_solve.rs",
    "crates/athenaeum-core/tests/fallback_blind_scale.rs",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn every_carrier_names_the_fork() {
    let conf: serde_json::Value = serde_json::from_str(&read("crates/athenaeum-tauri/tauri.conf.json")).expect("tauri.conf.json parses");
    let identifier = conf["identifier"].as_str().expect("identifier");
    assert!(!identifier.starts_with("com.vsharifov"), "{identifier}");
    assert_eq!(APP_DATA_DIR_NAME_RELEASE, identifier);
    assert_eq!(APP_DATA_DIR_NAME_DEV, format!("{identifier}.dev"));
    assert_eq!(athenaeum_core::account::token_store::KEYRING_SERVICE, identifier);

    let quoted = [format!("\"{identifier}\""), format!("\"{identifier}.dev\"")];
    for rel in ["crates/athenaeum-mcp/src/paths.rs", "crates/log-mcp/src/query.rs"] {
        let text = read(rel);
        assert!(quoted.iter().all(|q| text.contains(q)), "{rel} does not name both of the fork's folders");
    }
    let one = [
        ("crates/athenaeum-core/examples/relay_check.rs", quoted[0].clone()),
        ("crates/athenaeum-tauri/scripts/uninstall-linux.sh", format!("APP_ID={}", quoted[0])),
        ("crates/athenaeum-tauri/scripts/uninstall-macos.sh", format!("APP_ID={}", quoted[0])),
        ("scripts/dev-db-refresh.mjs", format!("TARGET_IDENT = '{identifier}.dev'")),
    ];
    for (rel, needle) in one {
        assert!(read(rel).contains(&needle), "{rel} does not contain {needle}");
    }
}

/// Installers derive the install folder, the uninstall entry and the MSI upgrade code from the product name, and the
/// NSIS installer closes every running program that has the main binary's file name.
#[test]
fn installers_do_not_meet_the_normal_app() {
    let conf: serde_json::Value = serde_json::from_str(&read("crates/athenaeum-tauri/tauri.conf.json")).expect("tauri.conf.json parses");
    assert_eq!(conf["productName"], "Athenaeum Fork");
    assert_eq!(conf["app"]["windows"][0]["title"], "Athenaeum Fork");
    assert_eq!(conf["mainBinaryName"], "athenaeum-fork");
    assert!(conf["bundle"]["windows"]["wix"]["upgradeCode"].is_null(), "an explicit upgrade code would be upstream's");
    assert_eq!(conf["bundle"]["createUpdaterArtifacts"], false);
    for (rel, path) in [
        ("crates/athenaeum-tauri/scripts/uninstall-linux.sh", "APP_NAME=\"athenaeum-fork\""),
        ("crates/athenaeum-tauri/scripts/uninstall-macos.sh", "APP_PATH=\"/Applications/Athenaeum Fork.app\""),
    ] {
        assert!(read(rel).contains(path), "{rel} would remove the normal app");
    }
}

fn sweep(dir: &Path, root: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            sweep(&path, root, found);
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if !["rs", "json", "toml", "sh", "mjs", "js", "ts", "tsx", "py", "plist", "ps1"].contains(&ext) {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        if String::from_utf8_lossy(&bytes).contains(UPSTREAM) {
            found.push(path.strip_prefix(root).expect("under the root").to_string_lossy().replace('\\', "/"));
        }
    }
}

#[test]
fn nothing_else_names_the_normal_apps_folder() {
    let root = root();
    let mut found = Vec::new();
    for dir in ["crates", "scripts", "src"] {
        sweep(&root.join(dir), &root, &mut found);
    }
    found.retain(|f| !NAMES_UPSTREAM.contains(&f.as_str()));
    assert!(found.is_empty(), "these name the normal Athenaeum's identifier: {found:?}");
}
