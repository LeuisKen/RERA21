//! Optional host-shell hooks (safe Rust) for platforms without desktop crates
//! such as `arboard` or `rfd` (e.g. iOS).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

type ClipboardReader = fn() -> Option<String>;
type FilePicker = fn(bool, bool);

static CLIPBOARD_READER: Mutex<Option<ClipboardReader>> = Mutex::new(None);
static FILE_PICKER: Mutex<Option<FilePicker>> = Mutex::new(None);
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
    picker(folder, zip_only);
    true
}

/// Enqueue a path delivered asynchronously by the host file/folder picker.
#[allow(dead_code)] // Consumed by platform shells (e.g. iOS UIDocumentPicker) via library entry.
pub fn push_picked_path(path: PathBuf) {
    if let Ok(mut queue) = PICKED_PATHS.lock() {
        queue.push_back(path);
    }
}

/// Drain all paths delivered by the host picker since the last frame.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn take_picked_paths() -> Vec<PathBuf> {
    let Ok(mut queue) = PICKED_PATHS.lock() else {
        return Vec::new();
    };
    queue.drain(..).collect()
}

#[cfg(target_os = "ios")]
thread_local! {
    static TOUCH_INSETS: std::cell::Cell<[i32; 4]> = const { std::cell::Cell::new([0; 4]) };
}

/// Visible control margins in logical canvas pixels, in left/top/right/bottom order.
#[cfg(target_os = "ios")]
pub fn set_touch_insets(insets: [i32; 4]) {
    TOUCH_INSETS.set(insets.map(|edge| edge.clamp(0, 240)));
}

#[cfg(target_os = "ios")]
pub(crate) fn touch_insets() -> [i32; 4] {
    TOUCH_INSETS.get()
}
