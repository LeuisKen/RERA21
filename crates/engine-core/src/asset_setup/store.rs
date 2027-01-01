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

pub(super) const MISSING_BASE: &str = "Mount Red Alert 2 first. Missing ";

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Source {
    // The installation path can change between launches. Persist only the
    // preference, never an absolute path into the application bundle.
    Bundled {
        #[serde(skip)]
        root: PathBuf,
    },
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
    pub fn bundled(&self) -> bool {
        matches!(self.source, Source::Bundled { .. })
    }

    pub fn managed(&self) -> bool {
        matches!(self.source, Source::Import { .. })
    }

    pub fn path(&self, base: &Path) -> Result<PathBuf> {
        match &self.source {
            Source::Folder(path) | Source::Bundled { root: path } if path.is_absolute() => {
                Ok(path.clone())
            }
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

    fn verify(&self, base: &Path, progress: &Progress) -> Result<()> {
        if let Source::Import {
            crc, additional, ..
        } = &self.source
        {
            self.check_owner(base)?;
            let root = self.path(base)?;
            for (i, name) in self.files()?.into_iter().enumerate() {
                let path = root.join(name);
                if !fs::symlink_metadata(&path)?.is_file() {
                    return Err(format!("Invalid imported file: {name}").into());
                }
                let (_, hash) =
                    install::stream(File::open(path)?, io::sink(), LIMIT, |n| progress.add(n))?;
                let expected = if i < self.profile.required().len() {
                    crc.get(i)
                } else {
                    additional.get(name)
                };
                if expected != Some(&hash) {
                    return Err(format!("Checksum mismatch: {name}").into());
                }
            }
        }
        Ok(())
    }

    fn files(&self) -> Result<Vec<&str>> {
        let mut names = self.profile.required().to_vec();
        if let Source::Import { additional, .. } = &self.source {
            let allowed = self.profile.optional_import_files(true);
            for name in additional.keys() {
                if name.contains(['/', '\\', ':', '\0'])
                    || !(name.ends_with(".map") || allowed.contains(&name.as_str()))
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

// Most recently selected source first within each profile.
pub(super) fn entries(base: &Path) -> Result<Vec<Entry>> {
    let path = base.join("sources.json");
    let list = if path.try_exists()? {
        read_json(&path)?
    } else {
        Vec::new()
    };
    let bundle = std::env::var_os("RERA21_BUNDLED_ASSETS").map(PathBuf::from);
    Ok(with_bundle(list, bundle.as_deref()))
}

fn with_bundle(mut list: Vec<Entry>, root: Option<&Path>) -> Vec<Entry> {
    let Some(root) = root.filter(|p| p.is_absolute() && p.is_dir()) else {
        list.retain(|e| !e.bundled());
        return list;
    };
    for profile in [ProfileId::Yuri, ProfileId::Ra2] {
        let previous = list
            .iter()
            .position(|e| e.bundled() && e.profile == profile);
        if !profile.complete_in(root)
            || (!profile.base().is_empty() && !ProfileId::Ra2.complete_in(root))
        {
            list.retain(|e| !e.bundled() || e.profile != profile);
            continue;
        }
        let bytes = profile
            .required()
            .iter()
            .chain(profile.optional_import_files(true).iter())
            .filter_map(|name| fs::metadata(root.join(name)).ok())
            .map(|m| m.len())
            .sum();
        let entry = Entry {
            profile,
            source: Source::Bundled { root: root.into() },
            bytes,
        };
        if let Some(i) = previous {
            list[i] = entry;
        } else {
            list.push(entry);
        }
    }
    list
}

// A combined install can serve both modes with one receipt. An explicitly
// selected source always has priority over the other mode's embedded files.
pub(super) fn selected(base: &Path, list: &[Entry], profile: ProfileId) -> Option<usize> {
    list.iter().position(|e| e.profile == profile).or_else(|| {
        list.iter().position(|e| {
            (!e.managed() || e.check_owner(base).is_ok())
                && e.path(base).is_ok_and(|root| profile.complete_in(&root))
        })
    })
}

fn missing(root: &Path, names: &'static [&'static str]) -> Result<Vec<&'static str>> {
    let (game, _) = install::layout(root, names)?;
    let mut missing = names.to_vec();
    for file in fs::read_dir(game)? {
        let name = file?.file_name();
        missing.retain(|key| !name.eq_ignore_ascii_case(key));
        if missing.is_empty() {
            break;
        }
    }
    Ok(missing)
}

// The expansion is the first layer. Resolve its dependency only from the
// registered base game, never from arbitrary sibling folders or a MOD.
fn roots_for(
    base: &Path,
    list: &[Entry],
    profile: ProfileId,
    root: PathBuf,
    verify: Option<&Progress>,
) -> Result<Vec<PathBuf>> {
    if profile.base().is_empty() {
        return Ok(vec![root]);
    }
    let absent = missing(&root, profile.base())?;
    // A truncated archive alongside an expansion needs the same complete
    // replacement as a missing archive. Keep the diagnostic if no base exists.
    let bundled_error = if absent.is_empty() {
        let (dir, _) = install::layout(&root, profile.base())?;
        match install::check_directory(&dir, profile.base()) {
            Ok(_) => return Ok(vec![root]),
            Err(error) => error,
        }
    } else {
        format!("{MISSING_BASE}{}", absent.join(", ")).into()
    };
    let Some(companion) = selected(base, list, ProfileId::Ra2).map(|i| &list[i]) else {
        return Err(bundled_error);
    };
    let dependency = companion.path(base)?;
    if let Some(progress) = verify {
        companion.verify(base, progress)?;
    } else if companion.managed() {
        companion.check_owner(base)?;
    }
    let (game, _) = install::layout(&dependency, profile.base())?;
    install::check_directory(&game, profile.base())?;
    Ok(vec![root, dependency])
}

pub(super) fn registered_roots(
    base: &Path,
    list: &[Entry],
    profile: ProfileId,
    item: &Entry,
) -> Result<Vec<PathBuf>> {
    if item.managed() {
        item.check_owner(base)?;
    }
    let root = item.path(base)?;
    let (game, _) = install::layout(&root, profile.required())?;
    install::check_directory(&game, profile.required())?;
    roots_for(base, list, profile, root, None)
}

pub(crate) fn saved(profile: Option<&str>) -> Option<(ProfileId, Vec<PathBuf>)> {
    saved_in(&location()?, profile)
}

pub(super) fn saved_in(base: &Path, profile: Option<&str>) -> Option<(ProfileId, Vec<PathBuf>)> {
    let list = entries(base).ok()?;
    let id = match profile {
        Some(name) => ProfileId::parse(name)?,
        None => list.first()?.profile,
    };
    let item = list.get(selected(base, &list, id)?)?;
    let roots = registered_roots(base, &list, id, item).ok().or_else(|| {
        // A disconnected external folder must not strand an offline install.
        let fallback = list
            .iter()
            .find(|e| e.bundled() && e.profile == id && !item.bundled())?;
        registered_roots(base, &list, id, fallback).ok()
    })?;
    Some((id, roots))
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
    if entry.bundled() {
        return Err("Bundled game data is read-only".into());
    }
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
    pub(super) fn add(&self, n: u64) -> io::Result<()> {
        if self.cancel.load(Relaxed) {
            return Err(io::Error::other("Cancelled"));
        }
        if n != 0 {
            self.bytes.fetch_add(n, Relaxed);
        }
        Ok(())
    }
}

/// Classify the selected source without registering it or inferring a
/// dependency from the surrounding directories. The second flag only means
/// the expansion's own archives are present.
pub(super) fn detect(path: &Path, progress: &Progress) -> Result<(bool, bool)> {
    progress.add(0)?;
    let groups = [ProfileId::Ra2.required(), ProfileId::Yuri.required()];
    let [ra2, yuri] = if path.is_dir() {
        let mut ready = [false; 2];
        for (flag, names) in ready.iter_mut().zip(groups) {
            let (game, _) = install::layout(path, names)?;
            *flag = install::check_directory(&game, names).is_ok();
            progress.add(0)?;
        }
        ready
    } else {
        install::probe_zip(path, groups, |n| progress.add(n))?
    };
    Ok((ra2, yuri))
}

#[derive(Clone)]
pub(super) enum Request {
    Link(PathBuf),
    Import(PathBuf),
    Download(String),
    Existing(Entry),
}

pub(super) struct Prepared {
    pub entry: Entry,
    pub roots: Vec<PathBuf>,
    pub library: Library,
    companion: Option<Entry>,
    staging: Vec<TempDir>,
}

impl Prepared {
    // Only the foreground UI can publish a completed job. Dropping a cancelled
    // or rejected job also drops its unpublished directory.
    pub fn commit(self, base: &Path) -> Result<(ProfileId, Vec<PathBuf>, Library)> {
        let profile = self.library.profile();
        // Launching the other mode of a shared install must not change the
        // preferred source for the mode that owns its receipt.
        if profile == self.entry.profile || self.companion.is_some() {
            let mut list = entries(base)?;
            // A shared folder needs only one record unless an older explicit
            // choice would otherwise take precedence over the other mode.
            let companion = match self.companion {
                Some(other) if other.source == self.entry.source => {
                    list.retain(|e| e.source != self.entry.source);
                    list.iter()
                        .any(|e| e.profile == other.profile)
                        .then_some(other)
                }
                other => other,
            };
            // Keep both staging directories owned until the single index swap succeeds.
            for entry in companion.into_iter().chain([self.entry]) {
                list.retain(|e| e.profile != entry.profile || e.source != entry.source);
                list.insert(0, entry);
            }
            write_list(base, &list)?;
        }
        for dir in self.staging {
            let _ = dir.keep();
        }
        Ok((profile, self.roots, self.library))
    }
}

pub(super) fn prepare(
    base: &Path,
    profile: ProfileId,
    request: Request,
    progress: &Progress,
) -> Result<Prepared> {
    let list = entries(base)?;
    stage(
        base,
        profile,
        request,
        &list,
        progress,
        false,
        &mut install::ImportBudget::new(ProfileId::MOVIE_PACKS),
    )
}

/// Validate both choices before publishing either one. The expansion can
/// resolve its base from a staged receipt, without changing the saved source.
pub(super) fn prepare_pair(
    base: &Path,
    profile: ProfileId,
    ra2: Request,
    yuri: Request,
    progress: &Progress,
) -> Result<Prepared> {
    let shared = matches!((&ra2, &yuri), (Request::Import(a), Request::Import(b)) if a == b);
    let mut budget = install::ImportBudget::new(ProfileId::MOVIE_PACKS);
    let list = entries(base)?;
    let classic = stage(
        base,
        ProfileId::Ra2,
        ra2,
        &list,
        progress,
        false,
        &mut budget,
    )?;
    if !shared {
        budget = install::ImportBudget::new(ProfileId::MOVIE_PACKS);
    }
    let expansion = stage(
        base,
        ProfileId::Yuri,
        yuri,
        std::slice::from_ref(&classic.entry),
        progress,
        true,
        &mut budget,
    )?;
    let (mut launch, other) = match profile {
        ProfileId::Ra2 => (classic, expansion),
        ProfileId::Yuri => (expansion, classic),
    };
    launch.companion = Some(other.entry);
    launch.staging.extend(other.staging);
    Ok(launch)
}

fn stage(
    base: &Path,
    profile: ProfileId,
    request: Request,
    list: &[Entry],
    progress: &Progress,
    paired_expansion: bool,
    budget: &mut install::ImportBudget<'_>,
) -> Result<Prepared> {
    progress.add(0)?;
    let mut staging = None;
    let names = profile.required();
    let mut entry = match request {
        Request::Link(path) => Entry {
            profile,
            source: Source::Folder(fs::canonicalize(path)?),
            bytes: 0,
        },
        Request::Existing(e) => {
            e.verify(base, progress)?;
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
            // A combined ZIP may supply both slots. Extract the base files
            // once and keep each mode's optional archives in its own slot.
            let optional = profile.optional_import_files(!paired_expansion);
            let installed = install::install_with_budget(
                input,
                &dir.path().join("data"),
                names,
                &optional,
                |staged| {
                    let roots = roots_for(base, list, profile, staged.to_owned(), None)?;
                    let lib = Library::open(&roots, profile.name())?;
                    Ok(crate::menu::campaign_catalog::loose_missions(&lib))
                },
                |n| progress.add(n),
                budget,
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
    if entry.profile == profile && !entry.bundled() && (!entry.managed() || staging.is_some()) {
        entry.bytes = files
            .iter()
            .try_fold(0, |n, p| fs::metadata(p).map(|meta| n + meta.len()))?;
    }
    // The base of a pair has already been verified in this transaction.
    let roots = roots_for(
        base,
        list,
        profile,
        path,
        (!paired_expansion).then_some(progress),
    )?;
    let library = Library::open(&roots, profile.name())?;
    progress.add(0)?;
    if let Some(dir) = &staging {
        let receipt = File::create_new(dir.path().join("receipt.json"))?;
        serde_json::to_writer(receipt, &entry)?;
    }
    Ok(Prepared {
        entry,
        roots,
        library,
        companion: None,
        staging: staging.into_iter().collect(),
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
        let response = agent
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
        return save_download(response.into_body(), progress);
    }
    Err("Too many redirects".into())
}

pub(super) fn save_download(mut body: ureq::Body, progress: &Progress) -> Result<NamedTempFile> {
    progress.add(0)?;
    if body.content_length().is_some_and(|n| n > LIMIT) {
        return Err("ZIP exceeds 1 GiB".into());
    }
    let mut temp = tempfile::Builder::new().suffix(".zip").tempfile()?;
    install::stream(body.as_reader(), temp.as_file_mut(), LIMIT, |n| {
        progress.add(n)
    })
    .map_err(|_| "Download failed or exceeded 1 GiB")?;
    progress.add(0)?;
    Ok(temp)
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

#[cfg(test)]
mod tests;
