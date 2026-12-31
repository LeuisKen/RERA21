//! Profile-scoped skirmish maps. Source names are display data only. The bytes
//! determine the stable map key used by the room, the simulation and saves.

mod bundle;
#[cfg(not(target_arch = "wasm32"))]
mod remote;
#[cfg(test)]
mod tests;

use crate::library::ProfileId;
use rera21_assets::{ini::Ini, map};
use rera21_match::battle::MAX_MAP_AXIS;
use rera21_profiles::{
    classic::{ClassicRts, RA2, YURI},
    seats::{CLASSIC_MAX_SEATS, SOLO_MAX_SEATS},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use remote::remote;

// The scenario loader consumes the same bytes as both a map and a rules INI.
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_ROWS: usize = 4096;
const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub name: String,
    pub title: String,
    pub players: usize,
    pub size: u64,
    pub location: String,
    source: Source,
    expected_hash: Option<String>,
}

#[derive(Clone, Debug)]
enum Source {
    Installed(PathBuf),
    Disk(PathBuf),
    Member {
        path: PathBuf,
        offset: u64,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Download(String),
}

impl Item {
    /// Lists never retain expanded terrain, image buffers, or map payloads.
    /// Browsing a remote row must not start an implicit download.
    pub fn preview(&self) -> Option<map::Preview> {
        #[cfg(not(target_arch = "wasm32"))]
        if matches!(self.source, Source::Download(_)) {
            return None;
        }
        map::preview(&materialize(self).ok()?).ok()
    }

    pub fn installed(&self) -> bool {
        matches!(self.source, Source::Installed(_))
    }

    fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if (self.size != 0 && self.size != bytes.len() as u64)
            || self.expected_hash.as_deref().is_some_and(|digest| {
                !digest.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(bytes)))
            })
        {
            return Err("Map has changed since it was listed. Refresh the list.".into());
        }
        Ok(())
    }
}

fn rules(profile: ProfileId) -> ClassicRts {
    match profile {
        ProfileId::Ra2 => RA2.module,
        ProfileId::Yuri => YURI.module,
    }
}

fn supported(profile: ProfileId, name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && rules(profile).supports_extension(ext))
}

fn safe_leaf(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn clean_title(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(128)
        .collect()
}

fn display_title(label: &str, filename: &str) -> String {
    let title = clean_title(label);
    if title.is_empty() || title.eq_ignore_ascii_case("No Name") {
        clean_title(filename.rsplit_once('.').map_or(filename, |(stem, _)| stem))
    } else {
        title
    }
}

fn content_key(data: &[u8]) -> String {
    format!("custom-{:x}.map", Sha256::digest(data))
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn managed_hash(name: &str) -> Option<&str> {
    name.strip_prefix("custom-")?
        .strip_suffix(".map")
        .filter(|s| valid_hash(s) && !s.bytes().any(|c| c.is_ascii_uppercase()))
}

pub(crate) fn is_managed(name: &str) -> bool {
    managed_hash(name).is_some()
}

fn io_error(err: io::Error) -> String {
    format!("Map library: {err}")
}

fn link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn ensure_folder(path: &Path) -> Result<(), String> {
    if let Err(err) = fs::create_dir(path)
        && err.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(io_error(err));
    }
    let meta = path.symlink_metadata().map_err(io_error)?;
    if link(&meta) || !meta.is_dir() {
        return Err("Map folder is not a local directory".into());
    }
    Ok(())
}

fn in_settings(root: &Path, profile: ProfileId) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(io_error)?;
    let maps = root.join("maps");
    ensure_folder(&maps)?;
    let folder = maps.join(profile.name());
    ensure_folder(&folder)?;
    Ok(folder)
}

pub(crate) fn directory(profile: ProfileId) -> Result<PathBuf, String> {
    let root = crate::settings::directory().ok_or("No settings directory available")?;
    in_settings(&root, profile)
}

fn file_size(path: &Path, limit: u64) -> Result<u64, String> {
    let meta = path.symlink_metadata().map_err(io_error)?;
    if link(&meta) || !meta.is_file() || !(1..=limit).contains(&meta.len()) {
        return Err("Expected a regular file within the map size limit".into());
    }
    Ok(meta.len())
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let size = file_size(path, limit)?;
    let mut bytes = Vec::with_capacity(size as usize);
    File::open(path)
        .map_err(io_error)?
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 != size {
        return Err("File changed while reading".into());
    }
    Ok(bytes)
}

fn stored_bytes(folder: &Path, name: &str) -> Result<Vec<u8>, String> {
    if !is_managed(name) {
        return Err("Invalid map key".into());
    }
    let bytes = read_file(&folder.join(name), MAX_BYTES)?;
    if content_key(&bytes) != name {
        return Err("Map contents no longer match the saved map".into());
    }
    Ok(bytes)
}

pub(crate) fn read(profile: ProfileId, name: &str) -> Result<Vec<u8>, String> {
    stored_bytes(&directory(profile)?, name)
}

#[derive(Serialize, Deserialize)]
struct Metadata {
    title: String,
    players: usize,
    size: u64,
}

impl Metadata {
    fn item(self, name: String, source: Source, digest: String) -> Item {
        let location = match &source {
            Source::Installed(path) | Source::Disk(path) | Source::Member { path, .. } => {
                path.to_string_lossy().into_owned()
            }
            #[cfg(not(target_arch = "wasm32"))]
            Source::Download(url) => url.clone(),
        };
        Item {
            expected_hash: Some(digest),
            name,
            title: self.title,
            players: self.players,
            size: self.size,
            location,
            source,
        }
    }
}

/// Validate the battlefield, not just its optional preview. Imported starts are
/// consecutive, distinct cells on the isometric diamond. Later authored
/// waypoints may be script destinations, not additional player slots.
fn inspect(profile: ProfileId, data: &[u8], fallback: &str) -> Result<Metadata, String> {
    if data.is_empty() || data.len() as u64 > MAX_BYTES {
        return Err("Map must be between one byte and 8 MiB".into());
    }
    let ini = Ini::parse(data)?;
    let basic = |key| ini.get("Basic", key).unwrap_or_default().trim();
    let multiplayer = basic("MultiplayerOnly").to_ascii_lowercase();
    // Scripted missions can advertise MultiplayerOnly and carry numbered
    // waypoints for AI teams. Respect an explicit limit on human starts.
    let max_players = ["MaxPlayer", "MaxPlayers"]
        .into_iter()
        .find_map(|key| basic(key).parse::<usize>().ok().filter(|&n| n > 0));
    if matches!(multiplayer.as_str(), "no" | "false" | "0")
        || (multiplayer.is_empty() && !basic("Player").is_empty())
        || max_players == Some(1)
    {
        return Err("Choose a skirmish map, not a campaign mission".into());
    }
    let mut modes = basic("GameMode")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    if modes.peek().is_some()
        && modes.all(|mode| {
            ["coop", "cooperative", "specialmission"]
                .iter()
                .any(|key| mode.eq_ignore_ascii_case(key))
        })
    {
        return Err("Mission-only maps cannot be used as skirmish maps".into());
    }
    if !ini.section("IsoMapPack5").is_some_and(|rows| {
        rows.iter()
            .any(|(k, value)| k.parse::<u32>().is_ok() && !value.trim().is_empty())
    }) {
        return Err("The map has no terrain data".into());
    }
    let exported = map::exported_seats(data);
    if ini.section("RERA21").is_some() && exported.is_none() {
        return Err("Invalid exported map header or starts".into());
    }
    drop(ini);
    let (map, title) = map::Map::parse_with_name(data)?;
    if rules(profile).theater_ini(&map.theater).is_none() {
        return Err("This theater is unavailable in the chosen game".into());
    }
    let [left, top, width, height] = map.local;
    if left < 0
        || top < 0
        || width <= 0
        || height <= 0
        || left.saturating_add(width) > map.width as i32
        || top.saturating_add(height) > map.height as i32
        || map
            .waypoints
            .values()
            .any(|&(x, y)| x >= MAX_MAP_AXIS || y >= MAX_MAP_AXIS)
    {
        return Err("Map bounds are invalid".into());
    }
    let players = exported.unwrap_or_else(|| {
        let limit = max_players
            .unwrap_or(CLASSIC_MAX_SEATS)
            .min(CLASSIC_MAX_SEATS);
        (0..limit as u32)
            .take_while(|i| map.waypoints.contains_key(i))
            .count()
    });
    if !(2..=SOLO_MAX_SEATS).contains(&players) {
        return Err("Map needs at least two valid starts".into());
    }
    let mut seen = HashSet::with_capacity(players);
    for id in 0..players as u32 {
        let &(x, y) = map.waypoints.get(&id).ok_or("Missing start waypoint")?;
        let dx = x - y + map.width as i32 - 1;
        let dy = x + y - map.width as i32 - 1;
        if !(0..2 * map.width as i32 - 1).contains(&dx)
            || !(0..2 * map.height as i32).contains(&dy)
            || !seen.insert((x, y))
        {
            return Err("Map starts overlap or lie outside the battlefield".into());
        }
    }
    Ok(Metadata {
        title: display_title(title.as_deref().unwrap_or_default(), fallback),
        players,
        size: data.len() as u64,
    })
}

fn cached_item(folder: &Path, name: &str) -> Result<Item, String> {
    let digest = managed_hash(name).ok_or("Invalid map key")?;
    let path = folder.join(name);
    let size = file_size(&path, MAX_BYTES)?;
    let raw = read_file(&path.with_extension("json"), 4096)?;
    let mut info: Metadata = serde_json::from_slice(&raw).map_err(|_| "Invalid map metadata")?;
    if info.size != size || !(2..=SOLO_MAX_SEATS).contains(&info.players) {
        return Err("Map metadata does not match the file".into());
    }
    info.title = clean_title(&info.title);
    Ok(info.item(name.to_owned(), Source::Installed(path), digest.to_owned()))
}

pub(crate) fn lookup(profile: ProfileId, name: &str) -> Result<Item, String> {
    cached_item(&directory(profile)?, name)
}

pub(crate) fn list(profile: ProfileId) -> Result<Vec<Item>, String> {
    collect(profile, &directory(profile)?, false)
}

pub(crate) fn publish(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut temp =
        NamedTempFile::new_in(path.parent().ok_or("Missing map folder")?).map_err(io_error)?;
    temp.write_all(data).map_err(io_error)?;
    temp.as_file().sync_all().map_err(io_error)?;
    temp.persist_noclobber(path)
        .map_err(|e| io_error(e.error))?;
    Ok(())
}

fn save_to(
    folder: &Path,
    profile: ProfileId,
    filename: &str,
    data: &[u8],
    label: &str,
) -> Result<Item, String> {
    if !safe_leaf(filename) || !supported(profile, filename) {
        return Err("Unsupported map filename for this game".into());
    }
    let mut info = inspect(profile, data, filename)?;
    if !label.is_empty() {
        info.title = display_title(label, filename);
    }
    let name = content_key(data);
    let path = folder.join(&name);
    if path.symlink_metadata().is_ok() {
        stored_bytes(folder, &name)?;
        return cached_item(folder, &name);
    }
    let sidecar = path.with_extension("json");
    let raw = serde_json::to_vec(&info).map_err(|_| "Cannot encode map metadata")?;
    publish(&sidecar, &raw)?;
    if let Err(err) = publish(&path, data) {
        let _ = fs::remove_file(sidecar);
        return Err(err);
    }
    let digest = managed_hash(&name).ok_or("Invalid map key")?.to_owned();
    Ok(info.item(name, Source::Installed(path), digest))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn install(profile: ProfileId, filename: &str, data: &[u8]) -> Result<Item, String> {
    save_to(&directory(profile)?, profile, filename, data, "")
}

fn move_to_trash(folder: &Path, name: &str) -> Result<(), String> {
    cached_item(folder, name)?;
    stored_bytes(folder, name)?;
    let path = folder.join(name);
    let trash = folder.join("Trash");
    ensure_folder(&trash)?;
    // A fresh private subdirectory preserves earlier removals of the same map.
    let bin = tempfile::Builder::new()
        .prefix("removed-")
        .tempdir_in(&trash)
        .map_err(io_error)?
        .keep();
    let sidecar = path.with_extension("json");
    let dest = bin.join(name);
    fs::rename(&path, &dest).map_err(io_error)?;
    if let Err(err) = fs::rename(sidecar, dest.with_extension("json")) {
        fs::rename(dest, path).map_err(io_error)?;
        return Err(io_error(err));
    }
    Ok(())
}

pub(crate) fn remove(profile: ProfileId, name: &str) -> Result<(), String> {
    move_to_trash(&directory(profile)?, name)
}

fn candidate(profile: ProfileId, path: PathBuf, rows: &mut Vec<Item>) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| safe_leaf(s))
        .ok_or("Invalid map filename")?;
    if bundle::supported(name) {
        return bundle::append(profile, &path, rows);
    }
    if !supported(profile, name) {
        return Err("Not a supported map file".into());
    }
    let bytes = read_file(&path, MAX_BYTES)?;
    let info = inspect(profile, &bytes, name)?;
    rows.push(info.item(
        name.to_owned(),
        Source::Disk(path),
        format!("{:x}", Sha256::digest(&bytes)),
    ));
    Ok(())
}

pub(crate) fn scan(profile: ProfileId, path: &Path) -> Result<Vec<Item>, String> {
    collect(profile, path, true)
}

/// Directory scans only discover external files. The library additionally
/// resolves installed entries and never descends into its recycle directory.
fn collect(profile: ProfileId, path: &Path, recursive: bool) -> Result<Vec<Item>, String> {
    let meta = path.symlink_metadata().map_err(io_error)?;
    if link(&meta) {
        return Err("Select the original directory or map".into());
    }
    if meta.is_file() {
        let mut rows = Vec::new();
        candidate(profile, path.into(), &mut rows)?;
        return Ok(deduplicate(rows));
    }
    if !meta.is_dir() {
        return Err("Select a directory or map file".into());
    }
    let mut queue = vec![(path.to_path_buf(), 0)];
    let mut remaining = MAX_ENTRIES;
    let mut rows = Vec::new();
    while let Some((dir, depth)) = queue.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if depth == 0 => return Err(io_error(err)),
            Err(_) => continue,
        };
        for file in entries.flatten() {
            remaining = remaining
                .checked_sub(1)
                .ok_or("Choose a smaller search folder")?;
            let Ok(meta) = file.path().symlink_metadata() else {
                continue;
            };
            if link(&meta) {
                continue;
            }
            if meta.is_dir() {
                if recursive
                    && depth < MAX_DEPTH
                    && !file.file_name().to_string_lossy().starts_with('.')
                {
                    queue.push((file.path(), depth + 1));
                }
            } else if meta.is_file()
                && let Some(name) = file.file_name().to_str()
            {
                if is_managed(name) {
                    if !recursive && let Ok(row) = cached_item(&dir, name) {
                        rows.push(row);
                    }
                } else if supported(profile, name) || bundle::supported(name) {
                    // A broken individual file does not hide other maps.
                    let _ = candidate(profile, file.path(), &mut rows);
                }
                if rows.len() > MAX_ROWS {
                    return Err("Too many maps. Choose a smaller search folder".into());
                }
            }
        }
    }
    Ok(deduplicate(rows))
}

fn deduplicate(mut rows: Vec<Item>) -> Vec<Item> {
    // First preference is the managed copy, then the lexically first source.
    rows.sort_unstable_by(|a, b| {
        (&a.expected_hash, !a.installed(), &a.location).cmp(&(
            &b.expected_hash,
            !b.installed(),
            &b.location,
        ))
    });
    rows.dedup_by(|a, b| a.expected_hash == b.expected_hash);
    rows.sort_unstable_by(|a, b| {
        (&a.title, &a.name, &a.location).cmp(&(&b.title, &b.name, &b.location))
    });
    rows
}

fn materialize(item: &Item) -> Result<Vec<u8>, String> {
    let bytes = match &item.source {
        Source::Installed(path) | Source::Disk(path) => read_file(path, MAX_BYTES)?,
        Source::Member { path, offset } => bundle::read_member(path, *offset, item.size)?,
        #[cfg(not(target_arch = "wasm32"))]
        Source::Download(url) => remote::download(url)?,
    };
    item.verify(&bytes)?;
    Ok(bytes)
}

pub(crate) fn import(profile: ProfileId, item: &Item) -> Result<Item, String> {
    let bytes = materialize(item)?;
    save_to(
        &directory(profile)?,
        profile,
        &item.name,
        &bytes,
        &item.title,
    )
}
