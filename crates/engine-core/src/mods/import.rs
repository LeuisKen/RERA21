//! Enumerate before extracting. ZIP and disk inputs share one portable path policy,
//! a canonical order for fingerprints, and the same bounded resource checks.
use super::{
    Checked, Entry, Prepared, ProfileId, Progress, Source, asset_name, check_external,
    detect::Inspection, directory, metadata,
};
use crate::library::{MAX_BYTES, MAX_DEPTH, MAX_ENTRIES, MAX_LOGICAL_PATH};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};
use zip::ZipArchive;

type Package = ZipArchive<BufReader<File>>;
// ZIP32 size budget for a whole staging transaction, distinct from the size limit
// on each MIX. Linked game installations are not unpacked and have no copy budget.
const MAX_STAGING: u64 = u32::MAX as u64;

enum Input {
    File(PathBuf),
    Zip(usize),
}

struct Member {
    relative: String,
    size: u64,
    input: Input,
}

#[derive(Default)]
struct Plan {
    inspection: Inspection,
    members: BTreeMap<String, Member>,
    folders: Vec<PathBuf>,
    entries: usize,
    bytes: u64,
}

fn validate_path(path: &str) -> Checked<()> {
    // Validate even on case-sensitive hosts. Reject Windows device aliases, drive
    // prefixes and alternate streams so extracted data can be moved safely.
    if path.len() > MAX_LOGICAL_PATH
        || path.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        || path.chars().any(char::is_control)
    {
        return Err("Invalid path in mod".into());
    }
    for part in path.split('/') {
        let root = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if part.is_empty()
            || part.ends_with([' ', '.'])
            || matches!(
                root.as_str(),
                "NUL" | "AUX" | "CON" | "PRN" | "CONIN$" | "CONOUT$"
            )
            || root
                .strip_prefix("COM")
                .or_else(|| root.strip_prefix("LPT"))
                .is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
        {
            return Err("Unsafe path in mod".into());
        }
    }
    Ok(())
}

fn hidden(part: &str) -> bool {
    part.starts_with('.') || part.eq_ignore_ascii_case("__MACOSX")
}

impl Plan {
    fn count(&mut self, progress: &Progress) -> Checked<()> {
        progress.add(0)?;
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(
                format!("Mod folder exceeds the library limit of {MAX_ENTRIES} entries").into(),
            );
        }
        Ok(())
    }

    fn add(&mut self, relative: String, size: u64, input: Input, strict: bool) -> Checked<()> {
        validate_path(&relative)?;
        let key = relative.to_lowercase();
        let name = key.rsplit('/').next().unwrap_or_default();
        self.inspection.marker(name);
        if !asset_name(name) || (name.ends_with(".mix") && size == 0) {
            if strict {
                return Err("Unexpected file in managed mod".into());
            }
            return Ok(());
        }
        if size > MAX_BYTES as u64 {
            return Err(format!("Resource exceeds the library size limit: {name}").into());
        }
        self.bytes = self.bytes.checked_add(size).ok_or("Mod size overflow")?;
        if self
            .members
            .insert(
                key,
                Member {
                    relative,
                    size,
                    input,
                },
            )
            .is_some()
        {
            return Err("Duplicate mod resource path (ignoring case)".into());
        }
        Ok(())
    }

    fn folder(
        &mut self,
        dir: &Path,
        prefix: &str,
        depth: usize,
        progress: &Progress,
        strict: bool,
    ) -> Checked<()> {
        if depth > MAX_DEPTH {
            return Err(format!("Mod folders exceed {MAX_DEPTH} levels").into());
        }
        directory(dir)?;
        let before = self.members.len();
        self.folders.push(dir.to_owned());
        let mut seen = BTreeSet::new();
        for file in fs::read_dir(dir)? {
            self.count(progress)?;
            let file = file?;
            let leaf = file
                .file_name()
                .into_string()
                .map_err(|_| "Non-UTF8 filename in mod")?;
            if !strict && hidden(&leaf) {
                continue;
            }
            if !seen.insert(leaf.to_lowercase()) {
                return Err("Duplicate filename (ignoring case)".into());
            }
            let path = file.path();
            let meta = metadata(&path)?;
            let relative = format!("{prefix}{leaf}");
            if meta.is_dir() {
                validate_path(&relative)?;
                self.folder(&path, &format!("{relative}/"), depth + 1, progress, strict)?;
            } else {
                self.add(relative, meta.len(), Input::File(path), strict)?;
            }
        }
        if strict && self.members.len() == before {
            return Err("Unexpected empty folder in managed mod".into());
        }
        Ok(())
    }

    fn archive(&mut self, path: &Path, progress: &Progress) -> Checked<Package> {
        let mut file = BufReader::new(File::open(path)?);
        let count = zip_count(&mut file)?;
        let mut archive = ZipArchive::new(file)?;
        if archive.len() != count {
            return Err("Duplicate or inconsistent ZIP entries".into());
        }
        let central = archive.central_directory_start();
        let mut ranges = Vec::with_capacity(count);
        let mut seen = BTreeSet::new();
        for index in 0..count {
            self.count(progress)?;
            let item = archive.by_index_raw(index)?;
            if item.is_symlink() || item.encrypted() || item.name_raw().contains(&0) {
                return Err("Encrypted or linked ZIP entries are unsupported".into());
            }
            let path = item.name().replace('\\', "/");
            let path = path.strip_suffix('/').unwrap_or(&path);
            validate_path(path)?;
            if !seen.insert(path.to_lowercase()) {
                return Err("Duplicate ZIP entry (ignoring case)".into());
            }
            let start = item.data_start();
            let end = start
                .checked_add(item.compressed_size())
                .ok_or("ZIP size overflow")?;
            if end > central || start < item.header_start() {
                return Err("Invalid ZIP entry bounds".into());
            }
            ranges.push((item.header_start(), end));
            if item.is_dir() || path.split('/').any(hidden) {
                continue;
            }
            self.add(path.to_owned(), item.size(), Input::Zip(index), false)?;
        }
        ranges.sort_unstable();
        if ranges.windows(2).any(|p| p[0].1 > p[1].0) {
            return Err("Overlapping ZIP entries".into());
        }
        Ok(archive)
    }

    // Resolve common wrapper folders once. Relative subdirectories are retained.
    fn strip_wrappers(&mut self) -> Checked<String> {
        let first = &self
            .members
            .values()
            .next()
            .ok_or("No supported mod data found")?
            .relative;
        let mut prefix = first.rfind('/').map_or("", |i| &first[..=i]);
        for item in self.members.values().skip(1) {
            while !item.relative.starts_with(prefix) {
                prefix = prefix[..prefix.len() - 1]
                    .rfind('/')
                    .map_or("", |i| &first[..=i]);
            }
        }
        let prefix = prefix.to_owned();
        let mut parents = BTreeMap::new();
        for member in self.members.values_mut() {
            member.relative.drain(..prefix.len());
            if member.relative.matches('/').count() > MAX_DEPTH {
                return Err("Too many nested mod directories".into());
            }
            for (i, _) in member.relative.match_indices('/') {
                let part = &member.relative[..i];
                if parents
                    .insert(part.to_lowercase(), part)
                    .is_some_and(|p| p != part)
                {
                    return Err("Conflicting folder names in mod".into());
                }
            }
        }
        if parents.len() + self.members.len() > MAX_ENTRIES {
            return Err("Mod has too many files and folders".into());
        }
        Ok(prefix)
    }

    fn process(
        &mut self,
        mut zip: Option<Package>,
        dest: Option<&Path>,
        progress: &Progress,
        inspect: bool,
    ) -> Checked<String> {
        let mut digest = Sha256::new();
        digest.update(b"rera21-mod-v1\0");
        for item in self.members.values() {
            progress.add(0)?;
            let key = item.relative.to_lowercase();
            digest.update((key.len() as u64).to_le_bytes());
            digest.update(key.as_bytes());
            digest.update(item.size.to_le_bytes());
            let local = dest.map(|dest| dest.join(&item.relative));
            let output = if let Some(path) = &local {
                fs::create_dir_all(path.parent().ok_or("Missing target folder")?)?;
                Some(File::create_new(path)?)
            } else {
                None
            };
            let copy = |input: &mut dyn Read| -> Checked<()> {
                let mut output = output;
                let mut buf = [0; 65536];
                let mut remaining = item.size;
                loop {
                    let read = input.read(&mut buf)?;
                    if read == 0 {
                        break;
                    }
                    remaining = remaining
                        .checked_sub(read as u64)
                        .ok_or("Entry exceeds stated size")?;
                    progress.add(read as u64)?;
                    let bytes = &buf[..read];
                    digest.update(bytes);
                    if let Some(out) = &mut output {
                        out.write_all(bytes)?;
                    }
                }
                if remaining != 0 {
                    return Err("Truncated mod file".into());
                }
                if let Some(out) = output {
                    out.sync_all()?;
                }
                Ok(())
            };
            match &item.input {
                Input::File(path) => {
                    if !metadata(path)?.is_file() {
                        return Err("Source changed during import".into());
                    }
                    copy(&mut File::open(path)?)?;
                }
                Input::Zip(index) => {
                    copy(&mut zip.as_mut().ok_or("Missing ZIP")?.by_index(*index)?)?
                }
            }
            if inspect {
                let file = match (&local, &item.input) {
                    (Some(path), _) | (_, Input::File(path)) => path,
                    _ => return Err("Archive member not extracted".into()),
                };
                self.inspection.inspect(&key, file, item.size)?;
            }
        }
        progress.add(0)?;
        Ok(format!("{:x}", digest.finalize()))
    }
}

// Bound the central directory before the archive decoder allocates its file
// table. Reject duplicate logical entries that ZIP readers can otherwise hide.
fn zip_count(file: &mut BufReader<File>) -> Checked<usize> {
    let size = file.seek(SeekFrom::End(0))?;
    if size > MAX_STAGING {
        return Err("ZIP exceeds the ZIP32 import budget".into());
    }
    let mut tail = vec![0; size.min(u64::from(u16::MAX) + 22) as usize];
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    let start = tail
        .windows(4)
        .rposition(|s| s == b"PK\x05\x06")
        .ok_or("Missing ZIP footer")?;
    let end = tail[start..].get(..22).ok_or("Truncated ZIP footer")?;
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    let central = u32::from_le_bytes(end[12..16].try_into()?);
    let offset = u32::from_le_bytes(end[16..20].try_into()?);
    let comment = u16::from_le_bytes([end[20], end[21]]) as usize;
    if count > MAX_ENTRIES
        || count == 0
        || end[4..8] != [0; 4]
        || end[8..10] != end[10..12]
        || central > 32 * 1024 * 1024
        || u64::from(central) + u64::from(offset) > size
        || start + 22 + comment != tail.len()
    {
        return Err("Invalid or oversized ZIP directory".into());
    }
    file.rewind()?;
    Ok(count)
}

/// A preview can remain open while the player moves files. Only roll it back
/// if we still own the directory and it contains exactly the staged members.
pub(super) struct Staging {
    dir: TempDir,
    marker: PathBuf,
    inventory: Vec<(String, u64)>,
}

impl Staging {
    fn new(dir: TempDir, plan: &Plan) -> Checked<Self> {
        let (_, marker) = NamedTempFile::new_in(dir.path())?.keep()?;
        let inventory = plan
            .members
            .values()
            .map(|m| (m.relative.clone(), m.size))
            .collect();
        Ok(Self {
            dir,
            marker,
            inventory,
        })
    }

    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }

    pub(super) fn check(&self) -> Checked<()> {
        directory(self.path().parent().ok_or("Missing mod folder")?)?;
        directory(self.path())?;
        if !metadata(&self.marker)?.is_file() {
            return Err("Mod preview was moved".into());
        }
        Ok(())
    }

    pub(super) fn keep(mut self) {
        self.dir.disable_cleanup(true);
        if self.check().is_ok() {
            let _ = fs::remove_file(&self.marker);
        }
        self.inventory.clear();
    }

    fn intact(&self) -> Checked<bool> {
        self.check()?;
        for file in fs::read_dir(self.path())? {
            let path = file?.path();
            if path != self.marker
                && path != self.path().join("data")
                && !(path == self.path().join(super::RECEIPT) && metadata(&path)?.is_file())
            {
                return Ok(false);
            }
        }
        let mut plan = Plan::default();
        plan.folder(&self.path().join("data"), "", 0, &Progress::default(), true)?;
        Ok(plan
            .members
            .values()
            .map(|m| (&m.relative, m.size))
            .eq(self.inventory.iter().map(|(p, size)| (p, *size))))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.inventory.is_empty() && !self.intact().unwrap_or(false) {
            self.dir.disable_cleanup(true);
        }
    }
}

pub(super) fn stage(
    base: &Path,
    paths: &[PathBuf],
    link: bool,
    fallback: ProfileId,
    progress: &Progress,
) -> Checked<Prepared> {
    progress.add(0)?;
    let first = paths.first().ok_or("Select a mod folder or files")?;
    fs::create_dir_all(base)?;
    directory(base)?;
    let mut plan = Plan::default();
    let mut package = None;
    let folder = paths.len() == 1 && metadata(first)?.is_dir();
    if folder {
        check_external(base, first)?;
        plan.folder(first, "", 0, progress, false)?;
    } else if link {
        return Err("Only a single mod directory can be linked".into());
    } else if paths.len() == 1
        && first
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        package = Some(plan.archive(first, progress)?);
    } else {
        for path in paths {
            plan.count(progress)?;
            let meta = metadata(path)?;
            if !meta.is_file()
                || path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                return Err("Select one archive, one directory or several data files".into());
            }
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("Invalid file name")?;
            plan.add(
                name.to_owned(),
                meta.len(),
                Input::File(path.clone()),
                false,
            )?;
        }
    }
    if plan.members.is_empty() && !plan.inspection.extensions.is_empty() {
        let names = plan
            .inspection
            .extensions
            .into_iter()
            .collect::<Vec<_>>()
            .join(" / ");
        return Err(format!(
            "{names} 正在火速适配中。未发现可用数据。 / Support in progress. No compatible data."
        )
        .into());
    }
    let prefix = plan.strip_wrappers()?;
    let (source, path, staging) = if link {
        let root = first.join(&prefix).canonicalize()?;
        (Source::Folder(root.clone()), root, None)
    } else {
        if plan.bytes > MAX_STAGING {
            return Err("Mod copy exceeds 4 GiB. Link the folder instead.".into());
        }
        let root = base.join("mods");
        fs::create_dir_all(&root)?;
        directory(&root)?;
        let dir = tempfile::Builder::new()
            .prefix("mod-")
            .rand_bytes(16)
            .tempdir_in(&root)?;
        let slot = dir
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Missing slot")?;
        let data = dir.path().join("data");
        fs::create_dir(&data)?;
        (Source::Managed(slot.to_owned()), data, Some(dir))
    };
    let digest = plan.process(package, (!link).then_some(path.as_path()), progress, true)?;
    let staging = staging.map(|dir| Staging::new(dir, &plan)).transpose()?;
    let hint = if paths.len() > 1 {
        first.parent().and_then(Path::file_name)
    } else if folder {
        first.file_name()
    } else {
        first.file_stem()
    };
    let hint = hint.and_then(|s| s.to_str()).unwrap_or("Mod");
    let detected = plan.inspection.profile();
    let entry = Entry {
        name: plan.inspection.name.unwrap_or_else(|| hint.to_owned()),
        version: plan.inspection.version.unwrap_or_default(),
        profile: detected.unwrap_or(fallback),
        detected,
        digest,
        files: plan.members.len(),
        bytes: plan.bytes,
        extensions: plan
            .inspection
            .extensions
            .into_iter()
            .map(str::to_owned)
            .collect(),
        content: plan
            .inspection
            .content
            .into_iter()
            .map(str::to_owned)
            .collect(),
        source,
    };
    Ok(Prepared {
        entry,
        path,
        staging,
    })
}

pub(super) fn verify(
    path: &Path,
    entry: &Entry,
    progress: &Progress,
    cleanup: bool,
) -> Checked<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut plan = Plan::default();
    plan.folder(path, "", 0, progress, cleanup)?;
    if plan.members.len() != entry.files
        || plan.bytes != entry.bytes
        || plan.process(None, None, progress, false)? != entry.digest
        || plan
            .inspection
            .extensions
            .iter()
            .any(|v| !entry.extensions.iter().any(|saved| saved == v))
    {
        return Err("Mod changed or damaged. Import it again.".into());
    }
    if !cleanup {
        return Ok((Vec::new(), Vec::new()));
    }
    let files = plan
        .members
        .into_values()
        .filter_map(|m| match m.input {
            Input::File(path) => Some(path),
            Input::Zip(_) => None,
        })
        .collect();
    Ok((files, plan.folders))
}
