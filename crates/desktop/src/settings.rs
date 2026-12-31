//! Folder for the settings the player changes in the client. It is separate from the mounted game data.
use crate::config::{Config, MAX_SPEED, Seat};
use rera21_match::battle::SkirmishAssists;
#[cfg(not(target_arch = "wasm32"))]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The browser only grants read access to the selected game files.
#[cfg(target_arch = "wasm32")]
pub(crate) fn directory() -> Option<PathBuf> {
    None
}

/// `None` when the system names no home folder. Settings then last for the session only.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn directory() -> Option<PathBuf> {
    locate(|key| {
        // Tests must not read or change the settings of the person who runs them.
        (!cfg!(test) || key == "RERA21_CONFIG_DIR")
            .then(|| std::env::var_os(key))
            .flatten()
    })
}

/// Windows sets `USERPROFILE` for every process. Only Unix-style shells such as
/// Git Bash add `HOME`, normally with the same folder.
#[cfg(not(target_arch = "wasm32"))]
fn locate(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let folder = |key| var(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    folder("RERA21_CONFIG_DIR").or_else(|| {
        folder("HOME")
            .or_else(|| folder("USERPROFILE"))
            .map(|home| home.join(".config/rera21"))
    })
}

/// The committed skirmish map is independent of the current campaign mission.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SkirmishMap {
    pub name: String,
    pub mode: usize,
}

/// Only lobby choices belong here. Match seeds and the shared assists have
/// separate lifetimes, and random seats must stay random across launches.
#[derive(Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Skirmish {
    pub map: SkirmishMap,
    pub rows: Vec<Seat>,
    pub credits: u32,
    pub unit_count: u32,
    pub flags: [bool; 5],
    pub speed: u32,
}

impl Skirmish {
    fn filename(cfg: &Config) -> std::io::Result<String> {
        let profile = &cfg.profile;
        match cfg.mod_id.as_deref() {
            None => Ok(format!("{profile}.skirmish.json")),
            Some(id) if crate::mod_session::valid_id(id) => {
                Ok(format!("{profile}.{id}.skirmish.json"))
            }
            Some(_) => Err(std::io::ErrorKind::InvalidInput.into()),
        }
    }

    pub(crate) fn load(folder: &Path, cfg: &Config) -> Option<Self> {
        let bytes = std::fs::read(folder.join(Self::filename(cfg).ok()?)).ok()?;
        let mut saved: Self = serde_json::from_slice(&bytes).ok()?;
        let capacity = crate::scenario::generated_capacity(&cfg.profile, &saved.map.name)
            .unwrap_or(rera21_profiles::seats::CLASSIC_MAX_SEATS);
        if capacity <= rera21_profiles::seats::CLASSIC_MAX_SEATS {
            for seat in &mut saved.rows {
                if seat.color as usize == rera21_profiles::seats::CLASSIC_COLORS {
                    seat.color = crate::seat_color::RANDOM_COLOR;
                }
            }
        }
        if saved.map.name.is_empty()
            || saved.speed > MAX_SPEED
            || !crate::config::valid_rows(&saved.rows, &cfg.profile, capacity)
        {
            return None;
        }
        Some(saved)
    }

    pub(crate) fn save(&self, folder: &Path, cfg: &Config) -> std::io::Result<()> {
        write_json(folder, &Self::filename(cfg)?, self)
    }
}

const ASSISTS_FILE: &str = "skirmish-assists.json";

pub(crate) fn load_assists() -> SkirmishAssists {
    directory()
        .map(|folder| read_assists(&folder))
        .unwrap_or_default()
}

fn read_assists(folder: &Path) -> SkirmishAssists {
    std::fs::read(folder.join(ASSISTS_FILE))
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

pub(crate) fn save_assists(value: SkirmishAssists) -> std::io::Result<()> {
    if let Some(folder) = directory() {
        write_assists(&folder, value)?;
    }
    Ok(())
}

fn write_assists(folder: &Path, value: SkirmishAssists) -> std::io::Result<()> {
    write_json(folder, ASSISTS_FILE, &value)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn write_json(
    _folder: &Path,
    _name: &str,
    _value: &impl serde::Serialize,
) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_json(
    folder: &Path,
    name: &str,
    value: &impl serde::Serialize,
) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(folder)?;
    let path = folder.join(name);
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::File::create_new(&tmp)?;
    let result = (|| {
        serde_json::to_writer(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assists_are_opt_in_and_persist_independently() {
        let folder = std::env::temp_dir().join(format!("rera21-assist-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        assert!(read_assists(&folder).disabled());
        for miner_lane in [true, false] {
            for ai_exit in [true, false] {
                let value = SkirmishAssists {
                    miner_lane,
                    ai_exit,
                };
                write_assists(&folder, value).unwrap();
                assert_eq!(read_assists(&folder), value);
            }
        }
        std::fs::write(folder.join(ASSISTS_FILE), b"{").unwrap();
        assert!(read_assists(&folder).disabled());
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn with(vars: &[(&str, &str)]) -> Option<PathBuf> {
        locate(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| OsString::from(value))
        })
    }

    #[test]
    fn windows_profile_is_used_when_no_shell_sets_home() {
        let expected = PathBuf::from("profile").join(".config/rera21");
        let profile = ("USERPROFILE", "profile");
        assert_eq!(with(&[profile]), Some(expected.clone()));
        assert_eq!(with(&[("HOME", ""), profile]), Some(expected));
    }

    #[test]
    fn explicit_folder_and_home_keep_their_priority() {
        let home = [("USERPROFILE", "profile"), ("HOME", "home")];
        assert_eq!(
            with(&home),
            Some(PathBuf::from("home").join(".config/rera21"))
        );
        let [profile, home] = home;
        let explicit = ("RERA21_CONFIG_DIR", "chosen");
        assert_eq!(with(&[profile, home, explicit]), Some("chosen".into()));
    }

    #[test]
    fn missing_or_empty_variables_give_no_folder() {
        assert_eq!(with(&[]), None);
        let empty = [("RERA21_CONFIG_DIR", ""), ("HOME", ""), ("USERPROFILE", "")];
        assert_eq!(with(&empty), None);
    }
}
