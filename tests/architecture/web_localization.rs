//! The source-checkout gateway must rebuild embedded web assets after edits
//! to the Fluent catalogs even when no TypeScript source has changed.

use std::{fs, path::Path, process::Command};

#[test]
fn gateway_build_script_tracks_fluent_inputs_before_early_return() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = tempfile::tempdir().expect("isolated dashboard build fixture");
    let manifest_dir = fixture.path().join("crates/zeroclaw-gateway");
    let web_dir = fixture.path().join("web");
    fs::create_dir_all(&manifest_dir).unwrap();
    fs::create_dir_all(web_dir.join("locales/en")).unwrap();
    fs::create_dir_all(web_dir.join("scripts")).unwrap();
    fs::write(web_dir.join("package.json"), "{}").unwrap();
    fs::write(web_dir.join("package-lock.json"), "{}").unwrap();
    fs::write(web_dir.join("locales/en/web.ftl"), "web-a = Hello\n").unwrap();
    fs::write(web_dir.join("scripts/generate-i18n.mjs"), "").unwrap();

    // Run the real build script in a clean source checkout fixture. No
    // generated API client exists, so it returns before invoking npm.
    let executable = fixture
        .path()
        .join(format!("build-script{}", std::env::consts::EXE_SUFFIX));
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let compiled = Command::new(rustc)
        .arg(root.join("crates/zeroclaw-gateway/build.rs"))
        .arg("--edition=2024")
        .arg("-o")
        .arg(&executable)
        .output()
        .expect("compile gateway build script");
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    let output = Command::new(executable)
        .env("CARGO_MANIFEST_DIR", &manifest_dir)
        .env_remove("CARGO_FEATURE_EMBEDDED_WEB")
        .output()
        .expect("execute gateway build script");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let directives = String::from_utf8(output.stdout).unwrap();
    for input in ["locales", "scripts/generate-i18n.mjs", "package-lock.json"] {
        let expected = format!("cargo:rerun-if-changed={}", web_dir.join(input).display());
        assert!(
            directives.lines().any(|line| line == expected),
            "missing {expected}:\n{directives}"
        );
    }
}
