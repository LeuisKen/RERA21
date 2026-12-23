//! Local display identity belongs to the player, outside mounted game data
//! and the synchronized battle state.
use super::{Ini, Library};
use std::{
    collections::hash_map::RandomState,
    fs::{self, File},
    hash::BuildHasher,
    io::{self, Write},
    path::Path,
    sync::LazyLock,
};

// Keep the same name across library reloads even on a read-only system.
static SESSION_NAME: LazyLock<String> =
    LazyLock::new(|| format_name(RandomState::new().hash_one("local player")));

fn format_name(entropy: u64) -> String {
    format!("RERA21{:05}", entropy % 100_000)
}

impl Library {
    pub(crate) fn local_player_name(&self) -> &str {
        self.player_name.get_or_init(|| {
            let Ok(dir) = Self::settings_directory() else {
                return SESSION_NAME.clone();
            };
            // Standalone unit tests must not initialize the user's settings.
            if dir.as_os_str().is_empty()
                || (cfg!(test) && std::env::var_os("RERA21_CONFIG_DIR").is_none())
            {
                return SESSION_NAME.clone();
            }
            resolve(&dir, self.settings_file())
        })
    }
}

fn resolve(dir: &Path, profile: &str) -> String {
    let shared = dir.join("player.ini");
    if let Some(name) = read_name(&dir.join(profile)).or_else(|| read_name(&shared)) {
        return name;
    }
    match save_default(&shared, &SESSION_NAME) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            read_name(&shared).unwrap_or_else(|| SESSION_NAME.clone())
        }
        _ => SESSION_NAME.clone(),
    }
}

fn read_name(path: &Path) -> Option<String> {
    let ini = Ini::parse(&fs::read(path).ok()?).ok()?;
    let raw = ini.get("MultiPlayer", "Handle")?.trim();
    let encoded = raw.contains(',')
        && raw.split(',').all(|s| {
            let part = s.trim();
            part.len() <= 4 && part.bytes().all(|b| b.is_ascii_hexdigit())
        });
    let name = if encoded {
        // Older settings encode the handle as hexadecimal UTF-16 words.
        let words = raw
            .split(',')
            .take(32)
            .map(str::trim)
            .take_while(|part| !part.is_empty() && *part != "0")
            .map(|part| u16::from_str_radix(part, 16))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        String::from_utf16(&words).ok()?
    } else {
        raw.to_owned()
    };
    let name = name.trim();
    (!name.is_empty()
        && !name.eq_ignore_ascii_case("[New Player]")
        && !name.chars().any(char::is_control))
    .then(|| name.to_owned())
}

fn save_default(path: &Path, name: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Publish a complete file only if no other client has claimed this profile.
    let temp = path.with_extension(format!("{}.tmp", RandomState::new().hash_one(name)));
    let mut file = File::create_new(&temp)?;
    let result = writeln!(file, "[MultiPlayer]\nHandle={name}").and_then(|()| {
        drop(file);
        fs::hard_link(&temp, path)
    });
    let _ = fs::remove_file(temp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::tests::temp_root;

    #[test]
    fn default_suffix_includes_leading_zeroes_and_is_always_five_digits() {
        assert_eq!(format_name(0), "RERA2100000");
        assert_eq!(format_name(42), "RERA2100042");
        assert_eq!(format_name(199_999), "RERA2199999");
    }

    #[test]
    fn first_run_persists_one_shared_default_and_never_overwrites_a_player() {
        let dir = temp_root("new-player");
        let path = dir.join("player.ini");
        let name = resolve(&dir, "ra2md.ini");
        let digits = name.strip_prefix("RERA21").unwrap();
        assert_eq!(digits.len(), 5);
        assert!(digits.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(read_name(&path).as_deref(), Some(name.as_str()));
        assert_eq!(resolve(&dir, "ra2.ini"), name);
        fs::write(&path, "[MultiPlayer]\nHandle=Test Pilot\n").unwrap();
        assert_eq!(
            save_default(&path, "Other").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(resolve(&dir, "ra2md.ini"), "Test Pilot");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_handle_overrides_only_its_own_seat_and_blank_handles_inherit() {
        let dir = temp_root("local-handle");
        fs::write(dir.join("player.ini"), "[MultiPlayer]\nHandle=Shared\n").unwrap();
        let profile = dir.join("ra2md.ini");
        for (raw, expected) in [
            ("a9,b6,", "©¶"),
            ("4e2d,6587,0,", "中文"),
            ("Ace", "Ace"),
            ("Pilot, One", "Pilot, One"),
            ("", "Shared"),
            ("[New Player]", "Shared"),
            ("d800,0,", "Shared"),
        ] {
            fs::write(&profile, format!("[MultiPlayer]\nHandle={raw}\n")).unwrap();
            assert_eq!(resolve(&dir, "ra2md.ini"), expected);
            assert_eq!(resolve(&dir, "ra2.ini"), "Shared");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
