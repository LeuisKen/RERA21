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
