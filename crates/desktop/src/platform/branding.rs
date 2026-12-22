//! Install the native window decorations once, independently of the game canvas.
use crate::game::Game;
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSColor, NSImage, NSImageView, NSView, NSWindowButton, NSWindowTitleVisibility,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};
use rera21_assets::ini::Ini;
use std::path::PathBuf;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

const ICON: &[u8] = include_bytes!("../../branding/Icon.png");
const LOGO: &[u8] = include_bytes!("../../branding/RERA21.png");

fn classic_preference(bytes: &[u8]) -> bool {
    Ini::parse(bytes).ok().is_some_and(|ini| {
        ini.get("Appearance", "AppIcon")
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("ra2"))
    })
}

fn application_icon(game: &Game) -> Option<objc2::rc::Retained<NSImage>> {
    let dir = std::env::var_os("RERA21_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/rera21")));
    let decode = |data: &[u8]| {
        NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(data))
            .filter(|image| image.isValid())
    };
    if let Some(dir) = dir
        && std::fs::read(dir.join("appearance.ini")).is_ok_and(|data| classic_preference(&data))
    {
        if let Some(image) = game
            .classic_application_icon()
            .as_deref()
            .and_then(decode)
            .or_else(|| {
                std::fs::read(dir.join("RA2.ICO"))
                    .ok()
                    .as_deref()
                    .and_then(decode)
            })
        {
            return Some(image);
        }
        eprintln!(
            "AppIcon=ra2 requires RA2.ICO in the mounted assets or configuration directory. Using RERA21."
        );
    }
    decode(ICON)
}

#[allow(unsafe_code)]
pub(super) fn install(window: &Window, game: &Game) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    if let Some(icon) = application_icon(game) {
        let app = NSApplication::sharedApplication(main);
        // SAFETY: valid non-nil image on the AppKit main thread. AppKit retains it.
        unsafe { app.setApplicationIconImage(Some(&icon)) };
    }

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: winit supplies a live NSView for the borrowed window, on its main thread.
    let content = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(native) = content.window() else {
        return;
    };
    let Some(last) = native.standardWindowButton(NSWindowButton::ZoomButton) else {
        return;
    };
    // SAFETY: the parent is retained immediately, with no concurrent UI mutation.
    let Some(strip) = (unsafe { last.superview() }) else {
        return;
    };
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(LOGO)) else {
        return;
    };
    // Keep the artwork's clear margins outside the interactive window area.
    let size = NSSize::new(156.0, 22.0);
    let artwork = NSSize::new(
        size.width,
        size.width * image.size().height / image.size().width,
    );
    let button = last.frame();
    let origin = NSPoint::new(
        button.origin.x + button.size.width + 14.0,
        (button.origin.y + (button.size.height - size.height) * 0.5).round(),
    );
    let container = NSView::initWithFrame(NSView::alloc(main), NSRect::new(origin, size));
    container.setClipsToBounds(true);
    let inset = NSPoint::new(0.0, (size.height - artwork.height) * 0.5);
    let badge = NSImageView::initWithFrame(NSImageView::alloc(main), NSRect::new(inset, artwork));
    image.setSize(artwork);
    badge.setImage(Some(&image));
    native.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.025, 0.025, 0.045, 1.0,
    )));
    native.setTitlebarAppearsTransparent(true);
    native.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    container.addSubview(&badge);
    strip.addSubview(&container);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_icon_requires_an_explicit_selection() {
        assert!(classic_preference(b"[Appearance]\nAppIcon = RA2\n"));
        for choice in ["rera21", "", "other"] {
            assert!(!classic_preference(
                format!("[Appearance]\nAppIcon={choice}").as_bytes()
            ));
        }
        assert!(!classic_preference(b"[Game]\nAppIcon=ra2"));
    }
}
