//! Optional per-target diagnostic retention. The same serialized log row
//! feeds this sink and ordinary persistence; no event or payload is generated
//! here. This is a best-effort archive, not an execution journal.

use std::collections::HashMap;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{ambient_authority, fs::Dir};
use parking_lot::{Condvar, Mutex};
use serde_json::{Value, json};

const ROW_BYTES: usize = 16 * 1024;
const QUEUE_ROWS: usize = 128;
const FOOTER_BYTES: u64 = 1024;
const ROUTE_FIELD: &str = "archive_route_id";

type Projector = dyn Fn(&Value) -> Option<Value> + Send + Sync;

#[derive(Default)]
struct Counters {
    dropped: AtomicU64,
    interrupted: AtomicU64,
    terminal: AtomicBool,
}

#[derive(Default)]
struct Completion {
    done: Mutex<bool>,
    changed: Condvar,
}

struct Target {
    tx: Mutex<Option<SyncSender<Vec<u8>>>>,
    key: PathBuf,
    max_bytes: u64,
    counters: Arc<Counters>,
    completion: Arc<Completion>,
    leases: AtomicUsize,
}

struct RouteState {
    target: Arc<Target>,
    projector: Box<Projector>,
    active: Mutex<bool>,
}

type Routes = HashMap<String, Weak<RouteState>>;
type Targets = HashMap<PathBuf, Weak<Target>>;

fn routes() -> &'static Mutex<Routes> {
    static ROUTES: OnceLock<Mutex<Routes>> = OnceLock::new();
    ROUTES.get_or_init(Mutex::default)
}

fn targets() -> &'static Mutex<Targets> {
    static TARGETS: OnceLock<Mutex<Targets>> = OnceLock::new();
    TARGETS.get_or_init(Mutex::default)
}

/// Keep the shared private file writer alive across consecutive scopes.
pub struct ArchiveWriter {
    target: Arc<Target>,
    closed: bool,
}

impl ArchiveWriter {
    /// Open or share the existing exclusive writer of a private archive file.
    pub fn open(path: &Path, max_bytes: u64) -> Result<Self> {
        ensure!(
            max_bytes >= FOOTER_BYTES * 2,
            "archive byte limit too small"
        );
        let (dir, name, key) = private_parent(path)?;
        let target = {
            let mut registry = targets().lock();
            registry.retain(|_, target| target.strong_count() > 0);
            let target = if let Some(existing) = registry.get(&key).and_then(Weak::upgrade) {
                ensure!(
                    existing.max_bytes == max_bytes,
                    "archive limit differs from the active writer"
                );
                existing
            } else {
                let mut file = open_file(&dir, &name, true)?;
                crate::temp_guard::try_lock_file(&file).map_err(|error| {
                    anyhow::anyhow!("archive file already owned or lock unavailable: {error}")
                })?;
                ensure!(
                    !archive_saturated(&mut file)?,
                    "diagnostic archive byte limit reached"
                );
                let (tx, rx) = mpsc::sync_channel(QUEUE_ROWS);
                let counters = Arc::new(Counters::default());
                let completion = Arc::new(Completion::default());
                let worker_counters = Arc::clone(&counters);
                let worker_completion = Arc::clone(&completion);
                thread::Builder::new()
                    .name("zeroclaw-diagnostic-archive".into())
                    .spawn(move || {
                        write_archive(file, rx, max_bytes, &worker_counters);
                        *worker_completion.done.lock() = true;
                        worker_completion.changed.notify_all();
                    })?;
                let target = Arc::new(Target {
                    tx: Mutex::new(Some(tx)),
                    key: key.clone(),
                    max_bytes,
                    counters,
                    completion,
                    leases: AtomicUsize::new(0),
                });
                registry.insert(key, Arc::downgrade(&target));
                target
            };
            target.leases.fetch_add(1, Ordering::AcqRel);
            target
        };
        Ok(Self {
            target,
            closed: false,
        })
    }

    /// Each scope gets its own projection and opaque route. Retiring it does
    /// not close the writer while the enclosing run owns this lease.
    pub fn route(
        &self,
        projector: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
    ) -> ArchiveRoute {
        let target = Arc::clone(&self.target);
        {
            let _registry = targets().lock();
            target.leases.fetch_add(1, Ordering::AcqRel);
        }
        ArchiveRoute::new(target, projector)
    }

    pub fn finish(mut self, terminal: bool) -> ArchiveDrain {
        self.closed = true;
        release_target(&self.target, terminal)
    }
}

impl Drop for ArchiveWriter {
    fn drop(&mut self) {
        if !self.closed {
            release_target(&self.target, false);
        }
    }
}

fn release_target(target: &Target, terminal: bool) -> ArchiveDrain {
    if terminal {
        target.counters.terminal.store(true, Ordering::Release);
    }
    let mut registry = targets().lock();
    let last = target.leases.fetch_sub(1, Ordering::AcqRel) == 1;
    if last {
        registry.remove(&target.key);
        target.tx.lock().take();
    }
    ArchiveDrain {
        completion: Arc::clone(&target.completion),
        last,
    }
}

/// Own a diagnostic scope. Closing the lease retires the route immediately;
/// a spawned child retaining an old span cannot append through it afterward.
pub struct ArchiveRoute {
    id: String,
    state: Arc<RouteState>,
}

impl ArchiveRoute {
    /// Convenience for a single scope that does not need a longer writer lease.
    pub fn open(
        path: &Path,
        max_bytes: u64,
        projector: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
    ) -> Result<Self> {
        Ok(ArchiveWriter::open(path, max_bytes)?.route(projector))
    }

    fn new(
        target: Arc<Target>,
        projector: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static,
    ) -> Self {
        let id = uuid::Uuid::new_v4().to_string();
        let state = Arc::new(RouteState {
            target,
            projector: Box::new(projector),
            active: Mutex::new(true),
        });
        routes().lock().insert(id.clone(), Arc::downgrade(&state));
        Self { id, state }
    }

    /// Opaque route identity for the caller's existing tracing scope.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Normal closure of a route; terminal is a caller observation only.
    /// The returned drain can be waited on outside the async runtime.
    pub fn finish(self, terminal: bool) -> ArchiveDrain {
        self.close(terminal, false).unwrap_or_else(|| ArchiveDrain {
            completion: Arc::clone(&self.state.target.completion),
            last: false,
        })
    }

    fn close(&self, terminal: bool, interrupted: bool) -> Option<ArchiveDrain> {
        let mut active = self.state.active.lock();
        if !*active {
            return None;
        }
        *active = false;
        routes().lock().remove(&self.id);
        let target = &self.state.target;
        if interrupted {
            target.counters.interrupted.fetch_add(1, Ordering::Relaxed);
        }
        Some(release_target(target, terminal))
    }
}

impl Drop for ArchiveRoute {
    fn drop(&mut self) {
        let _ = self.close(false, true);
    }
}

/// Drain acknowledgement is about the worker lifetime, not completeness of
/// the diagnostic events. The file's footer carries loss/incomplete status.
pub struct ArchiveDrain {
    completion: Arc<Completion>,
    last: bool,
}

impl ArchiveDrain {
    pub fn wait(&self, limit: Duration) -> bool {
        if !self.last {
            return true;
        }
        let deadline = Instant::now() + limit;
        let mut done = self.completion.done.lock();
        while !*done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            self.completion.changed.wait_for(&mut done, remaining);
        }
        *done
    }
}

struct LimitedRow(Vec<u8>);

impl Write for LimitedRow {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > ROW_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("diagnostic archive row too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Fan out exactly one normalized frame. No file I/O or queue wait here.
pub(crate) fn offer(value: &Value) {
    let Some(id) = value
        .get("attributes")
        .and_then(|attrs| attrs.get(ROUTE_FIELD))
        .and_then(Value::as_str)
    else {
        return;
    };
    let Some(route) = routes().lock().get(id).and_then(Weak::upgrade) else {
        return;
    };
    let target = &route.target;
    let Some(projected) = (route.projector)(value) else {
        target.counters.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let mut row = LimitedRow(Vec::new());
    if serde_json::to_writer(&mut row, &projected).is_err() || row.write_all(b"\n").is_err() {
        target.counters.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let active = route.active.lock();
    if *active
        && target
            .tx
            .lock()
            .as_ref()
            .is_none_or(|tx| tx.try_send(row.0).is_err())
    {
        target.counters.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

fn private_parent(path: &Path) -> Result<(Dir, PathBuf, PathBuf)> {
    let parent = path.parent().context("archive parent missing")?;
    let name = path.file_name().context("archive name missing")?;
    let parent_meta = fs::symlink_metadata(parent)?;
    ensure!(
        parent_meta.is_dir() && !parent_meta.file_type().is_symlink(),
        "archive parent is not a real directory"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            parent_meta.permissions().mode() & 0o077 == 0,
            "archive parent is not private"
        );
    }
    let parent = parent.canonicalize()?;
    let top = Dir::open_ambient_dir(
        parent.parent().context("archive parent root missing")?,
        ambient_authority(),
    )?;
    let dir = top.open_dir_nofollow(parent.file_name().context("archive parent name missing")?)?;
    Ok((dir, PathBuf::from(name), parent.join(name)))
}

fn open_file(dir: &Dir, name: &Path, create: bool) -> Result<File> {
    match dir.symlink_metadata(name) {
        Ok(meta) => ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "archive target is not a regular file"
        ),
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .append(true)
        .create(create)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = dir.open_with(name, &options)?.into_std();
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "archive target is not a regular file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "archive file is not private"
        );
    }
    Ok(file)
}

/// Remove a regular private archive only when its file has no writer. The
/// caller must have established its own retention policy before calling this.
pub fn remove_if_closed(path: &Path) -> Result<bool> {
    let (dir, name, _) = private_parent(path)?;
    let file = open_file(&dir, &name, false)?;
    match crate::temp_guard::try_lock_file(&file) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let opened = file.metadata()?;
                let named = fs::symlink_metadata(path)?;
                ensure!(
                    named.is_file() && opened.dev() == named.dev() && opened.ino() == named.ino(),
                    "archive file changed before removal"
                );
            }
            dir.remove_file(&name)?;
            Ok(true)
        }
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn append(file: &mut File, length: &mut u64, limit: u64, row: &[u8]) -> Result<bool> {
    let size = u64::try_from(row.len()).context("archive row length")?;
    if size > limit.saturating_sub(*length) {
        return Ok(false);
    }
    match crate::writer::write_row_bytes(file, row)? {
        crate::writer::Appended::Whole => {
            *length += size;
            Ok(true)
        }
        crate::writer::Appended::WithoutNewline(error) => Err(error.into()),
    }
}

fn marker(file: &mut File, length: &mut u64, limit: u64, value: Value) -> Result<bool> {
    let mut row = serde_json::to_vec(&value)?;
    row.push(b'\n');
    append(file, length, limit, &row)
}

// The terminal saturation marker reserves space permanently, so later
// attempts cannot turn a complete earlier footer into a misleading archive.
fn archive_saturated(file: &mut File) -> Result<bool> {
    let length = file.metadata()?.len();
    if length == 0 {
        return Ok(false);
    }
    let count = usize::try_from(length.min(FOOTER_BYTES))?;
    file.seek(SeekFrom::End(-i64::try_from(count)?))?;
    let mut tail = vec![0; count];
    file.read_exact(&mut tail)?;
    let Some(tail) = tail.strip_suffix(b"\n") else {
        return Ok(false);
    };
    let row = tail
        .rsplit(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    Ok(serde_json::from_slice::<Value>(row)
        .is_ok_and(|value| value["archive_status"] == "archive_saturated"))
}

fn write_archive(mut file: File, rx: mpsc::Receiver<Vec<u8>>, max_bytes: u64, counters: &Counters) {
    if let Err(error) = write_archive_inner(&mut file, rx, max_bytes, counters) {
        // Do not emit through the capture layer: the archive may be the
        // failing sink. A segment without its footer is explicitly incomplete.
        eprintln!("diagnostic archive write failed: {error}");
    }
}

fn write_archive_inner(
    file: &mut File,
    rx: mpsc::Receiver<Vec<u8>>,
    max_bytes: u64,
    counters: &Counters,
) -> Result<()> {
    let mut length = file.metadata()?.len();
    let normal_footer_limit = max_bytes.saturating_sub(FOOTER_BYTES);
    let data_limit = normal_footer_limit.saturating_sub(FOOTER_BYTES);
    let mut partial_tail = false;
    if length > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            partial_tail = true;
            ensure!(
                append(file, &mut length, normal_footer_limit, b"\n")?,
                "archive partial tail reaches cap"
            );
        }
    }
    let segment_id = uuid::Uuid::new_v4().to_string();
    let started = marker(
        file,
        &mut length,
        data_limit,
        json!({
            "archive_status":"segment_started","segment_id":segment_id,"previous_partial_tail":partial_tail,
        }),
    )?;
    let mut saturated = !started;
    for row in rx {
        if saturated || !append(file, &mut length, data_limit, &row)? {
            saturated = true;
            counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
    let dropped = counters.dropped.load(Ordering::Acquire);
    let interrupted = counters.interrupted.load(Ordering::Acquire);
    let footer = json!({
        "archive_status":if saturated { "archive_saturated" } else { "segment_closed" },
        "segment_id":segment_id,"dropped":dropped,
        "interrupted_routes":interrupted,
        "terminal_observed":counters.terminal.load(Ordering::Acquire),
        "complete":!saturated && !partial_tail && dropped == 0 && interrupted == 0,
    });
    ensure!(
        marker(
            file,
            &mut length,
            if saturated {
                max_bytes
            } else {
                normal_footer_limit
            },
            footer
        )?,
        "archive footer exceeds reserved space"
    );
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn private_tempdir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
    tmp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(route: &ArchiveRoute, body: &str) {
        offer(&json!({"attributes":{"archive_route_id":route.id()},"message":body}));
    }

    #[test]
    fn saturated_archive_cannot_hide_later_attempts_behind_a_complete_footer() {
        let tmp = private_tempdir();
        let path = tmp.path().join("run.jsonl");
        let first = ArchiveRoute::open(&path, 4096, |value| Some(value.clone())).unwrap();
        event(&first, "first");
        assert!(first.finish(false).wait(Duration::from_secs(5)));

        let next = ArchiveRoute::open(&path, 4096, |value| Some(value.clone())).unwrap();
        event(&next, &"x".repeat(3000));
        assert!(next.finish(false).wait(Duration::from_secs(5)));
        let bytes = fs::read(&path).unwrap();
        let rows = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(
            rows.iter()
                .any(|row| row["archive_status"] == "segment_closed" && row["complete"] == true)
        );
        let last = rows.last().unwrap();
        assert_eq!(last["archive_status"], "archive_saturated");
        assert_eq!(last["complete"], false);
        assert_eq!(last["dropped"], 1);
        assert!(bytes.len() <= 4096);
        assert!(ArchiveRoute::open(&path, 4096, |value| Some(value.clone())).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn retiring_last_route_closes_writer_even_if_an_old_offer_holds_its_state() {
        let tmp = private_tempdir();
        let path = tmp.path().join("run.jsonl");
        let first = ArchiveRoute::open(&path, 8192, |value| Some(value.clone())).unwrap();
        let shared = ArchiveRoute::open(&path, 8192, |value| Some(value.clone())).unwrap();
        let held = Arc::clone(&first.state);
        event(&first, "first");
        assert!(first.finish(false).wait(Duration::from_secs(5)));
        event(&shared, "second");
        assert!(shared.finish(true).wait(Duration::from_secs(5)));
        assert!(!*held.active.lock());
        let reopened = ArchiveRoute::open(&path, 8192, |value| Some(value.clone())).unwrap();
        event(&reopened, "third");
        assert!(reopened.finish(true).wait(Duration::from_secs(5)));
        let rows = fs::read_to_string(path).unwrap();
        for body in ["first", "second", "third"] {
            assert_eq!(rows.matches(&format!("\"message\":\"{body}\"")).count(), 1);
        }
    }
}
