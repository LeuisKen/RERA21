//! Inspect map-pack members as data. Never mount the archive's rule files,
//! extract arbitrary paths, or hold the archive in the UI.
use super::{
    File, Item, MAX_BYTES, MAX_ROWS, Path, ProfileId, Source, file_size, inspect, io_error,
    read_file,
};
use rera21_assets::mix::Mix;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

const MAX_BUNDLE: u64 = 64 * 1024 * 1024;

pub(super) fn supported(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("mmx"))
}

pub(super) fn append(profile: ProfileId, path: &Path, rows: &mut Vec<Item>) -> Result<(), String> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("Invalid map pack name")?;
    let bytes = read_file(path, MAX_BUNDLE)?;
    let mix = Mix::parse(&bytes)?;
    let initial = rows.len();
    // Overlapping records must not turn a bounded file into unbounded work.
    let mut budget = MAX_BUNDLE;
    for entry in mix.entries() {
        if entry.len == 0 || entry.len as u64 > MAX_BYTES {
            continue;
        }
        budget = budget
            .checked_sub(entry.len as u64)
            .ok_or("Map pack is too large")?;
        let Some(raw) = mix.get_id(entry.id) else {
            continue;
        };
        if !raw
            .windows(5)
            .any(|slice| slice.eq_ignore_ascii_case(b"[Map]"))
        {
            continue;
        }
        let filename = format!("{stem}-{:08x}.map", entry.id);
        let Ok(info) = inspect(profile, raw, &filename) else {
            continue;
        };
        let source = Source::Member {
            path: path.into(),
            offset: entry.offset as u64,
        };
        rows.push(info.item(filename, source, format!("{:x}", Sha256::digest(raw))));
        if rows.len() > MAX_ROWS {
            return Err("Too many maps in this pack".into());
        }
    }
    if rows.len() == initial {
        return Err("No compatible skirmish maps in this pack".into());
    }
    Ok(())
}

pub(super) fn read_member(path: &Path, offset: u64, size: u64) -> Result<Vec<u8>, String> {
    let total = file_size(path, MAX_BUNDLE)?;
    if size > MAX_BYTES || offset.saturating_add(size) > total {
        return Err("Map pack changed after scanning".into());
    }
    let mut file = File::open(path).map_err(io_error)?;
    file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
    let mut data = vec![0; size as usize];
    file.read_exact(&mut data).map_err(io_error)?;
    Ok(data)
}
