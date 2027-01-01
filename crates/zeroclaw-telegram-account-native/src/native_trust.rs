//! Installation-managed TDLib trust boundary.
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
