//! A plain dated log in the app's data folder: every command with where it
//! came from, sync link events, and errors. After a show there is a record
//! of what was sent when.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

struct Log {
    dir: PathBuf,
    day: String,
    file: Option<std::fs::File>,
}

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();
const KEEP_DAYS: u64 = 21;

pub fn init(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    // Old logs go; a show machine must not fill its disk.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|age| age.as_secs() > KEEP_DAYS * 86_400)
                .unwrap_or(false);
            if old && e.file_name().to_string_lossy().ends_with(".log") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = LOG.set(Mutex::new(Log { dir, day: String::new(), file: None }));
}

pub fn dir() -> Option<PathBuf> {
    LOG.get().map(|l| l.lock().unwrap_or_else(|e| e.into_inner()).dir.clone())
}

pub fn line(tag: &str, text: &str) {
    let Some(log) = LOG.get() else { return };
    let now = chrono::Local::now();
    let day = now.format("%Y-%m-%d").to_string();
    let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
    if log.day != day || log.file.is_none() {
        let path = log.dir.join(format!("avplayback-{day}.log"));
        log.file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
        log.day = day;
    }
    let text: String = text.chars().take(600).collect();
    if let Some(f) = log.file.as_mut() {
        // One write per line, so two copies of the app sharing a log folder
        // cannot interleave inside a line.
        let line = format!("{} [{tag}] {text}\n", now.format("%H:%M:%S%.3f"));
        let _ = f.write_all(line.as_bytes());
    }
}
