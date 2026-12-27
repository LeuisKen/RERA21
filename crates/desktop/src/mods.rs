//! Local mod inventory. A preview owns any staged files until the player accepts it.
//! Only an exact match to our receipt and the installed data can authorize removal.
mod detect;
mod import;
#[cfg(test)]
mod tests;

use crate::library::ProfileId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use tempfile::NamedTempFile;

type Checked<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const INDEX: &str = "mods.json";
const RECEIPT: &str = "receipt.json";
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Source {
    Folder(PathBuf),
    Managed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: String,
    pub version: String,
    pub profile: ProfileId,
    pub detected: Option<ProfileId>,
    /// SHA-256 of normalized paths, lengths and content, independent of the install location.
    pub digest: String,
    pub files: usize,
    pub bytes: u64,
    pub extensions: Vec<String>,
    pub content: Vec<String>,
    source: Source,
}

impl Entry {
    pub fn managed(&self) -> bool {
        matches!(self.source, Source::Managed(_))
    }

    pub fn path(&self, base: &Path) -> Result<PathBuf, String> {
        match &self.source {
            Source::Folder(path) if path.is_absolute() => Ok(path.clone()),
            Source::Managed(slot)
                if slot.strip_prefix("mod-").is_some_and(|s| {
                    s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric())
                }) =>
            {
                Ok(base.join("mods").join(slot).join("data"))
            }
            _ => Err("Invalid mod location".into()),
        }
    }

    fn check(&self, base: &Path) -> Checked<PathBuf> {
        let path = self.path(base)?;
        if self.managed() {
            directory(base)?;
            directory(&base.join("mods"))?;
            let slot = path.parent().ok_or("Missing mod folder")?;
            directory(slot)?;
            if read_json::<Entry>(&slot.join(RECEIPT))? != *self {
                return Err("Mod receipt mismatch".into());
            }
        } else {
            check_external(base, &path)?;
        }
        directory(&path)?;
        Ok(path)
    }
}

#[derive(Default)]
pub(crate) struct Progress {
    pub cancel: AtomicBool,
    pub bytes: AtomicU64,
}

impl Progress {
    fn add(&self, bytes: u64) -> io::Result<()> {
        if self.cancel.load(Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        self.bytes.fetch_add(bytes, Relaxed);
        Ok(())
    }
}

pub(crate) fn metadata(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    // Junctions and other Windows reparse points can redirect a walk too.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Windows reparse point in mod path"));
        }
    }
    if !meta.is_dir() && !meta.is_file() {
        return Err(io::Error::other("Mod path is a link or special file"));
    }
    Ok(meta)
}

fn directory(path: &Path) -> io::Result<()> {
    if !metadata(path)?.is_dir() {
        return Err(io::Error::other("Missing mod folder"));
    }
    Ok(())
}

fn check_external(base: &Path, path: &Path) -> Checked<()> {
    let canonical = path.canonicalize()?;
    let storage = base.canonicalize()?;
    if canonical.starts_with(&storage) || storage.starts_with(&canonical) {
        return Err("Keep mod sources separate from managed game data".into());
    }
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Checked<T> {
    let meta = metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_INDEX_BYTES {
        return Err("Invalid mod inventory file".into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)?
        .take(MAX_INDEX_BYTES)
        .read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(crate) fn entries(base: &Path) -> Result<Vec<Entry>, String> {
    let index = base.join(INDEX);
    if let Err(err) = fs::symlink_metadata(&index)
        && err.kind() == io::ErrorKind::NotFound
    {
        return Ok(Vec::new());
    }
    read_json(&index).map_err(|e| e.to_string())
}

fn publish(base: &Path, list: &[Entry]) -> Checked<()> {
    directory(base)?;
    let mut file = NamedTempFile::new_in(base)?;
    serde_json::to_writer(file.as_file_mut(), list)?;
    if file.as_file().metadata()?.len() > MAX_INDEX_BYTES {
        return Err("Mod inventory too large".into());
    }
    file.as_file().sync_all()?;
    file.persist(base.join(INDEX))?;
    Ok(())
}

pub(crate) struct Prepared {
    pub entry: Entry,
    pub path: PathBuf,
    staging: Option<import::Staging>,
}

impl Prepared {
    /// Check the bytes again after the review screen, before opening any mounts.
    pub fn verify(&self, base: &Path, progress: &Progress) -> Result<(), String> {
        self.check_path(base)
            .and_then(|()| {
                import::verify(&self.path, &self.entry, progress, false)?;
                Ok(())
            })
            .map_err(|e| e.to_string())
    }

    fn check_path(&self, base: &Path) -> Checked<()> {
        if self.path != self.entry.path(base)? || self.entry.managed() != self.staging.is_some() {
            return Err("Invalid mod preview".into());
        }
        if let Some(stage) = &self.staging {
            directory(&base.join("mods"))?;
            stage.check()?;
        } else {
            check_external(base, &self.path)?;
        }
        directory(&self.path)?;
        Ok(())
    }

    pub fn commit(self, base: &Path) -> Result<Entry, String> {
        self.accept(base).map_err(|e| e.to_string())
    }

    fn accept(self, base: &Path) -> Checked<Entry> {
        self.check_path(base)?;
        let Self {
            mut entry, staging, ..
        } = self;
        entry.name = entry.name.trim().to_owned();
        entry.version = entry.version.trim().to_owned();
        if entry.name.is_empty()
            || [&entry.name, &entry.version]
                .iter()
                .any(|v| v.len() > 1024 || v.chars().any(char::is_control))
        {
            return Err("Check mod name and version".into());
        }
        let mut list = entries(base)?;
        if list
            .iter()
            .any(|old| old.profile == entry.profile && old.digest == entry.digest)
        {
            return Err("This mod is already installed".into());
        }
        if let Some(dir) = &staging {
            let mut receipt = File::create_new(dir.path().join(RECEIPT))?;
            serde_json::to_writer(&mut receipt, &entry)?;
            receipt.sync_all()?;
        }
        list.insert(0, entry.clone());
        publish(base, &list)?;
        if let Some(dir) = staging {
            dir.keep();
        }
        Ok(entry)
    }
}

/// Prepare an unpublished data directory, or inspect a player-owned folder in place.
pub(crate) fn prepare(
    base: &Path,
    paths: &[PathBuf],
    link: bool,
    fallback: ProfileId,
    progress: &Progress,
) -> Result<Prepared, String> {
    import::stage(base, paths, link, fallback, progress).map_err(|e| e.to_string())
}

/// Re-resolve the current bytes before launching. Mutable external paths must not
/// silently reuse another build's identity, save files or compatibility assessment.
pub(crate) fn verify(base: &Path, entry: &Entry, progress: &Progress) -> Result<PathBuf, String> {
    fn check(base: &Path, entry: &Entry, progress: &Progress) -> Checked<PathBuf> {
        let path = entry.check(base)?;
        import::verify(&path, entry, progress, false)?;
        Ok(path)
    }
    check(base, entry, progress).map_err(|e| e.to_string())
}

/// False means the entry was forgotten but the folder was retained for inspection.
pub(crate) fn remove(base: &Path, entry: &Entry) -> Result<bool, String> {
    let mut list = entries(base)?;
    let i = list
        .iter()
        .position(|e| e == entry)
        .ok_or("Mod is no longer registered")?;
    list.remove(i);
    let cleanup = if entry.managed() {
        cleanup_plan(base, entry, &list).ok()
    } else {
        None
    };
    publish(base, &list).map_err(|e| e.to_string())?;
    Ok(match cleanup {
        Some(plan) => plan.run().is_ok(),
        None => !entry.managed(),
    })
}

struct Cleanup {
    slot: PathBuf,
    files: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

fn cleanup_plan(base: &Path, entry: &Entry, others: &[Entry]) -> Checked<Cleanup> {
    let path = entry.check(base)?;
    let slot = path.parent().ok_or("Missing mod folder")?;
    let canonical_slot = slot.canonicalize()?;
    if others.iter().filter_map(|e| e.path(base).ok()).any(|p| {
        p.starts_with(slot)
            || p.canonicalize()
                .is_ok_and(|p| p.starts_with(&canonical_slot))
    }) {
        return Err("Mod folder in use".into());
    }
    if fs::read_dir(slot)?.count() != 2 {
        return Err("Unexpected content in mod folder".into());
    }
    let (files, folders) = import::verify(&path, entry, &Progress::default(), true)?;
    Ok(Cleanup {
        slot: slot.to_owned(),
        files,
        folders,
    })
}

impl Cleanup {
    fn run(self) -> io::Result<()> {
        // Never recurse into unknown content, even if it appeared during cleanup.
        for file in self.files {
            fs::remove_file(file)?;
        }
        for path in self.folders.into_iter().rev() {
            fs::remove_dir(path)?;
        }
        fs::remove_file(self.slot.join(RECEIPT))?;
        fs::remove_dir(self.slot)
    }
}

/// The campaign list and custom game modes can reference arbitrary INI names.
/// Only exclude known local configuration, not every unfamiliar INI.
pub(crate) fn is_setting(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".ini") else {
        return false;
    };
    let stem = stem
        .strip_suffix("-md")
        .or_else(|| stem.strip_suffix("md"))
        .unwrap_or(stem);
    matches!(
        stem,
        "ra2"
            | "keyboard"
            | "appearance"
            | "player"
            | "personal"
            | "show-hidden"
            | "desktop"
            | "settings"
            | "options"
            | "launcher"
            | "spawn"
            | "ddraw"
            | "aqrit"
            | "client"
            | "user"
            | "account"
            | "credentials"
            | "passwords"
            | "secrets"
            | "login"
            | "network"
            | "wol"
    ) || stem.starts_with("user_")
}

pub(crate) fn asset_name(name: &str) -> bool {
    !name.starts_with('.')
        && crate::library::is_game_data_name(name)
        && !is_setting(name)
        && !ProfileId::Ra2.required().contains(&name)
        && !ProfileId::Yuri.required().contains(&name)
}
