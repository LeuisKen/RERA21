//! Installed content selection. The running game holds an immutable choice;
//! changing the default only affects a subsequent launch.
use crate::asset_setup::storage_location;
use crate::config::Config;
use crate::library::{Library, ProfileId};
use crate::mods;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub(crate) struct Selection {
    pub profile: ProfileId,
    pub digest: Option<String>,
}

pub(crate) fn valid_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn read(base: &Path) -> Option<Selection> {
    let path = base.join("play.json");
    let stat = std::fs::symlink_metadata(&path).ok()?;
    if !stat.is_file() || stat.len() > 4096 {
        return None;
    }
    let result: Selection = serde_json::from_reader(std::fs::File::open(path).ok()?).ok()?;
    result
        .digest
        .as_deref()
        .is_none_or(valid_id)
        .then_some(result)
}

pub(crate) fn last() -> Option<Selection> {
    read(&storage_location()?)
}

pub(crate) fn active(profile: ProfileId) -> Option<String> {
    last().filter(|choice| choice.profile == profile)?.digest
}

fn write(base: &Path, choice: &Selection) -> Result<(), String> {
    std::fs::create_dir_all(base).map_err(|e| e.to_string())?;
    if !std::fs::symlink_metadata(base).is_ok_and(|m| m.is_dir()) {
        return Err("Invalid game data folder".into());
    }
    if choice.digest.as_deref().is_some_and(|d| !valid_id(d)) {
        return Err("Invalid MOD identifier".into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(base).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut temp, choice).map_err(|e| e.to_string())?;
    temp.as_file().sync_all().map_err(|e| e.to_string())?;
    temp.persist(base.join("play.json"))
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

pub(crate) fn remember(profile: ProfileId, digest: Option<String>) -> Result<(), String> {
    let base = storage_location().ok_or("Missing game data folder")?;
    write(&base, &Selection { profile, digest })
}

pub(crate) fn mount(cfg: &Config) -> Result<Library, String> {
    let Some(id) = cfg.mod_id.as_deref() else {
        return Library::open(&cfg.roots, &cfg.profile);
    };
    let base = storage_location().ok_or("Missing game data folder")?;
    let entry = mods::entries(&base)?
        .into_iter()
        .find(|e| e.profile.name() == cfg.profile && e.digest == id)
        .ok_or("MOD 未安装或游戏版本不符 / MOD missing or wrong game version")?;
    let path = mods::verify(&base, &entry, &mods::Progress::default())?;
    Library::open_with_mod(&cfg.roots, &cfg.profile, &path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_is_atomic_and_profile_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let mut s = Selection {
            profile: ProfileId::Ra2,
            digest: Some("a".repeat(64)),
        };
        write(path, &s).unwrap();
        assert!(
            write(
                path,
                &Selection {
                    profile: ProfileId::Yuri,
                    digest: Some("../bad".into())
                }
            )
            .is_err()
        );
        assert_eq!(read(path).unwrap(), s);
        s.digest = None;
        write(path, &s).unwrap();
        assert_eq!(read(path).unwrap(), s);
        std::fs::write(path.join("play.json"), b"{").unwrap();
        assert_eq!(read(path), None);
    }
}
