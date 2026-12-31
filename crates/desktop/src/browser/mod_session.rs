//! Browser launches use only the game data provided for this session.
use crate::config::Config;
use crate::library::{Library, ProfileId};

pub(crate) struct Selection {
    pub profile: ProfileId,
    pub digest: Option<String>,
}

pub(crate) fn valid_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn last() -> Option<Selection> {
    None
}

pub(crate) fn remember(_profile: ProfileId, _digest: Option<String>) -> Result<(), String> {
    Err("The browser build cannot persist desktop content selections".into())
}

pub(crate) fn mount(cfg: &Config) -> Result<Library, String> {
    if cfg.mod_id.is_some() || cfg.manage_mods {
        return Err("The browser build does not support MODs".into());
    }
    Library::open(&cfg.roots, &cfg.profile)
}
