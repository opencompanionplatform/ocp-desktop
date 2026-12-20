//! State-file publication only: same-directory replacement without an unlink gap.
//! No token, lease, heartbeat or snapshot authority is generated here.
use godot::prelude::*;
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
const MAX_BYTES: usize = 4 * 1024 * 1024;

fn replace_state(directory: &Path) -> io::Result<()> {
    if !directory.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "absolute snapshot directory required",
        ));
    }
    // Both paths are on the same volume. In particular, do not use Godot's
    // Windows remove-then-MoveFileW implementation or copy into the live file.
    fs::rename(
        directory.join("state.json.tmp"),
        directory.join("state.json"),
    )
}

fn publish(directory: &Path, payload: &str, attempts: usize) -> io::Result<()> {
    if !directory.is_absolute() || payload.is_empty() || payload.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid snapshot",
        ));
    }
    {
        let mut file = fs::File::create(directory.join("state.json.tmp"))?;
        file.write_all(payload.as_bytes())?;
        file.flush()?;
    }
    // Retry only the completed temporary file, not the live snapshot.
    for attempt in 0..attempts.clamp(1, 5) {
        match replace_state(directory) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let retry =
                    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 1224));
                if !retry || attempt + 1 >= attempts.clamp(1, 5) {
                    return Err(error);
                }
                thread::sleep(Duration::from_millis(10 * (attempt as u64 + 1)));
            }
        }
    }
    unreachable!()
}

#[derive(Default)]
struct State {
    pending: Option<String>,
    closing: bool,
    last_error: i64,
    last_ms: f64,
    written: i64,
    coalesced: i64,
    failures: i64,
}

struct DiskWorker {
    shared: Arc<(Mutex<State>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl DiskWorker {
    fn start(directory: PathBuf) -> io::Result<Self> {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid snapshot directory",
            ));
        }
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("ocp-snapshot-disk".into())
            .spawn(move || {
                let (lock, wake) = &*worker_shared;
                loop {
                    let (pending, closing) = {
                        let state = lock.lock().unwrap();
                        let mut state = wake
                            .wait_while(state, |s| s.pending.is_none() && !s.closing)
                            .unwrap();
                        (state.pending.take(), state.closing)
                    };
                    if let Some(payload) = pending {
                        let started = Instant::now();
                        let result = publish(&directory, &payload, 5);
                        let mut state = lock.lock().unwrap();
                        state.last_ms = started.elapsed().as_secs_f64() * 1000.0;
                        match result {
                            Ok(()) => {
                                state.written += 1;
                                state.last_error = 0;
                            }
                            Err(error) => {
                                state.failures += 1;
                                state.last_error = i64::from(error.raw_os_error().unwrap_or(-1));
                            }
                        }
                    }
                    if closing {
                        return;
                    }
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(handle),
        })
    }

    fn submit(&self, payload: String) -> bool {
        if payload.is_empty() || payload.len() > MAX_BYTES {
            return false;
        }
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        if state.closing {
            return false;
        }
        if state.pending.replace(payload).is_some() {
            state.coalesced += 1;
        }
        wake.notify_one();
        true
    }

    fn stop(&mut self) {
        let (lock, wake) = &*self.shared;
        {
            let mut state = lock.lock().unwrap();
            state.closing = true;
            wake.notify_one();
        }
        if let Some(handle) = self.thread.take() {
            if handle.join().is_err() {
                // Never report a panicked worker as a successful publication.
                if let Ok(mut state) = lock.lock() {
                    state.last_error = -1;
                    state.failures += 1;
                }
            }
        }
    }
}

impl Drop for DiskWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(GodotClass)]
#[class(init, base=RefCounted)]
struct OcpSnapshotFilePublisher {
    worker: Option<DiskWorker>,
}

#[godot_api]
impl OcpSnapshotFilePublisher {
    // All GDExtension entry points are owner-thread-only. The native worker
    // owns ordinary Rust strings and paths, never Godot objects or bindings.
    #[func]
    fn start_worker(&mut self, directory: GString) -> bool {
        if self.worker.is_some() {
            return false;
        }
        self.worker = DiskWorker::start(PathBuf::from(directory.to_string())).ok();
        self.worker.is_some()
    }

    #[func]
    fn submit(&self, payload: GString) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|w| w.submit(payload.to_string()))
    }

    #[func]
    fn stop_worker(&mut self) {
        if let Some(worker) = self.worker.as_mut() {
            worker.stop();
        }
    }

    #[func]
    fn worker_status(&self) -> Dictionary<Variant, Variant> {
        let mut out = Dictionary::new();
        if let Some(worker) = self.worker.as_ref() {
            let state = worker.shared.0.lock().unwrap();
            out.set(
                "last_error",
                if state.last_error == 0 { 0_i64 } else { 1_i64 },
            );
            out.set("os_error", state.last_error);
            out.set("last_io_ms", state.last_ms);
            out.set("written", state.written);
            out.set("coalesced", state.coalesced);
            out.set("failures", state.failures);
        }
        out
    }

    /// Owner-only legacy/terminal path; caller joins the worker first.
    #[func]
    fn publish_sync(&self, directory: GString, payload: GString, attempts: i64) -> i64 {
        if self.worker.is_some() {
            return -1;
        }
        match publish(
            Path::new(&directory.to_string()),
            &payload.to_string(),
            attempts.clamp(1, 5) as usize,
        ) {
            Ok(()) => 0,
            Err(error) => i64::from(error.raw_os_error().unwrap_or(-1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[test]
    fn replacement_keeps_complete_state_visible_to_concurrent_reader() {
        let dir = std::env::temp_dir().join(format!("ocp-state-replace-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        let destination = dir.join("state.json");
        let temporary = dir.join("state.json.tmp");
        let a = vec![b'a'; 8192];
        let b = vec![b'b'; 8192];
        fs::write(&destination, &a).unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::clone(&done);
        let reader_path = destination.clone();
        let reader_a = a.clone();
        let reader_b = b.clone();
        let reader = std::thread::spawn(move || {
            let mut reads = 0;
            while !reader_done.load(Ordering::Acquire) {
                let bytes = fs::read(&reader_path).expect("live state must not disappear");
                assert!(bytes == reader_a || bytes == reader_b);
                reads += 1;
            }
            reads
        });
        for index in 0..200 {
            fs::write(&temporary, if index % 2 == 0 { &b } else { &a }).unwrap();
            // A reader holding the destination can delay replacement on Windows.
            // Retrying does not require removing the last good state.
            let mut result = replace_state(&dir);
            for _ in 0..20 {
                if result.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
                result = replace_state(&dir);
            }
            if let Err(error) = result {
                done.store(true, Ordering::Release);
                let _ = reader.join();
                let _ = fs::remove_dir_all(&dir);
                panic!("replacement failed: {error}");
            }
        }
        done.store(true, Ordering::Release);
        let reads = reader.join().unwrap();
        assert!(reads > 0);
        assert_eq!(fs::read(&destination).unwrap(), a);
        assert!(!temporary.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn worker_drains_latest_generation_before_terminal_publish() {
        let dir = std::env::temp_dir().join(format!("ocp-state-drain-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        let mut worker = DiskWorker::start(dir.clone()).unwrap();
        for sequence in 0..100 {
            assert!(worker.submit(format!(r#"{{"sequence":{sequence}}}"#)));
        }
        assert!(!worker.submit("x".repeat(MAX_BYTES + 1)));
        worker.stop();
        assert!(!worker.submit("late".into()));
        {
            let status = worker.shared.0.lock().unwrap();
            assert!(status.written > 0);
            assert_eq!(status.last_error, 0);
            assert_eq!(status.failures, 0);
        }
        assert_eq!(
            fs::read_to_string(dir.join("state.json")).unwrap(),
            r#"{"sequence":99}"#
        );
        publish(&dir, r#"{"status":"unavailable"}"#, 5).unwrap();
        drop(worker);
        assert_eq!(
            fs::read_to_string(dir.join("state.json")).unwrap(),
            r#"{"status":"unavailable"}"#
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_replacement_does_not_delete_last_good_state() {
        let dir = std::env::temp_dir().join(format!("ocp-state-failure-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        let destination = dir.join("state.json");
        fs::write(&destination, b"old").unwrap();
        assert!(replace_state(&dir).is_err()); // no temporary file
        assert_eq!(fs::read(&destination).unwrap(), b"old");
        fs::write(dir.join("state.json.tmp"), b"new").unwrap();
        replace_state(&dir).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn destination_lock_failure_preserves_state_then_recovers() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("ocp-state-lock-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&dir).unwrap();
        let destination = dir.join("state.json");
        fs::write(&destination, b"old").unwrap();
        fs::write(dir.join("state.json.tmp"), b"new").unwrap();
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&destination)
            .unwrap();
        assert!(replace_state(&dir).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"old");
        drop(guard);
        replace_state(&dir).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        fs::remove_dir_all(&dir).unwrap();
    }
}
