//! Steam library roots and per-game installation records, read only on request.
use super::{allowed_root, game_folder, steps_back};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const MAX_CONFIG: u64 = 1024 * 1024;

fn absolute_local(path: &Path) -> bool {
    path.is_absolute()
        && !path.as_os_str().as_encoded_bytes().starts_with(b"//")
        && !steps_back(path)
}

pub(super) fn libraries(steam: &Path, cancel: &AtomicBool) -> Vec<PathBuf> {
    if cancel.load(Relaxed) || !absolute_local(steam) || !allowed_root(steam) {
        return Vec::new();
    }
    let mut roots = BTreeSet::from([steam.to_path_buf()]);
    for dir in ["steamapps", "config"] {
        let dir = steam.join(dir);
        if cancel.load(Relaxed) || !allowed_root(&dir) {
            continue;
        }
        let mut paths = Vec::new();
        let ok = fields(
            &dir.join("libraryfolders.vdf"),
            "LibraryFolders",
            |scope, key, value| {
                let index = match scope {
                    [] => key, // Older clients stored the path directly under its number.
                    [i] if key.eq_ignore_ascii_case("path") => i,
                    _ => return,
                };
                if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) {
                    paths.push(PathBuf::from(unescape(value)));
                }
            },
        );
        if ok.is_some() {
            roots.extend(paths);
        }
    }

    let mut found = Vec::new();
    for root in roots {
        if cancel.load(Relaxed) {
            return Vec::new();
        }
        if !absolute_local(&root) {
            continue;
        }
        let apps = root.join("steamapps");
        let common = apps.join("common");
        if !allowed_root(&common) {
            continue;
        }
        found.push(common.clone());
        let Ok(entries) = fs::read_dir(apps) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Relaxed) {
                return Vec::new();
            }
            let name = entry.file_name();
            if let Some(id) = name
                .to_ascii_lowercase()
                .to_str()
                .and_then(|n| n.strip_prefix("appmanifest_"))
                .and_then(|n| n.strip_suffix(".acf"))
                && !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && let Some(path) = installation(&entry.path(), &common)
            {
                found.push(path);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

fn installation(file: &Path, common: &Path) -> Option<PathBuf> {
    let mut matches = false;
    let mut folder = None;
    fields(file, "AppState", |scope, key, value| {
        if !scope.is_empty() {
            return;
        }
        if key.eq_ignore_ascii_case("name") {
            matches = game_folder(value);
        } else if key.eq_ignore_ascii_case("installdir") {
            folder = Some(unescape(value));
        }
    })?;
    let name = folder?;
    if !matches
        || name.contains(['/', '\\', ':'])
        || name.ends_with([' ', '.'])
        || matches!(name.as_str(), "" | "." | "..")
    {
        return None;
    }
    let path = common.join(name);
    allowed_root(&path).then_some(path)
}

fn unescape(value: &str) -> String {
    value.replace(r"\\", r"\").replace(r#"\""#, "\"")
}

// Read quoted KeyValues without building a tree. The caller only consumes
// collected fields after the complete, expected top-level object has closed.
fn fields(file: &Path, root: &str, mut visit: impl FnMut(&[&str], &str, &str)) -> Option<()> {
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
    let mut input = data.trim_start_matches('\u{feff}');
    let mut scope = Vec::new();
    let mut key: Option<&str> = None;
    let mut started = false;
    loop {
        input = input.trim_start();
        if input.is_empty() {
            return (started && scope.is_empty() && key.is_none()).then_some(());
        }
        if input.starts_with("//") {
            input = input.split_once('\n').map_or("", |(_, tail)| tail);
        } else if let Some(tail) = input.strip_prefix('{') {
            let name = key.take()?;
            if scope.is_empty() && (started || !name.eq_ignore_ascii_case(root)) {
                return None;
            }
            started = true;
            scope.push(name);
            input = tail;
        } else if let Some(tail) = input.strip_prefix('}') {
            if key.is_some() {
                return None;
            }
            scope.pop()?;
            input = tail;
        } else {
            let text = input.strip_prefix('"')?;
            let mut chars = text.char_indices();
            let word = loop {
                match chars.next()? {
                    (_, '\\') => {
                        chars.next()?;
                    }
                    (i, '"') => {
                        input = &text[i + 1..];
                        break &text[..i];
                    }
                    _ => {}
                }
            };
            if let Some(k) = key.take() {
                visit(scope.get(1..)?, k, word);
            } else {
                key = Some(word);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn escaped(path: &Path) -> String {
        path.to_str().unwrap().replace('\\', r"\\")
    }

    #[test]
    fn legacy_and_nested_records_include_renamed_games_only() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().canonicalize().unwrap();
        let extra = steam.join("游戏 Library");
        let old = steam.join("Legacy");
        let ignored = steam.join("Other");
        let mut expected = Vec::new();
        for root in [&steam, &extra, &old, &ignored] {
            let common = root.join("steamapps/common");
            fs::create_dir_all(&common).unwrap();
            if root != &ignored {
                expected.push(common);
            }
        }
        fs::create_dir(steam.join("config")).unwrap();
        fs::write(
            steam.join("config/libraryfolders.vdf"),
            format!(
                r#""LibraryFolders" {{ "1" "{}" "TimeNextStatsReport" "{}" }}"#,
                escaped(&old),
                escaped(&ignored)
            ),
        )
        .unwrap();
        let apps = steam.join("steamapps");
        fs::write(
            apps.join("libraryfolders.vdf"),
            format!(
                r#""libraryfolders" {{ // multiple libraries
                "0" {{ "path" "{}" }}
                "1" {{ "label" "quoted \"value\"" "path" "{}" "apps" {{ "path" "{}" }} }}
            }}"#,
                escaped(&steam),
                escaped(&extra),
                escaped(&ignored)
            ),
        )
        .unwrap();
        let game = extra.join("steamapps/common/Renamed");
        fs::create_dir(&game).unwrap();
        fs::write(
            extra.join("steamapps/appmanifest_123.acf"),
            r#""AppState" { "installdir" "Renamed" "name" "Red Alert 2" }"#,
        )
        .unwrap();
        fs::create_dir(apps.join("common/Other")).unwrap();
        fs::write(
            apps.join("appmanifest_456.acf"),
            r#""AppState" { "name" "Other" "installdir" "Other" "UserConfig" { "name" "RA2" } }"#,
        )
        .unwrap();
        expected.push(game);
        expected.sort_unstable();
        assert_eq!(libraries(&steam, &AtomicBool::new(false)), expected);
        assert!(libraries(&steam, &AtomicBool::new(true)).is_empty());
    }

    #[test]
    fn rejects_redirected_or_incomplete_records() {
        let tmp = tempfile::tempdir().unwrap();
        let steam = tmp.path().canonicalize().unwrap();
        let apps = steam.join("steamapps");
        let common = apps.join("common");
        fs::create_dir_all(&common).unwrap();
        let other = steam.join("Secondary");
        fs::create_dir_all(other.join("steamapps/common")).unwrap();
        fs::write(
            apps.join("appmanifest_1.acf"),
            r#""AppState" { "name" "RA2" "installdir" ".." }"#,
        )
        .unwrap();
        for contents in [
            format!(r#""LibraryFolders" {{ "1" "{}" "#, escaped(&other)),
            format!(
                r#""LibraryFolders" {{ "1" "{}" }}"#,
                escaped(&common) + "/../../Secondary"
            ),
            format!(r#""Other" {{ "1" "{}" }}"#, escaped(&other)),
        ] {
            fs::write(apps.join("libraryfolders.vdf"), contents).unwrap();
            assert_eq!(
                libraries(&steam, &AtomicBool::new(false)),
                std::slice::from_ref(&common)
            );
        }
        #[cfg(unix)]
        {
            let linked = steam.join("alias");
            std::os::unix::fs::symlink(&other, &linked).unwrap();
            fs::write(
                apps.join("libraryfolders.vdf"),
                format!(r#""LibraryFolders" {{ "1" "{}" }}"#, escaped(&linked)),
            )
            .unwrap();
            assert_eq!(libraries(&steam, &AtomicBool::new(false)), [common]);
        }
    }
}
