//! Local EA app installation preferences. Ignore all other account settings.
use super::allowed_root;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const MAX_CONFIG: u64 = 1024 * 1024;

fn local(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some()
        && !path.as_os_str().as_encoded_bytes().starts_with(b"//")
        && !path.components().any(|c| c == Component::ParentDir)
        && allowed_root(path)
}

fn directory(file: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(file).ok()?;
    if !meta.is_file() || meta.len() > MAX_CONFIG {
        return None;
    }
    let mut data = String::new();
    let len = fs::File::open(file)
        .ok()?
        .take(MAX_CONFIG + 1)
        .read_to_string(&mut data)
        .ok()?;
    if len as u64 > MAX_CONFIG {
        return None;
    }
    let value = data
        .trim_start_matches('\u{feff}')
        .lines()
        .rev()
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.trim()
                .eq_ignore_ascii_case("user.downloadinplacedir")
                .then(|| value.trim())
        })?;
    let raw = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    // Check network prefixes before collapsing the doubled separators in INI strings.
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return None;
    }
    let path = PathBuf::from(raw.replace(r"\\", r"\"));
    local(&path).then_some(path)
}

pub(super) fn libraries(settings: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if cancel.load(Relaxed) || !local(settings) {
        return paths;
    }
    let Ok(entries) = fs::read_dir(settings) else {
        return paths;
    };
    for entry in entries.flatten() {
        if cancel.load(Relaxed) {
            return Vec::new();
        }
        let name = entry.file_name().to_ascii_lowercase();
        if let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("user_"))
            .and_then(|s| s.strip_suffix(".ini"))
            && !id.is_empty()
            && let Some(dir) = directory(&entry.path())
        {
            paths.push(dir);
        }
    }
    paths.sort_unstable();
    paths.dedup();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_local_game_library_settings_are_honored() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = tmp.path().canonicalize().unwrap();
        let target = settings.join("游戏 Library");
        fs::create_dir(&target).unwrap();
        let path = target.to_str().unwrap().trim_start_matches(r"\\?\");
        let escaped = path.replace('\\', r"\\");
        for (file, value) in [
            ("user_1.ini", path.to_owned()),
            ("User_2.INI", format!("\"{escaped}\"")),
            ("user_3.ini", "../".into()),
            ("user_4.ini", r"\\server\share".into()),
            ("user_5.ini", "/".into()),
        ] {
            fs::write(
                settings.join(file),
                format!("[General]\r\nUSER.DownloadInPlaceDir = {value}\r\n"),
            )
            .unwrap();
        }
        fs::write(
            settings.join("other.ini"),
            format!("user.downloadinplacedir={}", settings.display()),
        )
        .unwrap();
        fs::write(
            settings.join("user_6.ini"),
            format!("other.downloadinplacedir={}", settings.display()),
        )
        .unwrap();
        let result = libraries(&settings, &AtomicBool::new(false));
        assert_eq!(result, [PathBuf::from(path)]);
        assert!(libraries(&settings, &AtomicBool::new(true)).is_empty());
    }
}
