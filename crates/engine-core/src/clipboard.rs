//! Clipboard ownership is shared across screens, including after leaving a room.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn write(value: &str) -> bool {
    use arboard::Clipboard;
    use std::cell::RefCell;
    // On X11 the clipboard owner must stay alive to serve paste requests.
    thread_local! {
        static OWNER: RefCell<Option<Clipboard>> = const { RefCell::new(None) };
    }
    OWNER.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = Clipboard::new().ok();
        }
        slot.as_mut().is_some_and(|c| c.set_text(value).is_ok())
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn write(_: &str) -> bool {
    false
}
