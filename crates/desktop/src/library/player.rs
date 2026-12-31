//! Local display identity belongs to the player, outside mounted game data
//! and the synchronized battle state.
#[cfg(not(target_arch = "wasm32"))]
use super::Ini;
use super::Library;
use std::{collections::hash_map::RandomState, hash::BuildHasher, io, sync::LazyLock};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

// Keep the same name across library reloads even on a read-only system.
static SESSION_NAME: LazyLock<String> =
    LazyLock::new(|| format_name(RandomState::new().hash_one("local player")));

fn format_name(entropy: u64) -> String {
    format!("RERA21{:05}", entropy % 100_000)
}

impl Library {
    pub(crate) fn set_player_name(&mut self, name: String) -> io::Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        let name = save_override(&Self::settings_directory()?, self.settings_file(), &name)?;
        // Browser preferences belong to the session, outside the selected files.
        #[cfg(target_arch = "wasm32")]
        let name = normalize_override(&name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid player name"))?
            .to_owned();
        // A blank edit restores the inherited profile or shared name.
        if name.is_empty() {
            self.player_name.take();
        } else {
            self.player_name = name.into();
        }
        Ok(())
    }

    pub(crate) fn local_player_name(&self) -> &str {
        self.player_name.get_or_init(|| {
            #[cfg(not(target_arch = "wasm32"))]
            if let Ok(dir) = Self::settings_directory() {
                return resolve(&dir, self.settings_file());
            }
            SESSION_NAME.clone()
        })
    }
}

// A separate, plain UTF-8 file avoids rewriting imported INI files or
// interpreting literal names such as "ABC,DEF" as legacy UTF-16 handles.
#[cfg(not(target_arch = "wasm32"))]
fn save_override(dir: &Path, profile: &str, name: &str) -> io::Result<String> {
    let name = normalize_override(name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid player name"))?;
    fs::create_dir_all(dir)?;
    let target = dir.join(profile).with_extension("player-name.txt");
    let temp = target.with_extension(format!("{}.tmp", RandomState::new().hash_one(name)));
    let mut file = File::create_new(&temp)?;
    let result = file.write_all(name.as_bytes()).and_then(|()| {
        drop(file);
        fs::rename(&temp, target)
    });
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result.map(|()| name.to_owned())
}

// Display width belongs to the UI. Never shorten a persisted name to fit a label.
fn normalize_override(name: &str) -> Option<&str> {
    let name = name.trim();
    (!name.chars().any(char::is_control)).then_some(name)
}

#[cfg(not(target_arch = "wasm32"))]
fn resolve(dir: &Path, profile: &str) -> String {
    if let Ok(text) = fs::read_to_string(dir.join(profile).with_extension("player-name.txt"))
        && let Some(name) = normalize_override(&text)
        && !name.is_empty()
    {
        return name.to_owned();
    }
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

#[cfg(not(target_arch = "wasm32"))]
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
            .map(str::trim)
            .take_while(|part| !part.is_empty())
            .map_while(|part| u16::from_str_radix(part, 16).ok())
            .take_while(|&word| word != 0);
        char::decode_utf16(words)
            .collect::<Result<String, _>>()
            .ok()?
    } else {
        raw.to_owned()
    };
    let name = name.trim();
    (!name.is_empty()
        && !name.eq_ignore_ascii_case("[New Player]")
        && !name.chars().any(char::is_control))
    .then(|| name.to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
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
    fn edited_names_persist_per_profile_without_touching_imported_handles() {
        let dir = temp_root("edited-handle");
        let ini = "[MultiPlayer]\nHandle=Pilot\n";
        fs::write(dir.join("ra2.ini"), ini).unwrap();
        fs::write(dir.join("player.ini"), ini).unwrap();
        for name in ["ABC,DEF", "指揮官🦊"] {
            save_override(&dir, "ra2.ini", name).unwrap();
            assert_eq!(resolve(&dir, "ra2.ini"), name);
            assert_eq!(resolve(&dir, "ra2md.ini"), "Pilot");
        }
        save_override(&dir, "ra2.ini", "").unwrap();
        assert_eq!(resolve(&dir, "ra2.ini"), "Pilot");
        assert_eq!(fs::read_to_string(dir.join("ra2.ini")).unwrap(), ini);
        assert_eq!(fs::read_to_string(dir.join("player.ini")).unwrap(), ini);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn edited_long_names_match_the_value_reloaded_from_disk() {
        let dir = temp_root("long-edited-handle");
        let profile = "ra2md.ini";
        let legacy_handle = "指".repeat(40);
        let ini = format!("[MultiPlayer]\nHandle={legacy_handle}\n");
        fs::write(dir.join(profile), &ini).unwrap();
        assert_eq!(resolve(&dir, profile), legacy_handle);

        let file = dir.join("ra2md.player-name.txt");
        for entered in [
            "指".repeat(39),
            format!("  {} 挥官  ", "指".repeat(23)),
            format!("{}👩‍💻e\u{301}", "指".repeat(23)),
        ] {
            let saved = save_override(&dir, profile, &entered).unwrap();
            assert_eq!(saved, entered.trim());
            assert_eq!(fs::read_to_string(&file).unwrap(), saved);
            assert_eq!(resolve(&dir, profile), saved);
        }
        let last = resolve(&dir, profile);
        assert!(save_override(&dir, profile, "bad\nname").is_err());
        assert_eq!(resolve(&dir, profile), last);
        assert_eq!(save_override(&dir, profile, "  ").unwrap(), "");
        assert_eq!(resolve(&dir, profile), legacy_handle);
        assert_eq!(fs::read_to_string(dir.join(profile)).unwrap(), ini);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn encoded_handles_decode_complete_surrogate_pairs_until_the_first_nul() {
        let dir = temp_root("encoded-handle");
        let name = format!("{}🦊 Pilot", "指".repeat(31));
        let mut encoded = String::new();
        for word in name.encode_utf16() {
            use std::fmt::Write;
            write!(encoded, "{word:04X},").unwrap();
        }
        let ini = format!("[MultiPlayer]\nHandle={encoded}0000,0041,\n");
        fs::write(dir.join("ra2.ini"), ini).unwrap();
        assert_eq!(resolve(&dir, "ra2.ini"), name);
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
