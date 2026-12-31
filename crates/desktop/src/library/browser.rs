//! A browser mount exposes a flat list of names and lengths. MIX offsets stay
//! relative to the original host file, including entries in nested archives.
use super::{DiskFile, MAX_BYTES, MAX_ENTRIES, MAX_LOGICAL_PATH, MAX_READ, is_game_data_name};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const ROOT: &str = "/game";

fn flat_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= MAX_LOGICAL_PATH
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

pub(super) fn index(
    roots: &[PathBuf],
    mut files: Vec<(String, u64)>,
) -> Result<HashMap<String, DiskFile>, String> {
    let [root] = roots else {
        return Err("Expected a single browser resource root".into());
    };
    if root != Path::new(ROOT) {
        return Err("Invalid browser resource root".into());
    }
    if files.len() > MAX_ENTRIES {
        return Err("Browser resource entry limit exceeded".into());
    }
    // Match the native walk's first hit in filename order. Preserve spelling
    // in the path because the host can distinguish uppercase and lowercase.
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut by_name = HashMap::new();
    for (name, size) in files {
        if !flat_name(&name) || size > MAX_BYTES as u64 {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if !is_game_data_name(&key) || (size == 0 && key.ends_with(".mix")) {
            continue;
        }
        by_name.entry(key).or_insert_with(|| DiskFile {
            path: root.join(name),
            size,
        });
    }
    Ok(by_name)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn read_file_range(path: &Path, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    read_range(path, offset, len, crate::host_read)
}

fn read_range(
    path: &Path,
    offset: u64,
    len: u64,
    read: impl FnOnce(&str, u64, usize) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let name = path
        .strip_prefix(ROOT)
        .ok()
        .and_then(Path::to_str)
        .filter(|name| flat_name(name))
        .ok_or("Invalid browser resource path")?;
    if len > MAX_READ as u64
        || offset
            .checked_add(len)
            .is_none_or(|end| end > MAX_BYTES as u64)
    {
        return Err("Browser read range out of bounds".into());
    }
    // The host verifies the range against the mounted file's current length.
    let bytes = read(name, offset, len as usize)?;
    if bytes.len() != len as usize {
        return Err(format!(
            "Unexpected browser read length for {name} at {offset}"
        ));
    }
    Ok(bytes)
}

/// Keep absolute archive offsets like a native File, but expose only the
/// selected MIX region to music and movie decoders.
pub(crate) struct BrowserReader {
    path: Arc<PathBuf>,
    start: u64,
    cursor: u64,
    end: u64,
}

impl BrowserReader {
    pub(crate) fn open(path: Arc<PathBuf>, start: u64, len: u64) -> Result<Self, String> {
        let end = start
            .checked_add(len)
            .filter(|&x| x <= MAX_BYTES as u64)
            .ok_or("Invalid browser stream range")?;
        Ok(Self {
            path,
            start,
            cursor: start,
            end,
        })
    }
}

impl Read for BrowserReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (self.end - self.cursor).min(out.len().min(MAX_READ) as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let data = super::read_file_range(&self.path, self.cursor, n as u64)
            .map_err(std::io::Error::other)?;
        out[..n].copy_from_slice(&data);
        self.cursor += n as u64;
        Ok(n)
    }
}

impl Seek for BrowserReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let at = match from {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.cursor.checked_add_signed(by),
            SeekFrom::End(by) => self.end.checked_add_signed(by),
        }
        .filter(|at| (self.start..=self.end).contains(at))
        .ok_or(std::io::ErrorKind::InvalidInput)?;
        self.cursor = at;
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_seeks_in_archive_coordinates_but_exposes_only_the_selected_region() {
        let dir = tempfile::tempdir().unwrap();
        let path = Arc::new(dir.path().join("pack.mix"));
        std::fs::write(&*path, b"xxfilmzz").unwrap();
        let mut f = BrowserReader::open(path.clone(), 2, 4).unwrap();
        assert_eq!(f.stream_position().unwrap(), 2);
        let mut bytes = [0; 8];
        assert_eq!(f.read(&mut bytes).unwrap(), 4);
        assert_eq!(&bytes[..4], b"film");
        assert_eq!(f.read(&mut bytes).unwrap(), 0);
        assert!(f.seek(SeekFrom::Start(1)).is_err());
        assert!(f.seek(SeekFrom::Current(1)).is_err());
        assert_eq!(f.seek(SeekFrom::End(-2)).unwrap(), 4);
        assert_eq!(f.read(&mut bytes).unwrap(), 2);
        assert_eq!(&bytes[..2], b"lm");
        assert!(BrowserReader::open(path.clone(), u64::MAX, 1).is_err());
        assert!(BrowserReader::open(path, MAX_BYTES as u64, 1).is_err());
    }

    #[test]
    fn flat_mount_keeps_original_names_and_first_valid_hit() {
        let files = [
            ("ra2.mix", 10),
            ("RA2.MIX", 20),
            ("LANGUAGE.MIX", 0),
            ("language.mix", 40),
            ("map.mpr", 5),
            ("../bad.mix", 1),
            ("sub\\bad.mix", 1),
            ("C:bad.mix", 1),
            ("ignored.txt", 1),
            ("oversize.mix", MAX_BYTES as u64 + 1),
        ];
        let files = files
            .into_iter()
            .map(|(name, size)| (name.into(), size))
            .collect();
        let found = index(&[ROOT.into()], files).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(found["ra2.mix"].path, Path::new("/game/RA2.MIX"));
        assert_eq!(found["ra2.mix"].size, 20);
        assert_eq!(found["language.mix"].size, 40);
        assert_eq!(found["map.mpr"].size, 5);
        assert!(index(&["/other".into()], Vec::new()).is_err());
        assert!(index(&[ROOT.into(), ROOT.into()], Vec::new()).is_err());
    }

    #[test]
    fn reads_only_the_requested_span_and_rejects_inexact_replies() {
        let path = Path::new("/game/RA2.MIX");
        let bytes = read_range(path, 1024, 2, |name, offset, len| {
            assert_eq!((name, offset, len), ("RA2.MIX", 1024, 2));
            Ok(vec![7, 8])
        })
        .unwrap();
        assert_eq!(bytes, [7, 8]);
        assert!(read_range(path, 1024, 2, |_, _, _| Ok(vec![7])).is_err());
        assert!(read_range(path, 1024, 2, |_, _, _| Ok(vec![7, 8, 9])).is_err());
    }

    #[test]
    fn invalid_ranges_and_unmounted_paths_never_reach_host() {
        for (path, offset, len) in [
            ("/game/sub/foo.mix", 0, 1),
            ("/game/../foo.mix", 0, 1),
            ("/other/foo.mix", 0, 1),
            ("/game/foo.mix", u64::MAX, 1),
            ("/game/foo.mix", MAX_BYTES as u64, 1),
            ("/game/foo.mix", 0, MAX_READ as u64 + 1),
        ] {
            assert!(read_range(Path::new(path), offset, len, |_, _, _| unreachable!()).is_err());
        }
    }
}
