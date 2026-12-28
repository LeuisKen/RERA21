//! A link only authorizes reading a folder. Managed installs have a generated
//! slot under our own root and an independent receipt for safe removal.
use crate::library::{Library, ProfileId};
use rera21_assets::install::{self, LIMIT};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    time::Duration,
};
use tempfile::{NamedTempFile, TempDir};

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Source {
    Folder(PathBuf),
    Import {
        slot: String,
        crc: Vec<u32>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        additional: BTreeMap<String, u32>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Entry {
    pub profile: ProfileId,
    source: Source,
    pub bytes: u64,
}

impl Entry {
    pub fn managed(&self) -> bool {
        matches!(self.source, Source::Import { .. })
    }

    pub fn path(&self, base: &Path) -> Result<PathBuf> {
        match &self.source {
            Source::Folder(path) if path.is_absolute() => Ok(path.clone()),
            Source::Import { slot, .. }
                if slot.strip_prefix("pack-").is_some_and(|id| {
                    id.len() == 12 && id.bytes().all(|b| b.is_ascii_alphanumeric())
                }) =>
            {
                Ok(base.join("packs").join(slot).join("data"))
            }
            _ => Err("Invalid game data location".into()),
        }
    }

    fn files(&self) -> Result<Vec<&str>> {
        let mut names = self.profile.required().to_vec();
        if let Source::Import { additional, .. } = &self.source {
            let packs = self.profile.import_archives();
            for name in additional.keys() {
                if name.contains(['/', '\\', ':', '\0'])
                    || !(name.ends_with(".map") || packs.contains(&name.as_str()))
                {
                    return Err("Invalid receipt file name".into());
                }
                names.push(name);
            }
        }
        Ok(names)
    }

    pub(super) fn check_owner(&self, base: &Path) -> Result<()> {
        let path = self.path(base)?;
        if !self.managed() {
            return Err("Cannot delete a linked folder".into());
        }
        let dir = path.parent().ok_or("Missing pack directory")?;
        for p in [base.join("packs").as_path(), dir, &path] {
            if !plain_directory(p)? {
                return Err("Invalid pack directory".into());
            }
        }
        self.files()?;
        let receipt = dir.join("receipt.json");
        if !fs::symlink_metadata(&receipt)?.is_file() || read_json::<Entry>(&receipt)? != *self {
            return Err("The import receipt does not match".into());
        }
        Ok(())
    }
}

pub(super) fn plain_directory(p: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(p)?;
    // Directory junctions are also reparse points on Windows.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Ok(false);
        }
    }
    Ok(meta.is_dir())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_reader(
        File::open(path)?.take(1024 * 1024),
    )?)
}

pub(super) fn location() -> Option<PathBuf> {
    crate::settings::directory().map(|p| p.join("game-data"))
}

// Most recently used first. A profile-specific launcher only reads its own entries.
pub(super) fn entries(base: &Path) -> Result<Vec<Entry>> {
    let path = base.join("sources.json");
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    read_json(&path)
}

pub(crate) fn saved(profile: Option<&str>) -> Option<(ProfileId, PathBuf)> {
    saved_in(&location()?, profile)
}

pub(super) fn saved_in(base: &Path, profile: Option<&str>) -> Option<(ProfileId, PathBuf)> {
    let item = entries(base)
        .ok()?
        .into_iter()
        .find(|e| profile.is_none_or(|name| name == e.profile.name()))?;
    if item.managed() {
        item.check_owner(base).ok()?;
    }
    Some((item.profile, item.path(base).ok()?))
}

fn write_list(base: &Path, list: &[Entry]) -> Result<()> {
    fs::create_dir_all(base)?;
    let mut tmp = NamedTempFile::new_in(base)?;
    serde_json::to_writer(tmp.as_file_mut(), list)?;
    tmp.as_file().sync_all()?;
    tmp.persist(base.join("sources.json"))?;
    Ok(())
}

pub(super) fn remove(base: &Path, entry: &Entry) -> Result<()> {
    let mut list = entries(base)?;
    if !list.contains(entry) {
        return Err("Source is no longer registered".into());
    }
    list.retain(|e| e != entry);
    if !entry.managed() {
        return write_list(base, &list);
    }
    entry.check_owner(base)?;
    let path = entry.path(base)?;
    let dir = path.parent().ok_or("Invalid pack directory")?;
    if list
        .iter()
        .any(|other| other.path(base).is_ok_and(|p| p.starts_with(dir)))
    {
        return Err("Another source uses this folder".into());
    }
    let names = entry.files()?;
    // Refuse to remove unexpected content, even from our own directory.
    for item in fs::read_dir(&path)? {
        let file = item?;
        if !file.file_type()?.is_file() || !names.iter().any(|n| file.file_name() == *n) {
            return Err("Unexpected files in pack. Nothing was removed.".into());
        }
    }
    for file in fs::read_dir(dir)? {
        let name = file?.file_name();
        if name != "receipt.json" && name != "data" {
            return Err("Unexpected content in pack".into());
        }
    }
    // Replace the index before touching data, so a failed settings write is harmless.
    write_list(base, &list)?;
    for name in names {
        let file = path.join(name);
        if file.try_exists()? {
            fs::remove_file(file)?;
        }
    }
    fs::remove_dir(&path)?;
    fs::remove_file(dir.join("receipt.json"))?;
    fs::remove_dir(dir)?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Progress {
    pub cancel: AtomicBool,
    pub bytes: AtomicU64,
    pub downloading: AtomicBool,
}
impl Progress {
    fn add(&self, n: u64) -> io::Result<()> {
        if self.cancel.load(Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        self.bytes.fetch_add(n, Relaxed);
        Ok(())
    }
}

pub(super) enum Request {
    Link(PathBuf),
    Import(PathBuf),
    Download(String),
    Existing(Entry),
}

pub(super) struct Prepared {
    pub entry: Entry,
    pub path: PathBuf,
    pub library: Library,
    staging: Option<TempDir>,
}

impl Prepared {
    // Only the foreground UI can publish a completed job. Dropping a cancelled
    // or rejected job also drops its unpublished directory.
    pub fn commit(mut self, base: &Path) -> Result<(ProfileId, PathBuf, Library)> {
        let mut list = entries(base)?;
        list.retain(|e| e.profile != self.entry.profile || e.source != self.entry.source);
        let profile = self.entry.profile;
        list.insert(0, self.entry);
        write_list(base, &list)?;
        if let Some(dir) = self.staging.take() {
            let _ = dir.keep();
        }
        Ok((profile, self.path, self.library))
    }
}

pub(super) fn prepare(
    base: &Path,
    profile: ProfileId,
    request: Request,
    progress: &Progress,
) -> Result<Prepared> {
    let mut staging = None;
    let names = profile.required();
    let mut entry = match request {
        Request::Link(path) => Entry {
            profile,
            source: Source::Folder(fs::canonicalize(path)?),
            bytes: 0,
        },
        Request::Existing(e) => {
            if e.profile != profile {
                return Err("Wrong game profile".into());
            }
            if let Source::Import {
                crc, additional, ..
            } = &e.source
            {
                e.check_owner(base)?;
                let root = e.path(base)?;
                for (i, name) in e.files()?.into_iter().enumerate() {
                    let path = root.join(name);
                    if !fs::symlink_metadata(&path)?.is_file() {
                        return Err(format!("Invalid imported file: {name}").into());
                    }
                    let (_, hash) =
                        install::stream(File::open(path)?, io::sink(), LIMIT, |n| progress.add(n))?;
                    let expected = if i < names.len() {
                        crc.get(i)
                    } else {
                        additional.get(name)
                    };
                    if expected != Some(&hash) {
                        return Err(format!("Checksum mismatch: {name}").into());
                    }
                }
            }
            e
        }
        req => {
            let root = base.join("packs");
            fs::create_dir_all(&root)?;
            if !plain_directory(&root)? {
                return Err("Invalid managed storage folder".into());
            }
            let dir = tempfile::Builder::new()
                .prefix("pack-")
                .rand_bytes(12)
                .tempdir_in(root)?;
            let slot = dir
                .path()
                .file_name()
                .ok_or("Missing folder name")?
                .to_string_lossy()
                .into_owned();
            let temp;
            let input = match req {
                Request::Download(url) => {
                    temp = download(&url, progress)?;
                    temp.path()
                }
                Request::Import(ref path) => path.as_path(),
                _ => unreachable!(),
            };
            progress.downloading.store(false, Relaxed);
            progress.bytes.store(0, Relaxed);
            progress.add(0)?;
            let installed = install::install_package(
                input,
                &dir.path().join("data"),
                names,
                &profile.import_archives(),
                |staged| {
                    let lib = Library::open(&[staged.to_owned()], profile.name())?;
                    Ok(crate::menu::campaign_catalog::loose_missions(&lib))
                },
                |n| progress.add(n),
            )?;
            staging = Some(dir);
            Entry {
                profile,
                source: Source::Import {
                    slot,
                    crc: installed.required,
                    additional: installed.additional,
                },
                bytes: 0,
            }
        }
    };
    progress.add(0)?;
    let path = entry.path(base)?;
    let (game, _) = install::layout(&path, names)?;
    let mut files = install::check_directory(&game, names)?;
    if let Source::Import { additional, .. } = &entry.source {
        files.extend(additional.keys().map(|name| path.join(name)));
    }
    entry.bytes = files
        .iter()
        .try_fold(0, |n, p| fs::metadata(p).map(|meta| n + meta.len()))?;
    let library = Library::open(std::slice::from_ref(&path), profile.name())?;
    if let Some(dir) = &staging {
        let receipt = File::create_new(dir.path().join("receipt.json"))?;
        serde_json::to_writer(receipt, &entry)?;
    }
    Ok(Prepared {
        entry,
        path,
        library,
        staging,
    })
}

pub(super) fn valid_url(raw: &str) -> bool {
    raw.parse::<ureq::http::Uri>().is_ok_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri.host().is_some_and(|host| !host.is_empty())
            && uri.authority().is_some_and(|a| !a.as_str().contains('@'))
    })
}

fn download(url: &str, progress: &Progress) -> Result<NamedTempFile> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .build()
        .into();
    fetch(&agent, url, progress)
}

fn fetch(agent: &ureq::Agent, url: &str, progress: &Progress) -> Result<NamedTempFile> {
    if !valid_url(url) {
        return Err("Use an HTTPS ZIP link without a username or password".into());
    }
    progress.downloading.store(true, Relaxed);
    let mut target = url.to_owned();
    for _ in 0..6 {
        progress.add(0)?;
        let mut response = agent
            .get(&target)
            .call()
            .map_err(|_| "Download failed. Check the HTTPS link and connection.")?;
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("Missing redirect location")?;
            if !valid_url(next) {
                return Err("Use a direct HTTPS link".into());
            }
            target = next.to_owned();
            continue;
        }
        if response.status() != 200 {
            return Err("The server did not return a ZIP file".into());
        }
        if response.body().content_length().is_some_and(|n| n > LIMIT) {
            return Err("ZIP exceeds 1 GiB".into());
        }
        let mut temp = NamedTempFile::new()?;
        install::stream(
            response.body_mut().as_reader(),
            temp.as_file_mut(),
            LIMIT,
            |n| progress.add(n),
        )
        .map_err(|_| "Download failed or exceeded 1 GiB")?;
        return Ok(temp);
    }
    Err("Too many redirects".into())
}

/// Local TLS fixture served by tools/test-asset-https.py. The generated
/// CA is scoped to this test client and never enters the system trust store.
#[cfg(test)]
#[test]
#[ignore = "uses the loopback HTTPS fixture"]
fn loopback_https_import() {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let url = std::env::var("RERA21_TEST_HTTPS").unwrap();
    let pem = fs::read(std::env::var_os("RERA21_TEST_CA").unwrap()).unwrap();
    let cert = Certificate::from_pem(&pem).unwrap();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::from([cert]))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let progress = Progress::default();
    let file = fetch(&agent, &format!("{url}/redirect"), &progress).unwrap();
    let base = tempfile::tempdir().unwrap();
    let data = prepare(
        base.path(),
        ProfileId::Ra2,
        Request::Import(file.path().to_owned()),
        &progress,
    )
    .unwrap();
    data.commit(base.path()).unwrap();
    assert!(
        !fs::read_to_string(base.path().join("sources.json"))
            .unwrap()
            .contains("https://")
    );
    for path in ["downgrade", "oversize", "partial", "missing", "loop"] {
        assert!(
            fetch(&agent, &format!("{url}/{path}"), &progress).is_err(),
            "{path}"
        );
    }
}
