//! Native installation of player-supplied MIX sets. Only names from the profile
//! are written. Neither ZIP paths nor unrelated files become part of an import.
use crate::mix;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

pub const LIMIT: u64 = 1 << 30;
pub const MAX_SUBTITLE_BYTES: u64 = 4 * 1024 * 1024;
const MIX_HEADER_BYTES: u64 = 787_000;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn subtitle(name: &str) -> bool {
    matches!(name, "subtitle.txt" | "subtitlemd.txt")
}

/// Some localized bundles store the base subtitle table in the expansion's
/// language pack. Only this one entry belongs to the base game.
fn ra2_subtitle_entry(prefix: &[u8], total_len: usize) -> Option<mix::Entry> {
    let id = mix::hash_filename("subtitle.txt");
    mix::parse_index(prefix, total_len)
        .ok()?
        .into_iter()
        .find(|e| e.id == id && (1..=MAX_SUBTITLE_BYTES).contains(&(e.len as u64)))
}

fn subtitle_record(file: &mut File) -> Option<mix::Entry> {
    let size = file.metadata().ok()?.len();
    if size > LIMIT {
        return None;
    }
    let mut prefix = vec![0; size.min(MIX_HEADER_BYTES) as usize];
    file.read_exact(&mut prefix).ok()?;
    ra2_subtitle_entry(&prefix, size as usize)
}

/// Read just the base game's subtitle table without mounting the other
/// resources in a shared language pack.
pub fn read_ra2_subtitles(path: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let entry = subtitle_record(&mut file)?;
    file.seek(SeekFrom::Start(entry.offset as u64)).ok()?;
    let mut bytes = vec![0; entry.len];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

// Read through EOF to check the ZIP member's CRC, retaining only the selected
// range. A damaged optional pack does not prevent a base-only installation.
fn companion_subtitle(
    input: &mut dyn Read,
    size: u64,
    progress: &mut impl FnMut(u64) -> io::Result<()>,
) -> Result<Option<Vec<u8>>> {
    if size > LIMIT {
        return Ok(None);
    }
    let mut prefix = vec![0; size.min(MIX_HEADER_BYTES) as usize];
    if input.read_exact(&mut prefix).is_err() {
        return Ok(None);
    }
    let Some(entry) = ra2_subtitle_entry(&prefix, size as usize) else {
        return Ok(None);
    };
    let mut reader = prefix.as_slice().chain(input);
    let mut bytes = Vec::with_capacity(entry.len);
    let mut buffer = [0; 64 * 1024];
    let mut pos = 0;
    loop {
        progress(0)?;
        let Ok(n) = reader.read(&mut buffer) else {
            return Ok(None);
        };
        if n == 0 {
            return Ok((pos == size as usize).then_some(bytes));
        }
        if pos + n > size as usize {
            return Ok(None);
        }
        let start = pos.max(entry.offset);
        let end = (pos + n).min(entry.offset + entry.len);
        if start < end {
            bytes.extend_from_slice(&buffer[start - pos..end - pos]);
        }
        pos += n;
    }
}

fn check_mix(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err("invalid MIX type or size".into());
    }
    check_index(File::open(path)?, meta.len())
}

fn check_index(input: impl Read, size: u64) -> Result<()> {
    let mut header = Vec::new();
    input.take(MIX_HEADER_BYTES).read_to_end(&mut header)?;
    if mix::parse_index(&header, size as usize)?.is_empty() {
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

/// Resolve only descendants of the folder selected by the player. In particular,
/// selecting "game" alone does not authorize reading a sibling "maps" folder.
pub fn layout(root: &Path, required: &[&str]) -> Result<(PathBuf, Option<PathBuf>)> {
    let mut game = None;
    let mut maps = None;
    let mut flat = false;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        flat |= required.iter().any(|n| name.eq_ignore_ascii_case(n));
        let target = if name.eq_ignore_ascii_case("game") {
            &mut game
        } else if name.eq_ignore_ascii_case("maps") {
            &mut maps
        } else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if entry.metadata()?.file_attributes() & 0x400 != 0 {
                continue;
            }
        }
        if target.replace(entry.path()).is_some() {
            return Err("Ambiguous game data folder".into());
        }
    }
    Ok((
        game.filter(|_| !flat).unwrap_or_else(|| root.to_owned()),
        maps,
    ))
}

type PackageZip = ZipArchive<BufReader<File>>;

fn zip_subtitles(
    zip: &mut PackageZip,
    game: &str,
    progress: &mut impl FnMut(u64) -> io::Result<()>,
) -> Result<Option<Vec<u8>>> {
    let mut candidate = None;
    for index in 0..zip.len() {
        let raw = zip.by_index_raw(index)?;
        let name = raw.name();
        let (folder, leaf) = name.rsplit_once('/').unwrap_or(("", name));
        if folder == game
            && leaf.eq_ignore_ascii_case("langmd.mix")
            && raw.is_file()
            && !raw.encrypted()
            && candidate.replace(index).is_some()
        {
            return Err("Ambiguous companion language pack".into());
        }
    }
    let Some(mut input) = candidate.and_then(|i| zip.by_index(i).ok()) else {
        return Ok(None);
    };
    let size = input.size();
    companion_subtitle(&mut input, size, progress)
}

fn open_zip(source: &Path) -> Result<PackageZip> {
    let meta = fs::metadata(source)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err("Invalid archive or ZIP exceeds 1 GiB".into());
    }
    let mut zip = ZipArchive::new(BufReader::new(File::open(source)?))?;
    if zip.len() > 4096 || zip.has_overlapping_files()? {
        return Err("Invalid ZIP layout".into());
    }
    Ok(zip)
}

struct ZipSet {
    folder: Option<String>,
    members: Vec<Option<usize>>,
}

// Each profile must come from one unambiguous directory. Two profiles in
// one archive may live in separate directories. Inspection and installation
// must agree on the paths and file types they accept.
fn zip_sets<const N: usize>(
    zip: &mut PackageZip,
    groups: [&[&str]; N],
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<[ZipSet; N]> {
    let mut sets = groups.map(|names| ZipSet {
        folder: None,
        members: vec![None; names.len()],
    });
    let mut remaining = LIMIT;
    for index in 0..zip.len() {
        progress(0)?;
        let raw = zip.by_index_raw(index)?;
        let name = raw.name();
        if name.starts_with("__MACOSX/") || raw.is_dir() {
            continue;
        }
        let (folder, leaf) = name.rsplit_once('/').unwrap_or(("", name));
        for (names, set) in groups.iter().zip(&mut sets) {
            let Some(i) = names.iter().position(|n| leaf.eq_ignore_ascii_case(n)) else {
                continue;
            };
            if name.starts_with('/')
                || name.contains(['\\', ':', '\0'])
                || folder.split('/').any(|part| matches!(part, "." | ".."))
                || !raw.is_file()
                || raw.encrypted()
                || set.folder.as_deref().is_some_and(|p| p != folder)
                || set.members[i].replace(index).is_some()
            {
                return Err("Unsafe or ambiguous MIX entry".into());
            }
            set.folder.get_or_insert_with(|| folder.to_owned());
            remaining = remaining
                .checked_sub(raw.size())
                .ok_or("Import exceeds 1 GiB")?;
        }
    }
    Ok(sets)
}

/// Probe MIX indexes without staging files. Full decompression and CRC
/// verification belong to the subsequent, explicitly requested import.
pub fn probe_zip<const N: usize>(
    source: &Path,
    groups: [&[&str]; N],
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<[bool; N]> {
    let mut zip = open_zip(source)?;
    let sets = zip_sets(&mut zip, groups, &mut progress)?;
    let mut supported = [false; N];
    for (ready, set) in supported.iter_mut().zip(sets) {
        if set.folder.is_none() || set.members.iter().any(Option::is_none) {
            continue;
        }
        *ready = true;
        for index in set.members.into_iter().flatten() {
            progress(0)?;
            let input = zip.by_index(index)?;
            let size = input.size();
            if check_index(input, size).is_err() {
                *ready = false;
                break;
            }
        }
    }
    Ok(supported)
}

/// Per-file checksums cover exactly what was installed, including optional files.
pub struct Installed {
    pub required: Vec<u32>,
    pub additional: BTreeMap<String, u32>,
}

/// Create a new directory or leave the destination untouched on failure.
pub fn install(
    source: &Path,
    dest: &Path,
    names: &[&str],
    progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<Vec<u32>> {
    Ok(install_package(source, dest, names, &[], |_| Ok(Vec::new()), progress)?.required)
}

/// Stage profile archives, then look up the registered mission names in the
/// staged game data. Neither the ZIP nor a neighbouring mod defines that list.
pub fn install_package(
    source: &Path,
    dest: &Path,
    names: &[&str],
    optional: &[&str],
    missions: impl FnOnce(&Path) -> Result<Vec<String>>,
    progress: impl FnMut(u64) -> io::Result<()>,
) -> Result<Installed> {
    install_with_budget(
        source,
        dest,
        names,
        optional,
        missions,
        progress,
        &mut ImportBudget::new(&[]),
    )
}

/// A single source can supply two profiles. Account for both in one transaction,
/// with separate space for the host's explicitly listed movie packs. Neither
/// budget can borrow from the other or increase the per-file or ZIP limit.
pub struct ImportBudget<'a> {
    movies: &'a [&'a str],
    data_left: u64,
    movies_left: u64,
}

impl<'a> ImportBudget<'a> {
    pub fn new(movies: &'a [&'a str]) -> Self {
        Self {
            movies,
            data_left: LIMIT,
            movies_left: LIMIT,
        }
    }

    fn charge(&mut self, name: &str, size: u64) -> Result<()> {
        let (left, error) = if self.movies.contains(&name) {
            (&mut self.movies_left, "Movie packs exceed 1 GiB")
        } else {
            (&mut self.data_left, "Import exceeds 1 GiB")
        };
        *left = left.checked_sub(size).ok_or(error)?;
        Ok(())
    }
}

pub fn install_with_budget(
    source: &Path,
    dest: &Path,
    names: &[&str],
    optional: &[&str],
    missions: impl FnOnce(&Path) -> Result<Vec<String>>,
    mut progress: impl FnMut(u64) -> io::Result<()>,
    budget: &mut ImportBudget<'_>,
) -> Result<Installed> {
    let safe = |name: &str| !name.is_empty() && !name.contains(['/', '\\', ':', '\0']);
    if names.is_empty()
        || names.iter().any(|n| !safe(n) || !n.ends_with(".mix"))
        || optional
            .iter()
            .any(|n| !safe(n) || !(n.ends_with(".mix") || subtitle(n)))
    {
        return Err("Invalid profile file list".into());
    }
    create_private_dir(dest)?;
    let mut created = Vec::new();
    let result = (|| -> Result<_> {
        let package = if source.is_dir() {
            None
        } else {
            let mut zip = open_zip(source)?;
            let [set] = zip_sets(&mut zip, [names], &mut progress)?;
            Some((zip, set))
        };
        let mut hashes = BTreeMap::new();
        let mut extract = |name: &str, size: u64, input: &mut dyn Read| -> Result<()> {
            if subtitle(name) && size > MAX_SUBTITLE_BYTES {
                return Err("Subtitle file exceeds size limit".into());
            }
            budget.charge(name, size)?;
            let path = dest.join(name);
            let out = File::create_new(&path)?;
            created.push(path);
            let (len, hash) = stream(input, out, size, &mut progress)?;
            if len != size {
                return Err("Incomplete game data file".into());
            }
            hashes.insert(name.to_owned(), hash);
            Ok(())
        };
        let mut folders = Vec::new();
        let mut archive = None;
        if let Some((mut zip, set)) = package {
            let game = set.folder.ok_or("Missing game files in ZIP")?;
            for (&name, member) in names.iter().zip(set.members) {
                let index = member.ok_or_else(|| format!("Missing {name}"))?;
                let mut input = zip.by_index(index)?;
                extract(name, input.size(), &mut input)?;
            }
            let (base, leaf) = game.rsplit_once('/').unwrap_or(("", &game));
            let maps = if leaf.eq_ignore_ascii_case("game") {
                base
            } else {
                &game
            };
            let maps = if maps.is_empty() {
                "maps".into()
            } else {
                format!("{maps}/maps")
            };
            archive = Some((zip, game, maps));
        } else {
            let (game, maps) = layout(source, names)?;
            for (name, path) in names.iter().zip(check_directory(&game, names)?) {
                let mut file = File::open(path)?;
                extract(name, file.metadata()?.len(), &mut file)?;
            }
            folders.push(game);
            folders.extend(maps);
        }
        check_directory(dest, names)?;
        // Keep map data separate from unrelated files in a larger distribution.
        // Loose scenarios are considered only after all archives have mounted.
        let mut copy_optional = |allowed: &[&str]| -> Result<()> {
            if allowed.is_empty() {
                return Ok(());
            }
            if let Some((zip, game, maps)) = &mut archive {
                for index in 0..zip.len() {
                    let raw = zip.by_index_raw(index)?;
                    let name = raw.name();
                    let (folder, leaf) = name.rsplit_once('/').unwrap_or(("", name));
                    if folder != game.as_str() && !folder.eq_ignore_ascii_case(maps) {
                        continue;
                    }
                    let Some(&file) = allowed.iter().find(|n| leaf.eq_ignore_ascii_case(n)) else {
                        continue;
                    };
                    if folder != game.as_str() && subtitle(file) {
                        continue;
                    }
                    if !raw.is_file() || raw.encrypted() {
                        return Err("Unsafe game data entry".into());
                    }
                    let size = raw.size();
                    if size == 0 {
                        continue;
                    }
                    drop(raw);
                    extract(file, size, &mut zip.by_index(index)?)?;
                }
            } else {
                for (i, folder) in folders.iter().enumerate() {
                    for entry in fs::read_dir(folder)? {
                        let entry = entry?;
                        let leaf = entry.file_name();
                        let Some(&name) = allowed.iter().find(|n| leaf.eq_ignore_ascii_case(n))
                        else {
                            continue;
                        };
                        if i != 0 && subtitle(name) {
                            continue;
                        }
                        if !entry.file_type()?.is_file() {
                            return Err("Invalid game data file".into());
                        }
                        let mut file = File::open(entry.path())?;
                        let size = file.metadata()?.len();
                        if size != 0 {
                            extract(name, size, &mut file)?;
                        }
                    }
                }
            }
            Ok(())
        };
        copy_optional(optional)?;
        for name in optional {
            let path = dest.join(name);
            if name.ends_with(".mix") && path.try_exists()? {
                check_mix(&path).map_err(|e| format!("{name}: {e}"))?;
            }
        }
        let maps = missions(dest)?;
        if maps.iter().any(|n| !safe(n) || !n.ends_with(".map")) {
            return Err("Invalid mission file name".into());
        }
        copy_optional(&maps.iter().map(String::as_str).collect::<Vec<_>>())?;
        // In a combined install the base game keeps only its own captions.
        // An optional language pack must never become a required dependency.
        if optional.contains(&"subtitle.txt")
            && names.contains(&"language.mix")
            && !hashes.contains_key("subtitle.txt")
            && !dest.join("langmd.mix").try_exists()?
            && subtitle_record(&mut File::open(dest.join("language.mix"))?).is_none()
        {
            let table = if let Some((mut zip, game, _)) = archive {
                zip_subtitles(&mut zip, &game, &mut progress)?
            } else {
                let mut candidates = fs::read_dir(&folders[0])?
                    .filter_map(std::result::Result::ok)
                    .filter(|e| e.file_name().eq_ignore_ascii_case("langmd.mix"));
                let pack = candidates.next();
                if candidates.next().is_some() {
                    return Err("Ambiguous companion language pack".into());
                }
                pack.and_then(|p| read_ra2_subtitles(&p.path()))
            };
            if let Some(bytes) = table {
                let name = "subtitle.txt";
                budget.charge(name, bytes.len() as u64)?;
                let path = dest.join(name);
                let mut file = File::create_new(&path)?;
                created.push(path);
                progress(bytes.len() as u64)?;
                file.write_all(&bytes)?;
                hashes.insert(name.to_owned(), crc32fast::hash(&bytes));
            }
        }
        let required = names
            .iter()
            .map(|&n| hashes.remove(n).ok_or_else(|| format!("Missing {n}")))
            .collect::<std::result::Result<_, _>>()?;
        Ok(Installed {
            required,
            additional: hashes,
        })
    })();
    if result.is_err() {
        for path in created {
            let _ = fs::remove_file(path);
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

    fn table_mix(name: &str, payload: &[u8]) -> Vec<u8> {
        let offset = 790_000;
        let mut data = vec![1, 0];
        for n in [
            offset + payload.len() as u32,
            mix::hash_filename(name),
            offset,
            payload.len() as u32,
        ] {
            data.extend(n.to_le_bytes());
        }
        data.resize(data.len() + offset as usize, 0);
        data.extend(payload);
        data
    }

    #[test]
    fn mixed_language_packs_preserve_only_the_requested_table() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let game = source.join("game");
        let dest = tmp.path().join("copy");
        let zip_path = tmp.path().join("input.zip");
        fs::create_dir_all(&game).unwrap();
        let mut zip = ZipWriter::new(File::create(&zip_path).unwrap());
        let other = table_mix("subtitlemd.txt", b"expansion text");
        let base = table_mix("subtitle.txt", b"base text");
        for (name, bytes) in [
            ("language.mix", &other),
            ("ra2.mix", &other),
            ("multi.mix", &other),
            ("LANGMD.MIX", &base),
        ] {
            fs::write(game.join(name), bytes).unwrap();
            zip.start_file(format!("game/{name}"), SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.start_file("maps/subtitle.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"unrelated").unwrap();
        zip.finish().unwrap();
        let install_base = |input: &Path| {
            install_package(
                input,
                &dest,
                NAMES,
                &["subtitle.txt"],
                |_| Ok(vec![]),
                |_| Ok(()),
            )
            .unwrap()
        };
        for input in [&source, &zip_path] {
            let receipt = install_base(input);
            assert_eq!(
                receipt.additional["subtitle.txt"],
                crc32fast::hash(b"base text")
            );
            assert_eq!(fs::read(dest.join("subtitle.txt")).unwrap(), b"base text");
            assert!(!dest.join("langmd.mix").exists());
            assert!(!dest.join("subtitlemd.txt").exists());
            fs::remove_dir_all(&dest).unwrap();
        }
        fs::write(game.join("language.mix"), &base).unwrap();
        assert!(install_base(&source).additional.is_empty());
        fs::remove_dir_all(&dest).unwrap();
        fs::write(game.join("language.mix"), &other).unwrap();
        fs::write(game.join("LANGMD.MIX"), b"broken").unwrap();
        assert!(install_base(&source).additional.is_empty());
        fs::remove_dir_all(&dest).unwrap();
        fs::write(game.join("LANGMD.MIX"), &base).unwrap();
        fs::write(game.join("Subtitle.txt"), b"loose").unwrap();
        install_base(&source);
        assert_eq!(fs::read(dest.join("subtitle.txt")).unwrap(), b"loose");
    }

    #[test]
    fn optional_caption_files_are_bounded_and_cancellable() {
        let tmp = tempfile::tempdir().unwrap();
        let base = table_mix("subtitle.txt", b"caption");
        assert!(
            companion_subtitle(&mut &base[..], base.len() as u64, &mut |_| Err(
                io::Error::other("cancelled")
            ))
            .is_err()
        );
        let folder = tmp.path();
        let dest = folder.join("owned");
        fs::write(folder.join("language.mix"), base).unwrap();
        let import = |name| {
            install_package(
                folder,
                &dest,
                &["language.mix"],
                &[name],
                |_| Ok(vec![]),
                |_| Ok(()),
            )
        };
        assert!(import("other.txt").is_err());
        let file = folder.join("SubtitleMD.txt");
        File::create(&file)
            .unwrap()
            .set_len(MAX_SUBTITLE_BYTES + 1)
            .unwrap();
        assert!(import("subtitlemd.txt").is_err());
        assert!(!dest.exists());
        fs::write(file, b"Y").unwrap();
        assert_eq!(
            import("subtitlemd.txt").unwrap().additional["subtitlemd.txt"],
            crc32fast::hash(b"Y")
        );
    }

    #[test]
    fn separate_import_limits_apply_across_all_files_in_a_pair() {
        let mut budget = ImportBudget::new(&["one.mix", "two.mix"]);
        budget.charge("base.mix", LIMIT).unwrap();
        budget.charge("one.mix", LIMIT - 1).unwrap();
        assert!(budget.charge("extra.map", 1).is_err());
        assert!(budget.charge("two.mix", 2).is_err());
        budget.charge("two.mix", 1).unwrap();
        assert!(budget.charge("one.mix", 1).is_err());
    }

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
        assert_eq!(probe_zip(&zip, [NAMES], |_| Ok(())).unwrap(), [true]);
        assert!(!dest.exists());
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
            assert!(!matches!(probe_zip(&zip, [NAMES], |_| Ok(())), Ok([true])));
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
