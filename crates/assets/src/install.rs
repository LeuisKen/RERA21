//! Native installation of player-supplied MIX sets. Only names from the profile
//! are written. Neither ZIP paths nor unrelated files become part of an import.
use crate::mix;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

pub const LIMIT: u64 = 1 << 30;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn check_mix(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err("invalid MIX type or size".into());
    }
    let mut header = Vec::new();
    File::open(path)?.take(787_000).read_to_end(&mut header)?;
    if mix::parse_index(&header, meta.len() as usize)?.is_empty() {
        return Err("empty MIX index".into());
    }
    Ok(())
}

/// Return original file names in profile order, including on case-sensitive disks.
pub fn check_directory(dir: &Path, names: &[&str]) -> Result<Vec<PathBuf>> {
    let mut found = vec![None; names.len()];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(i) = names
            .iter()
            .position(|n| entry.file_name().eq_ignore_ascii_case(n))
        else {
            continue;
        };
        if found[i].replace(entry.path()).is_some() {
            return Err(format!("Duplicate file: {}", names[i]).into());
        }
    }
    names
        .iter()
        .zip(found)
        .map(|(name, path)| {
            let path = path.ok_or_else(|| format!("Missing {name}"))?;
            check_mix(&path).map_err(|err| format!("{name}: {err}"))?;
            Ok(path)
        })
        .collect()
}

/// Stream the whole file, including a final EOF read for ZIP CRC validation.
/// The callback may cancel the job between chunks.
pub fn stream(
    mut input: impl Read,
    mut output: impl Write,
    limit: u64,
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<(u64, u32)> {
    let mut buffer = [0; 64 * 1024];
    let mut count = 0;
    let mut hash = crc32fast::Hasher::new();
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > limit {
            return Err("File exceeds size limit".into());
        }
        progress(n as u64)?;
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
    Ok((count, hash.finalize()))
}

/// Only the owner may read the directory.
#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

/// Create a new directory or leave the destination untouched on failure.
/// Returns CRCs in profile order for subsequent verification of managed copies.
pub fn install(
    source: &Path,
    dest: &Path,
    names: &[&str],
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<Vec<u32>> {
    if names.is_empty()
        || names
            .iter()
            .any(|n| n.is_empty() || n.contains(['/', '\\', ':']) || !n.ends_with(".mix"))
    {
        return Err("Invalid profile file list".into());
    }
    create_private_dir(dest)?;
    let result = (|| -> Result<_> {
        let mut remaining = LIMIT;
        let mut hashes = vec![0; names.len()];
        let mut extract = |i: usize, size: u64, input: &mut dyn Read| -> Result<()> {
            remaining = remaining.checked_sub(size).ok_or("Import exceeds 1 GiB")?;
            let out = File::create_new(dest.join(names[i]))?;
            let (len, hash) = stream(input, out, size, &mut progress)?;
            if len != size {
                return Err("Incomplete MIX file".into());
            }
            hashes[i] = hash;
            Ok(())
        };
        if source.is_dir() {
            for (i, path) in check_directory(source, names)?.iter().enumerate() {
                let mut file = File::open(path)?;
                extract(i, file.metadata()?.len(), &mut file)?;
            }
        } else {
            let meta = fs::metadata(source)?;
            if !meta.is_file() || meta.len() > LIMIT {
                return Err("Invalid archive or ZIP exceeds 1 GiB".into());
            }
            let mut zip = ZipArchive::new(BufReader::new(File::open(source)?))?;
            if zip.len() > 4096 || zip.has_overlapping_files()? {
                return Err("Invalid ZIP layout".into());
            }
            let mut parent = None;
            for index in 0..zip.len() {
                let raw = zip.by_index_raw(index)?;
                let name = raw.name();
                if name.starts_with("__MACOSX/") || raw.is_dir() {
                    continue;
                }
                let (folder, leaf) = name.rsplit_once('/').unwrap_or(("", name));
                let Some(i) = names.iter().position(|n| leaf.eq_ignore_ascii_case(n)) else {
                    continue;
                };
                if name.starts_with('/')
                    || name.contains(['\\', ':', '\0'])
                    || folder.split('/').any(|part| matches!(part, "." | ".."))
                    || !raw.is_file()
                    || raw.encrypted()
                    || parent.as_deref().is_some_and(|p| p != folder)
                {
                    return Err("Unsafe or ambiguous MIX entry".into());
                }
                parent = Some(folder.to_owned());
                let size = raw.size();
                drop(raw);
                extract(i, size, &mut zip.by_index(index)?)?;
            }
        }
        check_directory(dest, names)?;
        Ok(hashes)
    })();
    if result.is_err() {
        // Only remove the files we could have created in the fresh directory.
        for name in names {
            let _ = fs::remove_file(dest.join(name));
        }
        let _ = fs::remove_dir(dest);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    const NAMES: &[&str] = &["language.mix", "ra2.mix", "multi.mix"];

    fn pack(path: &Path, members: &[&str]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut mix = vec![1, 0];
        for word in [5u32, 123, 0, 5] {
            mix.extend(word.to_le_bytes());
        }
        mix.extend(b"hello");
        for &name in members {
            if name == "link" {
                zip.add_symlink("ra2.mix", "language.mix", options).unwrap();
            } else {
                zip.start_file(name, options).unwrap();
                zip.write_all(&mix).unwrap();
            }
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_import_only_writes_required_files_and_never_overwrites_an_install() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("input.zip");
        let dest = tmp.path().join("copy");
        pack(
            &zip,
            &[
                "game/RA2.MIX",
                "game/language.mix",
                "game/multi.mix",
                "game/other.exe",
            ],
        );
        let hashes = install(&zip, &dest, NAMES, |_| Ok(())).unwrap();
        assert_eq!(hashes.len(), 3);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
        assert!(!dest.join("other.exe").exists());
        fs::write(dest.join("ra2.mix"), b"existing").unwrap();
        assert!(install(&zip, &dest, NAMES, |_| Ok(())).is_err());
        assert_eq!(fs::read(dest.join("ra2.mix")).unwrap(), b"existing");
    }

    #[test]
    fn unsafe_or_incomplete_zip_leaves_no_partial_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("input.zip");
        let dest = tmp.path().join("copy");
        for entries in [
            &["language.mix", "multi.mix"][..],
            &["ra2.mix", "RA2.MIX", "language.mix", "multi.mix"],
            &["other/ra2.mix", "language.mix", "multi.mix"],
            &["../ra2.mix", "../language.mix", "../multi.mix"],
            &["link", "language.mix", "multi.mix"],
        ] {
            pack(&zip, entries);
            assert!(
                install(&zip, &dest, NAMES, |_| Ok(())).is_err(),
                "{entries:?}"
            );
            assert!(!dest.exists());
            assert!(!tmp.path().join("ra2.mix").exists());
        }
    }

    #[test]
    fn cancellation_and_crc_failure_discard_staged_data() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("input.zip");
        let dest = tmp.path().join("copy");
        pack(&zip, NAMES);
        assert!(install(&zip, &dest, NAMES, |_| Err(io::Error::other("cancelled"))).is_err());
        assert!(!dest.exists());
        let mut data = fs::read(&zip).unwrap();
        let p = data.windows(5).position(|s| s == b"hello").unwrap();
        data[p] ^= 1;
        fs::write(&zip, data).unwrap();
        assert!(install(&zip, &dest, NAMES, |_| Ok(())).is_err());
        assert!(!dest.exists());
    }
}
