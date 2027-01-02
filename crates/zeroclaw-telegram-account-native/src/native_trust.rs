//! Installation-managed TDLib trust boundary.
use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::ensure;
use std::path::Path;

/// Read-only operator diagnostics, not authorization to load native code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactReadiness {
    Ready,
    Missing,
    Unreadable,
    HashMismatch,
    Untrusted,
}

#[derive(serde::Serialize)]
pub struct NativeArtifactStatus {
    pub status: ArtifactReadiness,
    pub path: Option<String>,
}

impl NativeArtifactStatus {
    fn new(status: ArtifactReadiness, path: Option<&Path>) -> Self {
        Self {
            status,
            path: path
                .filter(|_| status != ArtifactReadiness::Ready)
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }

    fn untrusted(path: Option<&Path>) -> Self {
        Self::new(ArtifactReadiness::Untrusted, path)
    }
}

#[derive(serde::Serialize)]
pub struct NativeLibraryStatus {
    pub tdlib: NativeArtifactStatus,
    pub tgcalls: Option<NativeArtifactStatus>,
}

fn presence_status(path: &Path) -> Option<ArtifactReadiness> {
    match std::fs::metadata(path) {
        Ok(_) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(ArtifactReadiness::Missing)
        }
        Err(_) => Some(ArtifactReadiness::Unreadable),
    }
}

fn unverified_artifact(path: &Path) -> NativeArtifactStatus {
    NativeArtifactStatus::new(
        presence_status(path).unwrap_or(ArtifactReadiness::Untrusted),
        Some(path),
    )
}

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
use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use super::super::authenticated_bootstrap::digest_library;
    use super::*;
    use std::{
        collections::{HashMap, HashSet, VecDeque},
        ffi::{OsStr, OsString},
        io::Read,
        os::unix::fs::MetadataExt,
        path::{Component, PathBuf},
        process::{Command, Stdio},
    };

    const TRUST_MANIFEST: &str = "/etc/zeroclaw/tdlib-native-trust.json";
    const MAX_ARTIFACT: u64 = 512 * 1024 * 1024;
    const MAX_FILES: usize = 128;
    const MAX_OUTPUT: u64 = 2 * 1024 * 1024;

    #[derive(PartialEq, Eq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct NativeTrustPin {
        schema_version: u32,
        library: PathBuf,
        sha256: String,
        tdlib_version: String,
        tdlib_commit: String,
        service_executable: PathBuf,
        dependency_policy: String,
        bundled_dependencies: Vec<DependencyPin>,
    }
    #[derive(PartialEq, Eq, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DependencyPin {
        path: PathBuf,
        sha256: String,
    }

    pub(super) fn hex(digest: &[u8; 32]) -> String {
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }
    fn valid_digest(digest: &str) -> bool {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
    fn standard(path: &Path) -> bool {
        ["/usr/lib", "/usr/lib64", "/lib", "/lib64"]
            .iter()
            .any(|root| path.starts_with(root))
    }
    fn allowed_raw(path: &Path) -> bool {
        standard(path) || path.starts_with("/usr/local/lib/zeroclaw")
    }
    impl NativeTrustPin {
        pub(super) fn validate(&self, actual_path: &Path, actual_hash: &[u8; 32]) -> Result<()> {
            self.validate_metadata(actual_path)?;
            ensure!(
                self.sha256 == hex(actual_hash),
                "TDLib installed pin mismatch"
            );
            Ok(())
        }

        fn validate_metadata(&self, actual_path: &Path) -> Result<()> {
            ensure!(
                self.schema_version == 1
                    && self.library == actual_path
                    && valid_digest(&self.sha256)
                    && self.tdlib_version == tdlib_native::TD_VERSION
                    && self.tdlib_commit == tdlib_native::TD_COMMIT
                    && self.service_executable.is_absolute()
                    && self.dependency_policy == "linux-root-protected-system-v1",
                "TDLib installed pin mismatch"
            );
            ensure!(
                self.bundled_dependencies.len() <= MAX_FILES,
                "TDLib dependency pin exceeds bound"
            );
            let mut paths = HashSet::new();
            for dep in &self.bundled_dependencies {
                ensure!(
                    dep.path.starts_with("/usr/local/lib/zeroclaw")
                        && valid_digest(&dep.sha256)
                        && paths.insert(&dep.path),
                    "TDLib bundled dependency pin invalid"
                );
            }
            Ok(())
        }
        fn allow_dependency(
            &self,
            path: &Path,
            checked: Option<&HashMap<PathBuf, [u8; 32]>>,
        ) -> Result<()> {
            // Only the read-only diagnostic supplies hashes already checked in
            // this request. Native pre-load trust always rereads each file.
            let digest = || {
                checked
                    .and_then(|map| map.get(path))
                    .copied()
                    .map_or_else(|| bounded_digest(path), Ok)
            };
            if path == self.library {
                ensure!(
                    self.sha256 == hex(&digest()?),
                    "Loaded TDLib digest changed"
                );
                return Ok(());
            }
            if standard(path) {
                return Ok(());
            }
            let pin = self
                .bundled_dependencies
                .iter()
                .find(|entry| entry.path == path)
                .ok_or_else(|| {
                    anyhow::Error::msg("Native bundled dependency is not independently pinned")
                })?;
            ensure!(
                pin.sha256 == hex(&digest()?),
                "Native bundled dependency changed"
            );
            Ok(())
        }
        fn service_executable(&self) -> Result<PathBuf> {
            let actual = std::env::current_exe()?;
            ensure!(
                actual == self.service_executable,
                "Native service executable path changed"
            );
            protected_file(&actual)?;
            Ok(actual)
        }
    }

    fn protected_metadata(path: &Path, meta: &std::fs::Metadata) -> Result<()> {
        // POSIX ACL effective write access is covered by the group mode mask.
        // Root-owned symlinks are safe only when every traversed parent and
        // target is independently protected.
        ensure!(
            meta.uid() == 0 && (meta.file_type().is_symlink() || meta.mode() & 0o022 == 0),
            "Native loader path is not administrator protected: {}",
            path.display()
        );
        Ok(())
    }
    pub(super) fn protected_file(path: &Path) -> Result<()> {
        protected_path(path, false)
    }
    fn protected_path(path: &Path, directory: bool) -> Result<()> {
        ensure!(
            path.is_absolute() && path.canonicalize()? == path,
            "Native trust path is not canonical"
        );
        for (index, ancestor) in path.ancestors().enumerate() {
            let meta = std::fs::symlink_metadata(ancestor)?;
            protected_metadata(ancestor, &meta)?;
            ensure!(
                !meta.file_type().is_symlink()
                    && if index == 0 && !directory {
                        meta.is_file()
                    } else {
                        meta.is_dir()
                    },
                "Native trust path shape invalid"
            );
        }
        Ok(())
    }
    fn parts(path: &Path) -> Result<VecDeque<OsString>> {
        path.components()
            .map(|part| match part {
                Component::RootDir => Ok(OsString::from("/")),
                Component::ParentDir => Ok(OsString::from("..")),
                Component::CurDir => Ok(OsString::from(".")),
                Component::Normal(value) => Ok(value.to_os_string()),
                _ => anyhow::bail!("Unsupported native loader path"),
            })
            .collect()
    }
    /// Do not canonicalize and then forget the loader-visible path. Walk the
    /// raw path and each symlink target under the same root protection checks.
    pub(super) fn protected_resolution(raw: &Path) -> Result<PathBuf> {
        protected_resolution_kind(raw, false)
    }
    fn protected_resolution_kind(raw: &Path, directory: bool) -> Result<PathBuf> {
        ensure!(raw.is_absolute(), "Native loader path is relative");
        let mut queue = parts(raw)?;
        let mut path = PathBuf::from("/");
        let mut links = 0;
        protected_metadata(&path, &std::fs::symlink_metadata(&path)?)?;
        while let Some(part) = queue.pop_front() {
            if part == "/" {
                path = PathBuf::from("/");
                continue;
            }
            if part == "." {
                continue;
            }
            if part == ".." {
                path.pop();
                continue;
            }
            ensure!(
                !path.as_os_str().is_empty(),
                "Native loader path escapes root"
            );
            let entry = path.join(part);
            let meta = std::fs::symlink_metadata(&entry)?;
            protected_metadata(&entry, &meta)?;
            if meta.file_type().is_symlink() {
                links += 1;
                ensure!(links <= 40, "Native loader symlink loop");
                let mut target = parts(&std::fs::read_link(&entry)?)?;
                target.append(&mut queue);
                queue = target;
            } else {
                ensure!(
                    queue.is_empty() || meta.is_dir(),
                    "Native loader ancestor is not a directory"
                );
                path = entry;
            }
        }
        protected_path(&path, directory)?;
        ensure!(
            raw.canonicalize()? == path,
            "Native loader resolution changed"
        );
        Ok(path)
    }
    pub(super) fn bounded_digest(path: &Path) -> Result<[u8; 32]> {
        protected_file(path)?;
        ensure!(
            std::fs::metadata(path)?.len() <= MAX_ARTIFACT,
            "Native artifact exceeds size bound"
        );
        digest_library(path)
    }
    pub(super) fn validate_process_status(status: &str) -> Result<()> {
        let field = |name: &str| -> Result<&str> {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
                .ok_or_else(|| anyhow::Error::msg("Native process protection status absent"))
        };
        let uids: Vec<u32> = field("Uid:")?
            .split_whitespace()
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?;
        ensure!(
            uids.len() == 4 && uids[0] != 0 && uids.iter().all(|uid| *uid == uids[0]),
            "Native automatic trust requires an unprivileged service identity"
        );
        for cap in ["CapInh:", "CapPrm:", "CapEff:", "CapAmb:"] {
            ensure!(
                u64::from_str_radix(field(cap)?, 16)? == 0,
                "Native service capabilities are not empty"
            );
        }
        ensure!(
            field("NoNewPrivs:")? == "1",
            "Native service requires NoNewPrivileges"
        );
        Ok(())
    }
    pub(super) fn loader_overrides_present<K: AsRef<OsStr>, V: AsRef<OsStr>>(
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
            .any(|key| name.as_ref() == OsStr::new(key))
                && !value.as_ref().is_empty()
        })
    }
    // A dynamically linked inspection helper would use the loader cache
    // before we have checked its entries. Bootstrap with the administrator-
    // protected statically linked glibc helper only (ELF64 little endian).
    fn static_elf(path: &Path) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        let mut file = std::fs::File::open(path)?;
        let mut header = [0u8; 64];
        file.read_exact(&mut header)?;
        ensure!(
            &header[..6] == b"\x7fELF\x02\x01",
            "Unsupported loader bootstrap ELF"
        );
        let offset = u64::from_le_bytes(header[32..40].try_into()?);
        let entry_size = u16::from_le_bytes(header[54..56].try_into()?);
        let count = u16::from_le_bytes(header[56..58].try_into()?);
        ensure!(
            entry_size == 56 && count > 0 && count <= 128,
            "Unsupported bootstrap program headers"
        );
        file.seek(SeekFrom::Start(offset))?;
        for _ in 0..count {
            let mut ph = [0u8; 56];
            file.read_exact(&mut ph)?;
            ensure!(
                u32::from_le_bytes(ph[..4].try_into()?) != 3,
                "Bootstrap helper has PT_INTERP"
            );
        }
        Ok(())
    }
    fn static_tool(tool: &str, arguments: &[&OsStr], bootstrap: bool) -> Result<String> {
        let executable = protected_resolution(Path::new(tool))?;
        if bootstrap {
            static_elf(&executable)?;
        }
        let mut child = Command::new(executable)
            .args(arguments)
            .env_clear()
            .env("LC_ALL", "C")
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pipe = child
            .stdout
            .take()
            .ok_or_else(|| anyhow::Error::msg("Native inspection pipe unavailable"))?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe
                .take(MAX_OUTPUT + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = tx.send(result);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let output = rx.recv_timeout(std::time::Duration::from_secs(5));
        if output.as_ref().map_or(true, |result| {
            result
                .as_ref()
                .map_or(true, |bytes| bytes.len() as u64 > MAX_OUTPUT)
        }) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            anyhow::bail!("Native inspection output unavailable or exceeds bound");
        }
        let bytes = output??;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Native static inspection failed");
                break;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("Native inspection timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = reader.join();
        Ok(String::from_utf8(bytes)?)
    }
    fn verify_current_executable(path: &Path) -> Result<()> {
        let dynamic = static_tool(
            "/usr/bin/readelf",
            &[OsStr::new("-dW"), path.as_os_str()],
            false,
        )?;
        ensure!(
            ![
                "(RPATH)",
                "(RUNPATH)",
                "(AUDIT)",
                "(DEPAUDIT)",
                "(FILTER)",
                "(AUXILIARY)"
            ]
            .iter()
            .any(|tag| dynamic.contains(tag)),
            "Native object has unsupported loader directives"
        );
        Ok(())
    }
    fn present(path: &Path) -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
    pub(super) fn verify_default_loader_directories() -> Result<()> {
        let architecture = match std::env::consts::ARCH {
            "x86_64" => "x86_64-linux-gnu",
            "aarch64" => "aarch64-linux-gnu",
            _ => anyhow::bail!("Unsupported native loader architecture"),
        };
        for base in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
            for raw in [PathBuf::from(base), PathBuf::from(base).join(architecture)] {
                if !present(&raw)? {
                    continue;
                }
                let directory = protected_resolution_kind(&raw, true)?;
                ensure!(
                    standard(&directory),
                    "Native loader default directory escaped system paths"
                );
                let hwcaps = directory.join("glibc-hwcaps");
                if present(&hwcaps)? {
                    let hwcaps = protected_resolution_kind(&hwcaps, true)?;
                    ensure!(
                        standard(&hwcaps),
                        "Native hwcaps directory escaped system paths"
                    );
                    for (index, entry) in std::fs::read_dir(&hwcaps)?.enumerate() {
                        ensure!(index < 64, "Native hwcaps directories exceed bound");
                        let directory = protected_resolution_kind(&entry?.path(), true)?;
                        ensure!(
                            standard(&directory),
                            "Native hwcaps directory escaped system paths"
                        );
                    }
                }
            }
        }
        Ok(())
    }
    fn verify_loader_cache(
        pin: &NativeTrustPin,
        checked: Option<&HashMap<PathBuf, [u8; 32]>>,
    ) -> Result<()> {
        protected_file(Path::new("/etc/ld.so.cache"))?;
        let helper = if Path::new("/usr/sbin/ldconfig.real").exists() {
            "/usr/sbin/ldconfig.real"
        } else {
            "/usr/sbin/ldconfig"
        };
        let output = static_tool(helper, &[OsStr::new("-p")], true)?;
        for line in output.lines() {
            if let Some((left, right)) = line.split_once(" => ") {
                ensure!(
                    !left.trim().is_empty() && !right.trim().is_empty(),
                    "Native loader cache invalid"
                );
                let raw = PathBuf::from(right.trim());
                ensure!(allowed_raw(&raw), "Untrusted loader cache entry");
                let canonical = protected_resolution(&raw)?;
                pin.allow_dependency(&canonical, checked)?;
            }
        }
        Ok(())
    }
    fn verify_mapped_objects(
        pin: &NativeTrustPin,
        executable: &Path,
        checked: Option<&HashMap<PathBuf, [u8; 32]>>,
    ) -> Result<HashSet<PathBuf>> {
        let mut maps = String::new();
        std::fs::File::open("/proc/self/maps")?
            .take(MAX_OUTPUT + 1)
            .read_to_string(&mut maps)?;
        ensure!(
            maps.len() <= MAX_OUTPUT as usize,
            "Native mapped objects exceed bound"
        );
        let mut objects = HashSet::new();
        for line in maps.lines() {
            let mut fields = line.split_whitespace();
            let _address = fields.next();
            let perms = fields.next().unwrap_or("");
            if !perms.contains('x') {
                continue;
            }
            let mapped_inode = fields.nth(2).and_then(|value| value.parse::<u64>().ok());
            let mapped = fields.collect::<Vec<_>>().join(" ");
            if mapped.is_empty() || mapped.starts_with('[') {
                continue;
            }
            let raw = Path::new(&mapped);
            ensure!(
                !mapped.ends_with(" (deleted)"),
                "Native mapped object changed; restart service"
            );
            if raw == executable {
                continue;
            }
            ensure!(
                allowed_raw(raw),
                "Native mapped object is outside trusted system/install directories"
            );
            let path = protected_resolution(raw)?;
            // A readiness diagnostic must not present a replacement file as the
            // daemon's currently mapped shim. Pre-load checking is unchanged.
            if checked.is_some_and(|hashes| hashes.contains_key(&path)) {
                ensure!(
                    mapped_inode == Some(std::fs::metadata(&path)?.ino()),
                    "Native mapped object changed; restart service"
                );
            }
            pin.allow_dependency(&path, checked)?;
            objects.insert(path);
            ensure!(
                objects.len() <= MAX_FILES,
                "Native mapped objects exceed bound"
            );
        }
        Ok(objects)
    }
    fn read_pin() -> Result<NativeTrustPin> {
        let manifest = Path::new(TRUST_MANIFEST);
        protected_file(manifest)?;
        ensure!(
            std::fs::metadata(manifest)?.len() <= 65536,
            "Native trust manifest exceeds bound"
        );
        Ok(serde_json::from_slice(&std::fs::read(manifest)?)?)
    }
    pub(super) fn declared_digest(library: &Path) -> Result<[u8; 32]> {
        let pin = read_pin()?;
        ensure!(
            pin.library == library,
            "Native configured library differs from installation pin"
        );
        let digest = bounded_digest(library)?;
        pin.validate(library, &digest)?;
        Ok(digest)
    }
    fn verify_process_context() -> Result<()> {
        validate_process_status(&std::fs::read_to_string("/proc/self/status")?)?;
        ensure!(
            !loader_overrides_present(std::env::vars_os()),
            "Native loader overrides configured"
        );
        let preload = Path::new("/etc/ld.so.preload");
        if preload.exists() {
            protected_file(preload)?;
            ensure!(
                std::fs::read_to_string(preload)?.trim().is_empty(),
                "Native system preload configured"
            );
        }
        Ok(())
    }
    fn verify_loader_context(
        pin: &NativeTrustPin,
        checked: Option<&HashMap<PathBuf, [u8; 32]>>,
    ) -> Result<HashSet<PathBuf>> {
        let executable = pin.service_executable()?;
        verify_default_loader_directories()?;
        verify_loader_cache(pin, checked)?;
        // The administrator installer checks the exact TDLib and bundled
        // closure. System package updates are inside the admin trust boundary.
        // Recheck the actual current daemon's own loader directives, because
        // upgrading the executable should not require Telegram re-enrollment.
        verify_current_executable(&executable)?;
        verify_mapped_objects(pin, &executable, checked)
    }

    pub(super) fn verify_linux_installation(library: &Path) -> Result<[u8; 32]> {
        verify_process_context()?;
        let pin = read_pin()?;
        ensure!(
            pin.library == library,
            "Native configured library differs from installation pin"
        );
        let digest = bounded_digest(library)?;
        pin.validate(library, &digest)?;
        verify_loader_context(&pin, None)?;
        Ok(digest)
    }

    // An independently administrator-declared path is the only file we hash
    // here. Never read arbitrary paths supplied by an account configuration.
    pub(super) fn inspect_artifact(
        path: &Path,
        expected: &str,
        checked: &mut HashMap<PathBuf, [u8; 32]>,
    ) -> NativeArtifactStatus {
        if let Some(status) = presence_status(path) {
            return NativeArtifactStatus::new(status, Some(path));
        }
        let result = checked
            .get(path)
            .copied()
            .map_or_else(|| bounded_digest(path), Ok);
        let status = match result {
            Ok(digest) => {
                checked.insert(path.to_owned(), digest);
                if hex(&digest) == expected {
                    ArtifactReadiness::Ready
                } else {
                    ArtifactReadiness::HashMismatch
                }
            }
            Err(error) => match error.downcast_ref::<std::io::Error>() {
                Some(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    ArtifactReadiness::Missing
                }
                Some(_) => ArtifactReadiness::Unreadable,
                None => ArtifactReadiness::Untrusted,
            },
        };
        NativeArtifactStatus::new(status, Some(path))
    }

    pub(super) fn diagnose_linux_installation(library: &Path) -> NativeLibraryStatus {
        let mut report = NativeLibraryStatus {
            tdlib: unverified_artifact(library),
            tgcalls: cfg!(feature = "native-calls").then(|| NativeArtifactStatus::untrusted(None)),
        };
        let Ok(pin) = read_pin() else { return report };
        if pin.validate_metadata(&pin.library).is_err() {
            return report;
        }
        let mut checked = HashMap::new();
        if pin.library == library {
            report.tdlib = inspect_artifact(library, &pin.sha256, &mut checked);
        }
        // The shim is linked at process startup, not chosen via an account
        // field. Use its exact protected, independently pinned path, and
        // confirm that it is the object actually mapped by this daemon.
        let mut shim_path = None;
        if report.tgcalls.is_some() {
            let mut candidates = pin.bundled_dependencies.iter().filter(|entry| {
                entry.path.file_name() == Some(OsStr::new("libtgcalls_native_shim.so"))
            });
            if let Some(entry) = candidates.next() {
                if candidates.next().is_none() {
                    shim_path = Some(entry.path.as_path());
                    report.tgcalls =
                        Some(inspect_artifact(&entry.path, &entry.sha256, &mut checked));
                }
            }
        }

        if report.tdlib.status != ArtifactReadiness::Ready
            && !report
                .tgcalls
                .as_ref()
                .is_some_and(|shim| shim.status == ArtifactReadiness::Ready)
        {
            return report;
        }
        let loader =
            verify_process_context().and_then(|()| verify_loader_context(&pin, Some(&checked)));
        // An administrator could have replaced the (small, protected) pin
        // during the blocking probe. Never report Ready for a superseded pin.
        let pin_current = read_pin().is_ok_and(|current| current == pin);
        if report.tdlib.status == ArtifactReadiness::Ready && (loader.is_err() || !pin_current) {
            report.tdlib = NativeArtifactStatus::untrusted(Some(library));
        }
        if let Some(shim) = &mut report.tgcalls {
            if shim.status == ArtifactReadiness::Ready
                && (!pin_current
                    || !loader
                        .as_ref()
                        .is_ok_and(|mapped| shim_path.is_some_and(|path| mapped.contains(path))))
            {
                *shim = NativeArtifactStatus::untrusted(shim_path);
            }
        }
        report
    }
}

pub(super) fn verify_declared_trust(library: &Path) -> Result<[u8; 32]> {
    #[cfg(target_os = "linux")]
    {
        linux::declared_digest(library).map_err(|_| NativeInstallationTrustRequired.into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = library;
        Err(NativeInstallationTrustRequired.into())
    }
}

pub(super) fn diagnose_installed_trust(library: &Path) -> NativeLibraryStatus {
    #[cfg(target_os = "linux")]
    {
        linux::diagnose_linux_installation(library)
    }
    #[cfg(not(target_os = "linux"))]
    {
        NativeLibraryStatus {
            tdlib: unverified_artifact(library),
            tgcalls: cfg!(feature = "native-calls").then(|| NativeArtifactStatus::untrusted(None)),
        }
    }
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
            "service_executable":"/usr/local/bin/zeroclaw",
            "dependency_policy":"linux-root-protected-system-v1",
            "bundled_dependencies":[{"path":"/usr/local/lib/zeroclaw/tgcalls/libtgcalls_native_shim.so","sha256":"b".repeat(64)}]
        })
    }

    #[test]
    fn artifact_diagnostic_distinguishes_real_file_hash_and_path_failures() {
        use std::collections::HashMap;
        let path = Path::new("/usr/bin/true").canonicalize().unwrap();
        let digest = bounded_digest(&path).unwrap();
        let mut checked = HashMap::new();
        let ready = inspect_artifact(&path, &hex(&digest), &mut checked);
        assert_eq!(ready.status, ArtifactReadiness::Ready);
        assert_eq!(ready.path, None);
        assert_eq!(
            serde_json::to_value(&ready).unwrap(),
            serde_json::json!({"status":"ready","path":null})
        );
        assert_eq!(checked.get(&path), Some(&digest));
        let mismatch = inspect_artifact(&path, &"0".repeat(64), &mut checked);
        assert_eq!(mismatch.status, ArtifactReadiness::HashMismatch);
        assert_eq!(mismatch.path.as_deref(), path.to_str());
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent");
        assert_eq!(
            inspect_artifact(&absent, &"0".repeat(64), &mut checked).status,
            ArtifactReadiness::Missing
        );
        let untrusted = dir.path().join("untrusted");
        std::fs::write(&untrusted, b"fixture").unwrap();
        assert_eq!(
            inspect_artifact(&untrusted, &"0".repeat(64), &mut checked).status,
            ArtifactReadiness::Untrusted
        );
        assert!(!checked.contains_key(&untrusted));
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
            (
                "bundled_dependencies",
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
        assert!(protected_resolution(&link).is_err());
        let protected = Path::new("/lib/x86_64-linux-gnu/libc.so.6");
        if protected.exists() {
            assert_eq!(
                protected_resolution(protected).unwrap(),
                protected.canonicalize().unwrap()
            );
        }
    }

    #[test]
    fn standard_linux_loader_directories_resolve_through_root_managed_aliases() {
        if ["x86_64", "aarch64"].contains(&std::env::consts::ARCH) {
            verify_default_loader_directories().unwrap();
        }
    }

    #[test]
    fn automatic_trust_rejects_privileged_or_unsafe_loader_context() {
        let safe = "Uid:	1001	1001	1001	1001
CapInh:	0000000000000000
CapPrm:	0000000000000000
CapEff:	0000000000000000
CapAmb:	0000000000000000
NoNewPrivs:	1
";
        validate_process_status(safe).unwrap();
        assert!(validate_process_status(&safe.replace("1001", "0")).is_err());
        assert!(
            validate_process_status(&safe.replace("1001\t1001\t1001\t1001", "1001\t1001\t0\t1001"))
                .is_err()
        );
        assert!(
            validate_process_status(&safe.replace("1001\t1001\t1001\t1001", "1001\t1001\t1001\t0"))
                .is_err()
        );
        assert!(
            validate_process_status(&safe.replace("0000000000000000", "0000000000000001")).is_err()
        );
        for name in ["CapInh", "CapPrm", "CapEff", "CapAmb"] {
            assert!(
                validate_process_status(&safe.replace(
                    &format!("{name}:\t0000000000000000"),
                    &format!("{name}:\t0000000000000001")
                ))
                .is_err()
            );
        }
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
