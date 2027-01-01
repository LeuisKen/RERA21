//! Read-only discovery. Validate each installation independently, in source order.
mod ea;
mod locations;
#[cfg(any(target_os = "macos", windows, test))]
mod process;
mod steam;
#[cfg(any(target_os = "macos", windows))]
use process::output;
#[cfg(target_os = "macos")]
mod spotlight;
#[cfg(any(windows, test))]
mod windows;

use super::{
    ProfileId,
    store::{self, Entry, plain_directory},
};
use locations::Locations;
use rera21_assets::install::check_directory;
use std::collections::{BTreeSet, HashSet};
use std::fs;
#[cfg(not(target_os = "ios"))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

const MAX_DIRS: usize = 2048;
const MAX_DEPTH: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Origin {
    #[default]
    History,
    #[cfg(windows)]
    Registry,
    Steam,
    Ea,
    Common,
    #[cfg(any(windows, target_os = "macos", test))]
    Index,
    Personal,
}

#[derive(Default)]
pub(super) struct Progress {
    pub cancel: AtomicBool,
    pub stage: Mutex<Origin>,
    pub checked: AtomicUsize,
    pub hits: AtomicUsize,
    pub partial: AtomicBool,
}

#[derive(Debug)]
pub(super) struct Candidate {
    pub path: PathBuf,
    pub ra2: bool,
    pub yuri: bool,
    pub origin: Origin,
    pub managed: Option<Entry>,
}

pub(super) fn find(base: Option<&Path>, progress: &Progress) -> Vec<Candidate> {
    if progress.cancel.load(Relaxed) {
        return Vec::new();
    }
    let mut search = Search::new(progress);
    search.history(base);
    if !search.cancelled() {
        let mut locations = Locations::system();
        #[cfg(windows)]
        {
            search.stage(Origin::Registry);
            let records = windows::records(&progress.cancel);
            search.walk(records.games, Origin::Registry, 1);
            locations.steam.extend(records.steam);
            locations.personal.extend(records.user);
        }
        search.libraries(&mut locations);
        #[cfg(any(windows, target_os = "macos"))]
        if !search.cancelled() {
            search.stage(Origin::Index);
            #[cfg(target_os = "macos")]
            let dirs = spotlight::indexed(locations.home.as_deref(), &progress.cancel);
            #[cfg(windows)]
            let dirs = windows::indexed(&progress.cancel);
            if let Some(dirs) = dirs {
                search.walk(dirs, Origin::Index, 0);
            } else {
                progress.partial.store(true, Relaxed);
            }
        }
        search.personal(locations.personal);
    }
    search.finish()
}

fn game_folder(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "red alert",
        "redalert",
        "red_alert",
        "red-alert",
        "ra2",
        "yuri",
        "红色警戒",
        "紅色警戒",
        "红警",
        "紅警",
        "尤里",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

/// Whether a path contains a step back to a parent folder. Below a `\\?\`
/// prefix, `components` does not split at `/`, while a join still resolves the
/// step. The text shows it in both cases.
fn steps_back(path: &Path) -> bool {
    path.as_os_str()
        .as_encoded_bytes()
        .split(|&b| b == b'/' || cfg!(windows) && b == b'\\')
        .any(|part| part == b"..")
}

fn allowed_root(path: &Path) -> bool {
    if !path.is_absolute() || path.parent().is_none() || steps_back(path) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix::{Disk, VerbatimDisk};
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Disk(d) | VerbatimDisk(d) if windows::local(d)))
        {
            return false;
        }
    }
    #[cfg(target_os = "ios")]
    {
        // iOS app sandboxes live under /var (a symlink to /private/var) with
        // unreadable ancestor directories above the container UUID.
        plain_directory(path).unwrap_or(false)
    }
    #[cfg(not(target_os = "ios"))]
    {
        // Android cannot inspect the ancestors of its private app directory.
        #[cfg(target_os = "android")]
        let (mut current, relative) = {
            let Some(root) = std::env::var_os("RERA21_CONFIG_DIR") else {
                return false;
            };
            let root = PathBuf::from(root);
            let Ok(relative) = path.strip_prefix(&root) else {
                return false;
            };
            if !plain_directory(&root).unwrap_or(false) {
                return false;
            }
            (root, relative)
        };
        #[cfg(not(target_os = "android"))]
        let (mut current, relative) = (PathBuf::new(), path);
        // Check each component before probing below it.
        for part in relative.components() {
            current.push(part);
            if matches!(part, Component::Normal(_)) && !plain_directory(&current).unwrap_or(false) {
                return false;
            }
        }
        true
    }
}

fn descend(parent: &Path, name: &str) -> bool {
    if name.starts_with('.') || matches!(name, "node_modules" | "target" | "__MACOSX") {
        return false;
    }
    let Some(dir) = parent.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.ends_with(".app")
        || [
            "common",
            "EA Games",
            "Origin Games",
            "Electronic Arts",
            "Applications",
            "Program Files",
            "Program Files (x86)",
        ]
        .iter()
        .any(|s| dir.eq_ignore_ascii_case(s))
    {
        return game_folder(name);
    }
    if parent
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|s| s.eq_ignore_ascii_case("Games"))
        && !game_folder(dir)
    {
        return game_folder(name);
    }
    true
}

struct Search<'a> {
    progress: &'a Progress,
    found: Vec<Candidate>,
    accepted: HashSet<PathBuf>,
}

impl<'a> Search<'a> {
    fn new(progress: &'a Progress) -> Self {
        Self {
            progress,
            found: Vec::new(),
            accepted: HashSet::new(),
        }
    }

    fn cancelled(&self) -> bool {
        self.progress.cancel.load(Relaxed)
    }

    fn stage(&self, origin: Origin) {
        if let Ok(mut stage) = self.progress.stage.lock() {
            *stage = origin;
        }
    }

    fn finish(self) -> Vec<Candidate> {
        if self.cancelled() {
            Vec::new()
        } else {
            self.found
        }
    }

    fn history(&mut self, base: Option<&Path>) {
        let Some(base) = base else { return };
        let Ok(entries) = store::entries(base) else {
            self.progress.partial.store(true, Relaxed);
            return;
        };
        for entry in entries {
            if self.cancelled() {
                return;
            }
            let Ok(path) = entry.path(base) else { continue };
            if !allowed_root(&path) || (entry.managed() && entry.check_owner(base).is_err()) {
                continue;
            }
            self.inspect(
                &path,
                Origin::History,
                entry.managed().then_some(entry),
                |_| true,
            );
        }
    }

    fn libraries(&mut self, loc: &mut Locations) {
        self.stage(Origin::Steam);
        loc.steam.sort_unstable();
        loc.steam.dedup();
        let steam = loc
            .steam
            .iter()
            .flat_map(|dir| steam::libraries(dir, &self.progress.cancel));
        self.walk(steam, Origin::Steam, MAX_DEPTH);
        self.stage(Origin::Ea);
        let ea = loc
            .ea
            .iter()
            .flat_map(|dir| ea::libraries(dir, &self.progress.cancel));
        self.walk(ea, Origin::Ea, 2);
        self.walk(std::mem::take(&mut loc.common), Origin::Common, MAX_DEPTH);
    }

    fn personal(&mut self, roots: Vec<PathBuf>) {
        // Give each personal folder an independent budget. A large Desktop must
        // not consume the entire queue before Downloads or Documents are reached.
        for root in roots.into_iter().collect::<BTreeSet<_>>() {
            if self.cancelled() {
                return;
            }
            self.walk([root], Origin::Personal, MAX_DEPTH);
        }
    }

    fn walk(
        &mut self,
        roots: impl IntoIterator<Item = PathBuf>,
        origin: Origin,
        depth_limit: usize,
    ) {
        self.stage(origin);
        let mut pending = BTreeSet::new();
        for root in roots {
            if self.cancelled() {
                return;
            }
            let Ok(path) = std::path::absolute(root) else {
                continue;
            };
            if allowed_root(&path) {
                pending.insert((0, path));
                if pending.len() > MAX_DIRS {
                    pending.pop_last();
                    self.progress.partial.store(true, Relaxed);
                }
            }
        }
        let mut visited = HashSet::new();
        while let Some((depth, path)) = pending.pop_first() {
            if self.cancelled() {
                return;
            }
            if visited.len() >= MAX_DIRS {
                self.progress.partial.store(true, Relaxed);
                break;
            }
            if !visited.insert(path.clone()) || !plain_directory(&path).unwrap_or(false) {
                continue;
            }
            let progress = self.progress;
            self.inspect(&path, origin, None, |entry| {
                if depth < depth_limit
                    && entry.file_type().is_ok_and(|t| t.is_dir())
                    && let Some(name) = entry.file_name().to_str()
                    && descend(&path, name)
                {
                    pending.insert((depth + 1, entry.path()));
                    if pending.len() > MAX_DIRS {
                        pending.pop_last();
                        progress.partial.store(true, Relaxed);
                    }
                    return true;
                }
                false
            });
        }
    }

    fn inspect(
        &mut self,
        path: &Path,
        origin: Origin,
        managed: Option<Entry>,
        mut visit: impl FnMut(&fs::DirEntry) -> bool,
    ) {
        if managed.is_none()
            && path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("data"))
            && path
                .parent()
                .is_some_and(|p| fs::symlink_metadata(p.join("receipt.json")).is_ok())
        {
            return;
        }
        let Ok(entries) = fs::read_dir(path) else {
            self.progress.partial.store(true, Relaxed);
            return;
        };
        self.progress.checked.fetch_add(1, Relaxed);
        let base = ProfileId::Ra2.required();
        let expansion = ProfileId::Yuri.required();
        let mut has_base = false;
        let mut has_expansion = false;
        let mut game = None;
        let mut maps = false;
        for item in entries {
            if self.cancelled() {
                return;
            }
            let Ok(entry) = item else {
                self.progress.partial.store(true, Relaxed);
                continue;
            };
            let name = entry.file_name();
            has_base |= name.eq_ignore_ascii_case(base[0]);
            has_expansion |= name.eq_ignore_ascii_case(expansion[0]);
            if visit(&entry) && managed.is_none() {
                if name.eq_ignore_ascii_case("game") {
                    game = Some(entry.path());
                } else if name.eq_ignore_ascii_case("maps") {
                    maps = plain_directory(&entry.path()).unwrap_or(false);
                }
            }
        }
        if self.cancelled() {
            return;
        }
        // Offer the explicitly traversed package, not just its game subfolder.
        // Never widen an indexed hit or a selected game folder to its parent.
        let data = if has_base || has_expansion {
            path
        } else if maps
            && let Some(game) = game.as_deref()
            && plain_directory(game).unwrap_or(false)
        {
            has_expansion = true;
            game
        } else {
            return;
        };
        let Ok(key) = fs::canonicalize(data) else {
            return;
        };
        if self.accepted.contains(&key) {
            return;
        }
        let complete_base = check_directory(data, base).is_ok();
        let ra2 = complete_base && managed.as_ref().is_none_or(|e| e.profile == ProfileId::Ra2);
        // An expansion-only directory is useful even on a fresh install.
        // Pairing and consent belong to the setup page, not the search order.
        let yuri = has_expansion
            && !self.cancelled()
            && managed
                .as_ref()
                .is_none_or(|e| e.profile == ProfileId::Yuri)
            && check_directory(data, expansion).is_ok();
        if ra2 || yuri {
            self.accepted.insert(key);
            self.found.push(Candidate {
                path: path.to_owned(),
                ra2,
                yuri,
                origin,
                managed,
            });
            self.progress.hits.fetch_add(1, Relaxed);
        }
    }
}

#[cfg(test)]
pub(super) fn search(
    roots: impl IntoIterator<Item = PathBuf>,
    cancel: &AtomicBool,
) -> Vec<Candidate> {
    let progress = Progress::default();
    progress.cancel.store(cancel.load(Relaxed), Relaxed);
    let mut search = Search::new(&progress);
    search.walk(roots, Origin::Common, MAX_DEPTH);
    search.finish()
}

#[cfg(test)]
mod tests;
