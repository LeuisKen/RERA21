use super::{Gutters, Rect};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortcutBar {
    Bottom,
    Side,
}

/// Touch layout inputs, rounded up to whole logical pixels by the asset loader.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchHud {
    pub sidebar_width: u32,
    pub command_size: u32,
    pub cameo_width: u32,
    pub shortcuts: ShortcutBar,
}

impl TouchHud {
    /// Reserved edges for the touch HUD. Portrait ignores the shortcut preference.
    pub fn gutters(self, viewport: Rect) -> Option<Gutters> {
        if viewport.width == 0 || viewport.height == 0 {
            return None;
        }
        if viewport.height > viewport.width {
            return Some(Gutters {
                left: 0,
                right: 0,
                bottom: 100,
            });
        }
        let button = self.command_size.max(32);
        match self.shortcuts {
            ShortcutBar::Bottom => Some(Gutters {
                left: 0,
                right: self.sidebar_width,
                bottom: button.saturating_add(8).clamp(44, 56),
            }),
            ShortcutBar::Side => Some(Gutters {
                left: button.max(self.cameo_width).saturating_add(8).clamp(42, 72),
                right: self.sidebar_width,
                bottom: 0,
            }),
        }
    }
}
