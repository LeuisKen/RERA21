//! Optional host-shell hooks (safe Rust) for platforms without desktop crates
//! such as `arboard` or `rfd` (e.g. iOS).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
#[cfg(target_os = "android")]
use std::sync::atomic::{AtomicBool, Ordering};

// Hosts that only supply surface events retain surface-based playback.
#[cfg(target_os = "android")]
static ANDROID_RESUMED: AtomicBool = AtomicBool::new(true);

/// Publish Activity pause/resume independently of the native window lifetime.
#[cfg(target_os = "android")]
pub fn set_android_resumed(resumed: bool) {
    ANDROID_RESUMED.store(resumed, Ordering::Release);
}

#[cfg(target_os = "android")]
pub(crate) fn android_resumed() -> bool {
    ANDROID_RESUMED.load(Ordering::Acquire)
}

type ClipboardReader = fn() -> Option<String>;
type FilePicker = fn(bool, bool);

static CLIPBOARD_READER: Mutex<Option<ClipboardReader>> = Mutex::new(None);
static FILE_PICKER: Mutex<Option<FilePicker>> = Mutex::new(None);
#[cfg(any(target_os = "ios", target_os = "android"))]
static MAP_CHOICE: Mutex<Option<std::sync::mpsc::Sender<PathBuf>>> = Mutex::new(None);

#[cfg(any(target_os = "ios", target_os = "android"))]
static WEBSITE_OPENER: Mutex<Option<fn() -> bool>> = Mutex::new(None);

/// Register the host's action for visiting the project website.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn set_website_opener(opener: fn() -> bool) {
    if let Ok(mut slot) = WEBSITE_OPENER.lock() {
        *slot = Some(opener);
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn open_website() -> bool {
    let opener = WEBSITE_OPENER.lock().ok().and_then(|slot| *slot);
    opener.is_some_and(|open| open())
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn pick_map(folder: bool) -> Option<std::sync::mpsc::Receiver<PathBuf>> {
    let picker = FILE_PICKER.lock().ok().and_then(|slot| *slot)?;
    let (tx, rx) = std::sync::mpsc::channel();
    *MAP_CHOICE.lock().ok()? = Some(tx);
    picker(folder, false);
    Some(rx)
}

static PICKED_PATHS: Mutex<VecDeque<PathBuf>> = Mutex::new(VecDeque::new());

/// Register a host clipboard text reader (used when `arboard` is unavailable).
#[allow(dead_code)] // Consumed by platform shells (e.g. iOS UIPasteboard) via library entry.
pub fn set_clipboard_reader(reader: ClipboardReader) {
    if let Ok(mut slot) = CLIPBOARD_READER.lock() {
        *slot = Some(reader);
    }
}

/// Read text from the registered host clipboard reader, if any.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn read_clipboard() -> Option<String> {
    let reader = CLIPBOARD_READER.lock().ok().and_then(|slot| *slot)?;
    reader()
}

/// Register a host file/folder picker trigger `(folder, zip_only)`.
#[allow(dead_code)] // Consumed by platform shells (e.g. iOS UIDocumentPicker) via library entry.
pub fn set_file_picker(picker: FilePicker) {
    if let Ok(mut slot) = FILE_PICKER.lock() {
        *slot = Some(picker);
    }
}

/// Trigger the host file/folder picker if one is registered.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn open_file_picker(folder: bool, zip_only: bool) -> bool {
    let Some(picker) = FILE_PICKER.lock().ok().and_then(|slot| *slot) else {
        return false;
    };
    #[cfg(any(target_os = "ios", target_os = "android"))]
    if let Ok(mut destination) = MAP_CHOICE.lock() {
        destination.take();
    }
    picker(folder, zip_only);
    true
}

/// Enqueue a path delivered asynchronously by the host file/folder picker.
#[allow(dead_code)] // Consumed by platform shells (e.g. iOS UIDocumentPicker) via library entry.
pub fn push_picked_path(path: PathBuf) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    if let Ok(mut destination) = MAP_CHOICE.lock()
        && let Some(tx) = destination.take()
    {
        // A closed map dialog drops the receiver. Do not forward late results
        // to a different import flow.
        let _ = tx.send(path);
        return;
    }
    if let Ok(mut queue) = PICKED_PATHS.lock() {
        queue.push_back(path);
    }
}

/// Leave later results queued while the client processes an earlier selection.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn next_picked_path() -> Option<PathBuf> {
    PICKED_PATHS.lock().ok()?.pop_front()
}

// Insets can arrive from another thread. Publish the complete layout together.
#[cfg(any(target_os = "ios", target_os = "android"))]
static TOUCH_INSETS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Visible control margins in logical canvas pixels, in left/top/right/bottom order.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn set_touch_insets(insets: [i32; 4]) {
    let bytes = insets.map(|edge| edge.clamp(0, 240) as u8);
    TOUCH_INSETS.store(
        u32::from_le_bytes(bytes),
        std::sync::atomic::Ordering::Relaxed,
    );
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn touch_insets() -> [i32; 4] {
    TOUCH_INSETS
        .load(std::sync::atomic::Ordering::Relaxed)
        .to_le_bytes()
        .map(i32::from)
}
