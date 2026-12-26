//! Background folder monitoring. Native Windows notifications coalesce bursts of
//! changes; periodic fallback is used for filesystems that cannot be watched.
use crate::library::{LibraryEntry, scan_directory};
use egui::Context;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_millis(200);
const FALLBACK_INTERVAL: Duration = Duration::from_secs(1);
const WAIT_OBJECT_0: u32 = 0;
const WAIT_TIMEOUT: u32 = 258;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn FindFirstChangeNotificationW(path: *const u16, subtree: i32, filter: u32) -> *mut c_void;
    fn FindNextChangeNotification(handle: *mut c_void) -> i32;
    fn FindCloseChangeNotification(handle: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
}

struct Notification(*mut c_void);

impl Notification {
    fn new(folder: &Path) -> Option<Self> {
        let path: Vec<u16> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
        // File/dir names, size, and last-write time changes.
        let handle = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, 0x1 | 0x2 | 0x8 | 0x10) };
        (!handle.is_null() && handle as isize != -1).then(|| Self(handle))
    }

    fn wait(&self) -> u32 {
        unsafe { WaitForSingleObject(self.0, 250) }
    }

    fn rearm(&self) -> bool {
        unsafe { FindNextChangeNotification(self.0) != 0 }
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        unsafe { FindCloseChangeNotification(self.0); }
    }
}

/// Order independent comparison; read_dir doesn't promise a stable order.
fn snapshot(mut entries: Vec<LibraryEntry>) -> Vec<LibraryEntry> {
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    entries
}

pub struct FolderWatcher {
    stop: mpsc::Sender<()>,
    receiver: mpsc::Receiver<Vec<LibraryEntry>>,
}

impl FolderWatcher {
    pub fn start(folder: PathBuf, initial: Vec<LibraryEntry>, ctx: Context) -> Option<Self> {
        let (stop, cancel) = mpsc::channel();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new().name("duck-folder-watch".into()).spawn(move || {
            let mut previous = snapshot(initial);
            let mut notification = Notification::new(&folder);
            let mut first = true;
            loop {
                if cancel.try_recv().is_ok() { break; }
                if !first {
                    if let Some(watch) = notification.as_ref() {
                        match watch.wait() {
                            WAIT_TIMEOUT => continue,
                            WAIT_OBJECT_0 => {
                                if !watch.rearm() { notification = None; }
                                // Coalesce bursts (e.g. moving many files together).
                                if cancel.recv_timeout(DEBOUNCE).is_ok() { break; }
                            }
                            _ => { notification = None; }
                        }
                    } else {
                        if cancel.recv_timeout(FALLBACK_INTERVAL).is_ok() { break; }
                        notification = Notification::new(&folder);
                    }
                }
                first = false;
                let Ok(entries) = scan_directory(&folder) else {
                    // Network/unavailable folders may return later. Keep the last
                    // successful snapshot and retry without blocking the UI.
                    notification = None;
                    continue;
                };
                let current = snapshot(entries);
                if current != previous {
                    previous = current.clone();
                    if sender.send(current).is_err() { break; }
                    ctx.request_repaint();
                }
            }
        }).ok()?;
        Some(Self { stop, receiver })
    }

    pub fn poll(&self) -> Option<Vec<LibraryEntry>> {
        self.receiver.try_iter().last()
    }
}

impl Drop for FolderWatcher {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::MediaKind;

    fn entry(name: &str, size: u64) -> LibraryEntry {
        LibraryEntry { path: PathBuf::from(name), name: name.to_owned(), size, modified: None, kind: MediaKind::Image }
    }

    #[test]
    fn snapshot_ignores_enumeration_order_but_detects_edits() {
        assert_eq!(snapshot(vec![entry("a.jpg", 1), entry("b.jpg", 2)]), snapshot(vec![entry("b.jpg", 2), entry("a.jpg", 1)]));
        assert_ne!(snapshot(vec![entry("a.jpg", 1)]), snapshot(vec![entry("a.jpg", 2)]));
        assert_ne!(snapshot(vec![entry("a.jpg", 1)]), snapshot(vec![entry("renamed.jpg", 1)]));
    }

    #[test]
    fn watcher_observes_create_rename_and_delete() {
        use std::{fs, time::Instant};
        let folder = std::env::temp_dir().join(format!("duck-watch-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&folder).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _cleanup = Cleanup(folder.clone());
        let watcher = FolderWatcher::start(folder.clone(), vec![], Context::default()).unwrap();
        let wait = |expected: &[&str]| {
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end {
                if let Some(entries) = watcher.poll() {
                    if entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>() == expected { return; }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("folder watcher did not deliver {expected:?}");
        };
        let old = folder.join("before.png");
        let new = folder.join("after.png");
        fs::write(&old, b"synthetic").unwrap();
        wait(&["before.png"]);
        fs::rename(&old, &new).unwrap();
        wait(&["after.png"]);
        fs::remove_file(&new).unwrap();
        wait(&[]);
    }
}
