//! The browser uses the base library without a desktop MOD inventory.
pub(crate) use crate::library::is_setting;

/// Retained for the game shell's outcome type. The web page cannot launch MODs.
pub(crate) struct Entry {
    pub digest: String,
}
