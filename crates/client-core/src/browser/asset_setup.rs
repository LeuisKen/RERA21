//! The browser host must supply a mounted game directory before direct launch.
//! If the desktop shell requests setup, show the failure and allow dismissal.
use crate::canvas::Canvas;
use crate::config::Config;
use crate::library::{Library, ProfileId};
use crate::menu::dialogs::Rect;
use std::path::PathBuf;

const SETUP_UNAVAILABLE: &str = "Select game data in the browser before starting.";
const MODS_UNAVAILABLE: &str = "The browser build does not support MODs.";

pub(crate) fn saved(_profile: Option<&str>) -> Option<(ProfileId, Vec<PathBuf>)> {
    None
}

pub(crate) fn open_folder(_path: PathBuf) -> Result<(), String> {
    Err("The browser cannot open desktop folders".into())
}

/// The shared game shell matches all four outcomes. The browser page only
/// returns to the existing game or quits when no valid mount is available.
#[expect(
    dead_code,
    reason = "Only the desktop installer can produce Start and PlayMod"
)]
pub(crate) enum Outcome {
    Return,
    Quit,
    Start(ProfileId, Vec<PathBuf>, Box<Library>),
    PlayMod(
        ProfileId,
        Vec<PathBuf>,
        Option<Box<crate::mods::Entry>>,
        Box<Library>,
    ),
}

pub(crate) struct Page {
    message: String,
    can_return: bool,
    pressed: bool,
    leave: bool,
}

impl Page {
    pub(crate) fn new(
        _profile: ProfileId,
        return_roots: &[PathBuf],
        _interactive: bool,
        error: Option<String>,
    ) -> Self {
        Self::notice(return_roots, error, SETUP_UNAVAILABLE)
    }

    fn notice(roots: &[PathBuf], error: Option<String>, fallback: &str) -> Self {
        Self {
            can_return: !roots.is_empty() && error.is_none(),
            message: error.unwrap_or_else(|| fallback.into()),
            pressed: false,
            leave: false,
        }
    }

    pub(crate) fn startup(profile: ProfileId, interactive: bool) -> Self {
        Self::new(profile, &[], interactive, None)
    }

    pub(crate) fn new_assets(cfg: &Config, error: Option<String>) -> Self {
        Self::notice(&cfg.roots, error, SETUP_UNAVAILABLE)
    }

    pub(crate) fn new_mods(cfg: &Config, error: Option<String>) -> Self {
        Self::notice(&cfg.roots, error, MODS_UNAVAILABLE)
    }

    pub(crate) fn text_area(&self) -> Option<Rect> {
        None
    }

    pub(crate) fn input(&mut self, _text: &str) {
        // This page never offers desktop text entry. Preserve the mount error.
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = false;
    }

    pub(crate) fn pointer(&mut self, action: &str, _x: i32, _y: i32) {
        match action {
            "down" => self.pressed = true,
            "up" if std::mem::take(&mut self.pressed) => self.leave = true,
            "right" => self.leave = true,
            _ => {}
        }
    }

    pub(crate) fn key(&mut self, key: &str) {
        if matches!(key, "Escape" | "Enter" | "NumpadEnter") {
            self.leave = true;
        }
    }

    pub(crate) fn frame(&mut self, c: &mut Canvas) -> Option<Outcome> {
        if self.leave {
            return Some(if self.can_return {
                Outcome::Return
            } else {
                Outcome::Quit
            });
        }
        c.clear([14, 18, 23, 255]);
        c.text(&self.message, 28, 36, 16, [255, 222, 160, 255]);
        c.text(
            "Click or press Escape to close.",
            28,
            78,
            14,
            [240, 240, 240, 255],
        );
        None
    }
}
