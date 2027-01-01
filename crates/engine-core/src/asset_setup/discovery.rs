//! First-run choices stay in memory until the player starts a verified game.
use super::{Action, Intent, Page, ProfileId, Progress, Request, Tab, catalog, scan, store};
use ProfileId::{Ra2, Yuri};
use catalog::Catalog;
use scan::Candidate;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed, mpsc},
};

pub(super) enum Discovery {
    Idle,
    Prompt,
    Searching(Worker),
    Inspecting(Inspection),
    Found,
    Help,
    Online(Box<Catalog>, Option<ProfileId>),
}

impl Discovery {
    pub fn active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

pub(super) struct Worker {
    pub progress: Arc<scan::Progress>,
    result: mpsc::Receiver<Vec<Candidate>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

enum Inspected {
    Local(PathBuf, bool, bool, bool),
    Online(Box<Catalog>),
}

pub(super) struct Inspection {
    progress: Arc<Progress>,
    result: mpsc::Receiver<store::Result<Inspected>>,
    pub online: bool,
}

impl Drop for Inspection {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

pub(super) struct Choice {
    pub path: PathBuf,
    pub origin: Option<scan::Origin>,
    request: Request,
}

#[derive(Default)]
pub(super) struct Guide {
    pub first_run: bool,
    pub from_manager: bool,
    pub focus: Option<Action>,
    sources: [Vec<Choice>; 2],
    download_urls: [String; 2],
    queued: VecDeque<PathBuf>,
}

impl Guide {
    fn choices(&self, profile: ProfileId) -> &[Choice] {
        &self.sources[usize::from(profile == Yuri)]
    }

    pub fn selected(&self, profile: ProfileId) -> Option<&Choice> {
        self.choices(profile).first()
    }

    pub fn multiple(&self, profile: ProfileId) -> bool {
        self.choices(profile).len() > 1
    }

    fn has_files(&self) -> bool {
        self.sources.iter().any(|s| !s.is_empty())
    }

    fn add(&mut self, profile: ProfileId, choice: Choice) {
        let items = &mut self.sources[usize::from(profile == Yuri)];
        if choice.origin.is_none() {
            items.retain(|c| c.path != choice.path);
            items.insert(0, choice);
        } else {
            items.push(choice);
        }
    }

    fn found(&mut self, mut candidates: Vec<Candidate>) {
        // Prefer one complete installation. Keep all alternatives in search order.
        if let Some(index) = candidates.iter().position(|c| c.ra2 && c.yuri) {
            candidates[..=index].rotate_right(1);
        }
        for c in candidates {
            for (present, profile) in [(c.ra2, Ra2), (c.yuri, Yuri)] {
                if present {
                    self.add(
                        profile,
                        Choice {
                            path: c.path.clone(),
                            origin: Some(c.origin),
                            request: c
                                .managed
                                .clone()
                                .map_or_else(|| Request::Link(c.path.clone()), Request::Existing),
                        },
                    );
                }
            }
        }
    }

    /// Use one download for both slots only when neither slot was selected locally.
    pub fn bundled_base(&self, catalog: &Catalog, profile: ProfileId) -> bool {
        profile == Yuri
            && !self.has_files()
            && catalog.package(Yuri).is_some_and(|p| p.includes_ra2)
    }

    pub fn download_needed(&self, catalog: &Catalog, profile: ProfileId, id: ProfileId) -> bool {
        self.selected(id).is_none()
            && catalog.package(id).is_some()
            && match id {
                Ra2 => !self.bundled_base(catalog, profile),
                Yuri => profile == Yuri,
            }
    }

    pub fn download_url(&self, id: ProfileId) -> &str {
        &self.download_urls[usize::from(id == Yuri)]
    }

    pub fn download_url_mut(&mut self, id: ProfileId) -> &mut String {
        &mut self.download_urls[usize::from(id == Yuri)]
    }

    pub fn can_offer(&self, catalog: &Catalog, profile: ProfileId) -> bool {
        let base = self.selected(Ra2).is_some();
        let expansion = self.selected(Yuri).is_some();
        match profile {
            Ra2 => !base && !expansion && catalog.package(Ra2).is_some(),
            Yuri => {
                (!base || !expansion)
                    && (base
                        || catalog.package(Ra2).is_some()
                        || self.bundled_base(catalog, profile))
                    && (expansion || catalog.package(Yuri).is_some())
            }
        }
    }
}

impl Page {
    pub(crate) fn startup(profile: ProfileId, interactive: bool) -> Self {
        let mut page = Self::new(profile, &[], interactive, None);
        if interactive && page.status.is_none() {
            if page.slot(profile).index.is_none() {
                page.guide.first_run = true;
                page.open_guide();
            } else if let Some(base) = &page.base
                && let Some(index) = page.slot(profile).index
                && !page.slot(profile).ready
                && let Err(error) =
                    store::registered_roots(base, &page.entries, profile, &page.entries[index])
            {
                page.tab = Tab::Storage;
                page.mount_error(error.to_string());
            }
        }
        page
    }

    fn transition(&mut self, state: Discovery) {
        self.editing = false;
        self.select_all = false;
        self.guide.download_urls = Default::default();
        self.guide.focus = None;
        self.pressed = None;
        self.status = None;
        self.discovery = state;
    }

    pub(super) fn open_guide(&mut self) {
        self.guide.from_manager = false;
        self.guide.sources = Default::default();
        self.guide.queued.clear();
        self.tab = Tab::Local;
        self.transition(Discovery::Prompt);
    }

    fn review(&mut self) {
        self.transition(if self.guide.has_files() {
            Discovery::Found
        } else {
            Discovery::Prompt
        });
    }

    fn remember_base(&mut self) {
        // Reuse a previously approved base for a separately supplied expansion.
        let slot = self.slot(Ra2);
        if self.guide.selected(Ra2).is_none()
            && slot.ready
            && let Some(i) = slot.index
            && let Some(e) = self.entries.get(i)
            && let Some(base) = &self.base
            && let Ok(path) = e.path(base)
        {
            self.guide.add(
                Ra2,
                Choice {
                    path,
                    origin: Some(scan::Origin::History),
                    request: Request::Existing(e.clone()),
                },
            );
        }
    }

    pub(super) fn download_editor(&self) -> Option<ProfileId> {
        if self.editing
            && self.job.is_none()
            && let Some(Action::DownloadField(id)) = self.guide.focus
            && matches!(self.discovery, Discovery::Online(_, Some(_)))
        {
            Some(id)
        } else {
            None
        }
    }

    pub(super) fn scan_key(&mut self, key: &str) {
        match key {
            "Escape" => self.scan_action(Action::Cancel),
            "Tab" | "ArrowRight" | "ArrowDown" | "ArrowLeft" | "ArrowUp" => {
                let controls = self.buttons();
                if controls.is_empty() {
                    return;
                }
                let n = controls.len();
                let forward = !matches!(key, "ArrowLeft" | "ArrowUp");
                let i = controls
                    .iter()
                    .position(|b| Some(b.id) == self.guide.focus)
                    .map_or(if forward { 0 } else { n - 1 }, |i| {
                        if forward {
                            (i + 1) % n
                        } else {
                            (i + n - 1) % n
                        }
                    });
                self.guide.focus = Some(controls[i].id);
                self.editing = matches!(controls[i].id, Action::DownloadField(_));
                self.select_all = self.editing;
            }
            // Neither a stray Enter nor a key-repeat may grant consent.
            "Enter" | "NumpadEnter" | "Space" => {
                if let Some(action) = self.guide.focus {
                    self.scan_action(action);
                }
            }
            _ => {}
        }
    }

    pub(super) fn scan_action(&mut self, action: Action) {
        self.pressed = None;
        if self.job.is_some() {
            if action == Action::Cancel {
                self.job = None;
                self.guide.focus = None;
                self.status = None;
            }
            return;
        }
        self.editing = false;
        self.select_all = false;
        match action {
            Action::Language => self.zh = !self.zh,
            Action::Back => self.leave = true,
            Action::More => self.transition(Discovery::Idle),
            Action::Cancel => match &mut self.discovery {
                Discovery::Online(_, selected) if selected.is_some() => {
                    *selected = None;
                    self.guide.download_urls = Default::default();
                    self.guide.focus = None;
                    self.status = None;
                }
                Discovery::Help | Discovery::Online(..) | Discovery::Inspecting(_) => {
                    self.guide.queued.clear();
                    self.review();
                }
                Discovery::Prompt if self.guide.first_run && !self.guide.from_manager => {
                    self.leave = true
                }
                Discovery::Found | Discovery::Searching(_)
                    if self.guide.first_run && !self.guide.from_manager =>
                {
                    self.open_guide()
                }
                _ => self.transition(Discovery::Idle),
            },
            Action::AllowScan => {
                let base = self.base.clone();
                self.begin_scan(move |progress| scan::find(base.as_deref(), progress));
            }
            Action::Folder | Action::File => self.browse(action == Action::Folder),
            Action::Cycle(profile) => {
                let items = &mut self.guide.sources[usize::from(profile == Yuri)];
                if items.len() > 1 {
                    items.rotate_left(1);
                }
                self.status = None;
            }
            Action::SkipExpansion => {
                self.guide.sources[1].clear();
                self.review();
            }
            Action::Play(profile) => self.play_selection(profile, None),
            Action::GetFiles if catalog::configured() => {
                self.remember_base();
                self.inspect(true, |progress| {
                    catalog::load(progress).map(|c| Inspected::Online(Box::new(c)))
                });
            }
            Action::GetFiles => self.transition(Discovery::Help),
            Action::PickDownload(profile) => {
                if let Discovery::Online(catalog, selected) = &mut self.discovery
                    && self.guide.can_offer(catalog, profile)
                {
                    for id in [Ra2, Yuri] {
                        if self.guide.download_needed(catalog, profile, id)
                            && let Some(pkg) = catalog.package(id)
                        {
                            pkg.default_url()
                                .clone_into(self.guide.download_url_mut(id));
                        }
                    }
                    *selected = Some(profile);
                    self.guide.focus = None;
                }
            }
            Action::DownloadField(id) | Action::PasteDownload(id) | Action::ResetDownload(id) => {
                if let Discovery::Online(cat, Some(profile)) = &self.discovery
                    && self.guide.download_needed(cat, *profile, id)
                    && let Some(pkg) = cat.package(id)
                {
                    self.status = None;
                    self.guide.focus = Some(Action::DownloadField(id));
                    if action == Action::ResetDownload(id) {
                        pkg.default_url()
                            .clone_into(self.guide.download_url_mut(id));
                    } else {
                        self.editing = true;
                        self.select_all = true;
                        if action == Action::PasteDownload(id) {
                            self.paste();
                        }
                    }
                }
            }
            Action::Download => {
                if let Discovery::Online(cat, Some(profile)) = &self.discovery
                    && self.guide.can_offer(cat, *profile)
                {
                    for id in [Ra2, Yuri] {
                        if self.guide.download_needed(cat, *profile, id)
                            && !catalog::https(self.guide.download_url(id).trim())
                        {
                            self.scan_action(Action::DownloadField(id));
                            self.error(self.t(
                                "请输入有效的 HTTPS 直链，或恢复默认地址。",
                                "Enter a direct HTTPS link or restore the default.",
                            ));
                            return;
                        }
                    }
                    self.play_selection(*profile, Some(cat.clone()));
                }
            }
            _ => {}
        }
    }

    fn play_selection(&mut self, profile: ProfileId, catalog: Option<Box<Catalog>>) {
        if !self.interactive {
            return;
        }
        let local = |id| self.guide.selected(id).map(|c| c.request.clone());
        let ra = local(Ra2);
        let md = local(Yuri);
        let bundled = catalog
            .as_ref()
            .is_some_and(|c| self.guide.bundled_base(c, profile));
        if catalog.is_none() && (ra.is_none() || (profile == Yuri && md.is_none())) {
            return;
        }
        self.guide.focus = None;
        self.status = None;
        let urls = self.guide.download_urls.clone();
        self.submit(Intent::Play, move |base, progress| {
            // Keep verified temporary ZIPs alive until the import transaction ends.
            let mut archives = Vec::new();
            let mut resolve = |id, request: Option<Request>| -> store::Result<Request> {
                if let Some(r) = request {
                    return Ok(r);
                }
                let package = catalog
                    .as_ref()
                    .and_then(|c| c.package(id))
                    .ok_or("Missing download")?;
                let (file, contains_base) =
                    package.download_from(&urls[usize::from(id == Yuri)], progress)?;
                if bundled && !contains_base {
                    return Err(
                        format!("{}{}", store::MISSING_BASE, Ra2.required().join(", ")).into(),
                    );
                }
                let path = file.path().to_owned();
                archives.push(file);
                Ok(Request::Import(path))
            };
            if bundled {
                let zip = resolve(Yuri, None)?;
                return store::prepare_pair(base, profile, zip.clone(), zip, progress);
            }
            let ra = resolve(Ra2, ra)?;
            if profile == Yuri || md.is_some() {
                let md = resolve(Yuri, md)?;
                store::prepare_pair(base, profile, ra, md, progress)
            } else {
                store::prepare(base, profile, ra, progress)
            }
        });
    }

    pub(super) fn inspect_choice(&mut self, path: &Path) {
        match &self.discovery {
            Discovery::Inspecting(job) if !job.online => {
                self.guide.queued.push_back(path.to_owned())
            }
            Discovery::Prompt | Discovery::Found => {
                let mut path = path.to_owned();
                self.inspect(false, move |progress| {
                    if path.is_file()
                        && path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("mix"))
                    {
                        path.pop();
                    }
                    let archive = path.is_file();
                    let (ra, md) = store::detect(&path, progress)?;
                    if !(ra || md) {
                        return Err("No game files found".into());
                    }
                    Ok(Inspected::Local(path, ra, md, archive))
                });
            }
            _ => {}
        }
    }

    fn inspect(
        &mut self,
        online: bool,
        work: impl FnOnce(&Progress) -> store::Result<Inspected> + Send + 'static,
    ) {
        if !self.interactive {
            return;
        }
        let progress = Arc::new(Progress::default());
        let flag = progress.clone();
        let (tx, result) = mpsc::channel();
        let builder = std::thread::Builder::new().name("game-data-review".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        match builder.spawn(move || {
            let _ = tx.send(work(&flag));
        }) {
            Ok(_) => self.transition(Discovery::Inspecting(Inspection {
                progress,
                result,
                online,
            })),
            Err(e) => self.error(e.to_string()),
        }
    }

    fn poll_inspection(&mut self) {
        let Discovery::Inspecting(job) = &self.discovery else {
            return;
        };
        let online = job.online;
        match job.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(Ok(Inspected::Online(catalog))) => self.transition(Discovery::Online(catalog, None)),
            Ok(Ok(Inspected::Local(path, ra, md, archive))) => {
                for (present, id) in [(ra, Ra2), (md, Yuri)] {
                    if present {
                        let request = if archive {
                            Request::Import(path.clone())
                        } else {
                            Request::Link(path.clone())
                        };
                        self.guide.add(
                            id,
                            Choice {
                                path: path.clone(),
                                origin: None,
                                request,
                            },
                        );
                    }
                }
                if md {
                    self.remember_base();
                }
                self.review();
            }
            _ => {
                self.review();
                self.error(if online {
                    self.t(
                        "无法获取或验证资源清单。请重试或选择本地文件。",
                        "Could not load or verify the catalog. Try again or choose local files.",
                    )
                } else {
                    self.t(
                        "未找到完整游戏文件。请选择安装目录或包含游戏文件的 ZIP。",
                        "No complete game found. Choose your installation folder or a game ZIP.",
                    )
                });
            }
        }
        if let Some(path) = self.guide.queued.pop_front() {
            self.inspect_choice(&path);
        }
    }

    pub(super) fn begin_scan(
        &mut self,
        search: impl FnOnce(&scan::Progress) -> Vec<Candidate> + Send + 'static,
    ) {
        if !self.interactive || !matches!(self.discovery, Discovery::Prompt) {
            return;
        }
        let progress = Arc::new(scan::Progress::default());
        let flag = progress.clone();
        let (tx, result) = mpsc::channel();
        let builder = std::thread::Builder::new().name("game-data-scan".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        match builder.spawn(move || {
            let _ = tx.send(search(&flag));
        }) {
            Ok(_) => self.transition(Discovery::Searching(Worker { progress, result })),
            Err(error) => self.error(error.to_string()),
        }
    }

    pub(super) fn poll_scan(&mut self) {
        self.poll_inspection();
        let Discovery::Searching(worker) = &self.discovery else {
            return;
        };
        let result = match worker.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            result => result,
        };
        let partial = worker.progress.partial.load(Relaxed);
        if let Ok(folders) = result
            && !folders.is_empty()
        {
            self.guide.found(folders);
            self.remember_base();
            self.review();
            return;
        }
        self.scan_action(Action::Cancel);
        self.status = Some((
            if partial {
                self.t(
                    "部分位置未能检查。请手动选择游戏目录或 ZIP 包。",
                    "Some locations could not be checked. Choose a folder or ZIP.",
                )
            } else {
                self.t(
                    "未找到游戏。请选择游戏目录、ZIP 压缩包，或查看获取方法。",
                    "No game found. Choose a folder or ZIP, or check how to get files.",
                )
            }
            .into(),
            false,
        ));
    }
}
