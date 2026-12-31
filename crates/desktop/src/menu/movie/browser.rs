//! The browser has no external video decoder. The menu uses the same
//! player-provided static background shown by the desktop fallback.
use super::loading::load_shp_frame;
use crate::canvas::{Canvas, Image};
use crate::library::Library;

pub struct Movie {
    backdrop: Option<Image>,
}

impl Movie {
    pub fn new(lib: &Library) -> Self {
        Self {
            backdrop: load_shp_frame(lib, "mnscrnl.shp", "shell.pal", 0),
        }
    }

    pub fn draw(&mut self, c: &mut Canvas, _now_ms: u128, _capture: bool) {
        self.draw_current(c);
    }

    pub(super) fn draw_current(&self, c: &mut Canvas) {
        if let Some(img) = &self.backdrop {
            c.blit(img, 0, 0);
        }
    }

    // Static images have no player or worker to stop.
    pub fn stop(&mut self) {}
}

/// No clip is constructed. Campaign and radar callers can handle a missing
/// video without waiting for a frame that cannot arrive.
pub struct Clip {
    _private: (),
}

impl Clip {
    pub fn open(_lib: &Library, _name: &str) -> Result<Self, String> {
        Err("Video playback requires the desktop client".into())
    }

    pub fn draw(&mut self, _c: &mut Canvas, _now_ms: u128) -> bool {
        false
    }

    pub(crate) fn draw_radar(
        &mut self,
        _c: &mut Canvas,
        _now_ms: u128,
        _rect: (i32, i32, i32, i32),
        _post: impl FnMut(&str, u32),
    ) -> bool {
        false
    }
}
