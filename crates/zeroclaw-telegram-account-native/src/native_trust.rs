//! Installation-managed TDLib trust boundary.
use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::ensure;
use std::path::Path;

#[derive(Debug)]
pub struct NativeInstallationTrustRequired;
impl std::fmt::Display for NativeInstallationTrustRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TDLib installation is not independently trusted")
    }
}
impl std::error::Error for NativeInstallationTrustRequired {}

/// Automatic web trust is only available where an OS administrator has
/// installed the independently obtained pin and protected the loader.
pub(super) fn verify_installed_trust(library: &Path) -> Result<[u8; 32]> {
    #[cfg(target_os = "linux")]
    {
        verify_linux_installation(library).map_err(|_| NativeInstallationTrustRequired.into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = library;
        Err(NativeInstallationTrustRequired.into())
    }
}

#[cfg(target_os = "linux")]
const TRUST_MANIFEST: &str = "/etc/zeroclaw/tdlib-native-trust.json";

#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeTrustPin {
    schema_version: u32,
    library: std::path::PathBuf,
    sha256: String,
    tdlib_version: String,
    tdlib_commit: String,
    dependency_policy: String,
    loader_cache_sha256: String,
    dependencies: Vec<DependencyPin>,
}

#[cfg(target_os = "linux")]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DependencyPin {
    path: std::path::PathBuf,
    sha256: String,
}

#[cfg(target_os = "linux")]
fn hex(digest: &[u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(target_os = "linux")]
fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(target_os = "linux")]
impl NativeTrustPin {
    fn validate(&self, actual_path: &Path, actual_hash: &[u8; 32]) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && self.library == actual_path
                && self.sha256 == hex(actual_hash)
                && self.tdlib_version == tdlib_native::TD_VERSION
                && self.tdlib_commit == tdlib_native::TD_COMMIT
                && self.dependency_policy == "linux-root-protected-system-no-rpath-v1"
                && valid_digest(&self.loader_cache_sha256),
            "TDLib installed pin mismatch"
        );
        ensure!(
            !self.dependencies.is_empty() && self.dependencies.len() <= 128,
            "TDLib dependency pin missing"
        );
        let mut paths = std::collections::HashSet::new();
        for dep in &self.dependencies {
            ensure!(
                ["/usr/lib", "/lib", "/lib64"]
                    .iter()
                    .any(|root| dep.path.starts_with(root))
                    && valid_digest(&dep.sha256)
                    && paths.insert(&dep.path),
                "TDLib dependency pin invalid"
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn protected_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    ensure!(
        path.is_absolute() && path.canonicalize()? == path,
        "TDLib trust path is not canonical"
    );
    for (index, ancestor) in path.ancestors().enumerate() {
        let meta = std::fs::symlink_metadata(ancestor)?;
        // Root-owned files and directories only. Group mode bits also express
        // the POSIX ACL mask: no effective write access outside the owner.
        ensure!(
            meta.uid() == 0 && meta.mode() & 0o022 == 0 && !meta.file_type().is_symlink(),
            "TDLib trust path not administrator protected"
        );
        ensure!(
            if index == 0 {
                meta.is_file()
            } else {
                meta.is_dir()
            },
            "TDLib trust file path invalid"
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_process_status(status: &str) -> Result<()> {
    let field = |name: &str| -> Result<&str> {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
            .ok_or_else(|| anyhow::Error::msg("TDLib process protection status absent"))
    };
    let uid: u32 = field("Uid:")?
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow::Error::msg("TDLib effective UID absent"))?
        .parse()?;
    ensure!(
        uid != 0
            && u64::from_str_radix(field("CapPrm:")?, 16)? == 0
            && u64::from_str_radix(field("CapEff:")?, 16)? == 0
            && field("NoNewPrivs:")? == "1",
        "TDLib automatic trust needs an unprivileged protected service"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn loader_overrides_present<K: AsRef<std::ffi::OsStr>, V: AsRef<std::ffi::OsStr>>(
    vars: impl IntoIterator<Item = (K, V)>,
) -> bool {
    vars.into_iter().any(|(name, value)| {
        [
            "LD_LIBRARY_PATH",
            "LD_PRELOAD",
            "LD_AUDIT",
            "LD_ORIGIN_PATH",
        ]
        .iter()
        .any(|key| name.as_ref() == std::ffi::OsStr::new(key))
            && !value.as_ref().is_empty()
    })
}

#[cfg(target_os = "linux")]
fn verify_linux_installation(library: &Path) -> Result<[u8; 32]> {
    use super::authenticated_bootstrap::digest_library;
    validate_process_status(&std::fs::read_to_string("/proc/self/status")?)?;
    ensure!(
        !loader_overrides_present(std::env::vars_os()),
        "TDLib loader overrides configured"
    );
    let preload = Path::new("/etc/ld.so.preload");
    if preload.exists() {
        protected_file(preload)?;
        ensure!(
            std::fs::read_to_string(preload)?.trim().is_empty(),
            "TDLib system preload configured"
        );
    }
    protected_file(&std::env::current_exe()?)?;
    let loader_cache = Path::new("/etc/ld.so.cache");
    protected_file(loader_cache)?;
    let manifest = Path::new(TRUST_MANIFEST);
    protected_file(manifest)?;
    ensure!(
        std::fs::metadata(manifest)?.len() <= 65536,
        "TDLib trust manifest too large"
    );
    let pin: NativeTrustPin = serde_json::from_slice(&std::fs::read(manifest)?)?;
    protected_file(library)?;
    let digest = digest_library(library)?;
    pin.validate(library, &digest)?;
    ensure!(
        pin.loader_cache_sha256 == hex(&digest_library(loader_cache)?),
        "TDLib system loader cache changed"
    );
    for dependency in pin.dependencies {
        protected_file(&dependency.path)?;
        ensure!(
            dependency.sha256 == hex(&digest_library(&dependency.path)?),
            "TDLib dependency changed"
        );
    }
    Ok(digest)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture() -> serde_json::Value {
        serde_json::json!({
            "schema_version":1,
            "library":"/usr/local/lib/zeroclaw/tdlib/libtdjson.so",
            "sha256":"a".repeat(64),
            "tdlib_version":tdlib_native::TD_VERSION,
            "tdlib_commit":tdlib_native::TD_COMMIT,
            "dependency_policy":"linux-root-protected-system-no-rpath-v1",
            "loader_cache_sha256":"c".repeat(64),
            "dependencies":[{"path":"/usr/lib/x86_64-linux-gnu/libc.so.6","sha256":"b".repeat(64)}]
        })
    }

    #[test]
    fn pin_binds_exact_path_sha_wrapper_and_dependency_policy() {
        let path = Path::new("/usr/local/lib/zeroclaw/tdlib/libtdjson.so");
        let pin: NativeTrustPin = serde_json::from_value(fixture()).unwrap();
        pin.validate(path, &[0xaa; 32]).unwrap();
        assert!(pin.validate(path, &[0xbb; 32]).is_err());
        assert!(
            pin.validate(Path::new("/usr/local/lib/other.so"), &[0xaa; 32])
                .is_err()
        );
        for (field, value) in [
            ("tdlib_commit", serde_json::json!("wrong")),
            ("dependency_policy", serde_json::json!("untrusted")),
            ("dependencies", serde_json::json!([])),
            (
                "dependencies",
                serde_json::json!([{"path":"/tmp/evil.so", "sha256":"b".repeat(64)}]),
            ),
        ] {
            let mut malformed = fixture();
            malformed[field] = value;
            let pin: NativeTrustPin = serde_json::from_value(malformed).unwrap();
            assert!(pin.validate(path, &[0xaa; 32]).is_err());
        }
    }

    #[test]
    fn writable_ancestor_and_symlink_are_not_trusted_even_for_readonly_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("libtdjson.so");
        std::fs::write(&binary, b"fixture").unwrap();
        use std::os::unix::fs::{PermissionsExt, symlink};
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(protected_file(&binary).is_err());
        let link = dir.path().join("linked");
        symlink(&binary, &link).unwrap();
        assert!(protected_file(&link).is_err());
    }

    #[test]
    fn automatic_trust_rejects_privileged_or_unsafe_loader_context() {
        let safe = "Uid:	1001	1001	1001	1001
CapPrm:	0000000000000000
CapEff:	0000000000000000
NoNewPrivs:	1
";
        validate_process_status(safe).unwrap();
        assert!(validate_process_status(&safe.replace("1001", "0")).is_err());
        assert!(
            validate_process_status(&safe.replace("0000000000000000", "0000000000000001")).is_err()
        );
        assert!(validate_process_status(&safe.replace("NoNewPrivs:	1", "NoNewPrivs:	0")).is_err());
        assert!(validate_process_status("Uid:	1001").is_err());
        assert!(loader_overrides_present([(
            "LD_PRELOAD",
            "/tmp/malicious.so"
        )]));
        assert!(loader_overrides_present([("LD_LIBRARY_PATH", "/tmp")]));
        assert!(loader_overrides_present([("LD_AUDIT", "/tmp/audit.so")]));
        assert!(!loader_overrides_present([("LD_LIBRARY_PATH", "")]));
    }
}
