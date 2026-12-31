/// The campaign list and custom game modes can reference arbitrary INI names.
/// Only exclude known local configuration, not every unfamiliar INI.
pub(crate) fn is_setting(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".ini") else {
        return false;
    };
    let stem = stem
        .strip_suffix("-md")
        .or_else(|| stem.strip_suffix("md"))
        .unwrap_or(stem);
    matches!(
        stem,
        "ra2"
            | "keyboard"
            | "appearance"
            | "player"
            | "personal"
            | "show-hidden"
            | "desktop"
            | "settings"
            | "options"
            | "launcher"
            | "spawn"
            | "ddraw"
            | "aqrit"
            | "client"
            | "user"
            | "account"
            | "credentials"
            | "passwords"
            | "secrets"
            | "login"
            | "network"
            | "wol"
    ) || stem.starts_with("user_")
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn asset_name(name: &str) -> bool {
    !name.starts_with('.')
        && super::is_game_data_name(name)
        && !is_setting(name)
        && !super::ProfileId::Ra2.required().contains(&name)
        && !super::ProfileId::Yuri.required().contains(&name)
}
