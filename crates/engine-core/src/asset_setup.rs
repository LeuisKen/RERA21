//! Asset-independent setup and storage pages. The host supplies paths, text,
//! pointer or touch events. The game owns drawing and all state transitions.
mod catalog;
mod discovery;
mod manager;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) use manager::open_folder;
mod scan;
mod skin;
mod store;
#[cfg(test)]
mod tests;
mod view;

use self::discovery::Discovery;
use crate::branding::{Contact, CopyNotice, NOTICE_DURATION};
use crate::canvas::Canvas;
use crate::library::{Library, ProfileId};
use crate::menu::dialogs::{Rect, contains};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering::Relaxed, mpsc};
pub(crate) use store::saved;
use store::{Entry, Prepared, Progress, Request};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Local,
    Web,
    Storage,
    Mods,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Contact(Contact),
    Language,
    AskScan,
    AllowScan,
    Play(ProfileId),
    More,
    GetFiles,
    PickDownload(ProfileId),
    DownloadField(ProfileId),
    PasteDownload(ProfileId),
    ResetDownload(ProfileId),
    Download,
    Cycle(ProfileId),
    SkipExpansion,
    Back,
    Tab(Tab),
    Mod(manager::Command),
    Profile(ProfileId),
    Folder,
    File,
    Field,
    Paste,
    Link,
    Copy,
    Launch,
    Mount,
    Previous,
    Next,
    Verify,
    Remove,
    Confirm,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Verify,
    Mount,
    Play,
}

#[derive(Clone, Copy, Default)]
struct Slot {
    index: Option<usize>,
    ready: bool,
    paired: bool,
}

struct Job {
    progress: Arc<Progress>,
    result: mpsc::Receiver<Result<Prepared, String>>,
    intent: Intent,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

pub(crate) enum Outcome {
    Return,
    Quit,
    Start(ProfileId, Vec<PathBuf>, Box<Library>),
    PlayMod(
        ProfileId,
        Vec<PathBuf>,
        Option<Box<crate::mods::Entry>>,
        Box<Library>,
    ),
}

pub(crate) fn storage_location() -> Option<PathBuf> {
    store::location()
}

pub(crate) struct Page {
    mods: manager::Manager,
    backdrop: skin::Backdrop,
    base: Option<PathBuf>,
    profile: ProfileId,
    zh: bool,
    // The menu releases its mounts on entry. Never reopen a source the user removed.
    return_roots: Vec<PathBuf>,
    interactive: bool,
    tab: Tab,
    local: String,
    url: String,
    editing: bool,
    select_all: bool,
    copy: bool,
    confirm: bool,
    entries: Vec<Entry>,
    slots: [Slot; 2],
    index: usize,
    hover: Option<(i32, i32)>,
    pressed: Option<Action>,
    notice: Option<(CopyNotice, std::time::Instant)>,
    status: Option<(String, bool)>,
    job: Option<Job>,
    discovery: Discovery,
    guide: discovery::Guide,
    leave: bool,
}

impl Page {
    pub(crate) fn new(
        profile: ProfileId,
        return_roots: &[PathBuf],
        interactive: bool,
        error: Option<String>,
    ) -> Self {
        let base = store::location();
        let locale = std::env::var("RERA21_LANGUAGE")
            .ok()
            .or_else(sys_locale::get_locale)
            .unwrap_or_default();
        let entries = base.as_deref().map(store::entries).transpose();
        let status = error
            .or_else(|| entries.as_ref().err().map(|e| e.to_string()))
            .map(|e| (e, true));
        let entries = entries.ok().flatten().unwrap_or_default();
        let mut page = Self {
            mods: manager::Manager::new(profile),
            backdrop: skin::Backdrop::default(),
            base,
            profile,
            zh: locale.starts_with("zh"),
            return_roots: return_roots.to_vec(),
            interactive,
            tab: if return_roots.is_empty() {
                Tab::Local
            } else {
                Tab::Storage
            },
            local: String::new(),
            url: String::new(),
            editing: false,
            select_all: false,
            copy: false,
            confirm: false,
            entries,
            slots: [Slot::default(); 2],
            index: 0,
            hover: None,
            pressed: None,
            notice: None,
            status,
            job: None,
            discovery: Discovery::Idle,
            guide: discovery::Guide::default(),
            leave: false,
        };
        page.update_slots();
        page
    }

    fn slot(&self, profile: ProfileId) -> Slot {
        self.slots[usize::from(profile == ProfileId::Yuri)]
    }

    // Refresh on storage changes only. No directory scans during drawing.
    fn update_slots(&mut self) {
        let Some(base) = &self.base else { return };
        self.slots = [ProfileId::Ra2, ProfileId::Yuri].map(|profile| {
            let index = store::selected(base, &self.entries, profile);
            let roots = index.and_then(|i| {
                store::registered_roots(base, &self.entries, profile, &self.entries[i]).ok()
            });
            Slot {
                index,
                ready: roots.is_some(),
                paired: roots.is_some_and(|r| r.len() > 1),
            }
        });
        if let Some(i) = self.slot(self.profile).index {
            self.index = i;
        } else if self.tab == Tab::Storage
            && let Some(e) = self.entries.get(self.index)
        {
            self.profile = e.profile;
        }
    }

    fn select_slot(&mut self, profile: ProfileId) {
        self.profile = profile;
        if let Some(i) = self.slot(profile).index {
            self.index = i;
        } else {
            self.tab = Tab::Local;
            self.local.clear();
        }
    }

    fn t<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.zh { zh } else { en }
    }

    fn text(&self) -> &str {
        if let Some(id) = self.download_editor() {
            self.guide.download_url(id)
        } else if self.tab == Tab::Web {
            &self.url
        } else {
            &self.local
        }
    }
    fn text_mut(&mut self) -> &mut String {
        if let Some(id) = self.download_editor() {
            self.guide.download_url_mut(id)
        } else if self.tab == Tab::Web {
            &mut self.url
        } else {
            &mut self.local
        }
    }

    pub(crate) fn text_area(&self) -> Option<Rect> {
        if self.tab == Tab::Mods {
            return self.mods.text_area();
        }
        if self.discovery.active() {
            return self.download_input_rect(self.download_editor()?);
        }
        self.editing.then_some(view::FIELD)
    }

    pub(crate) fn input(&mut self, text: &str) {
        if self.tab == Tab::Mods {
            if self.mods.input(text) {
                self.status = None;
            }
            return;
        }
        if !self.editing
            || self.job.is_some()
            || (self.discovery.active() && self.download_editor().is_none())
        {
            return;
        }
        if self.select_all {
            self.text_mut().clear();
            self.select_all = false;
        }
        let value = self.text_mut();
        for ch in text.chars().filter(|c| !c.is_control()) {
            if value.len() + ch.len_utf8() > 8192 {
                break;
            }
            value.push(ch);
        }
        self.status = None;
    }

    pub(crate) fn paste(&mut self) {
        if !self.interactive
            || self.tab == Tab::Storage
            || (self.tab == Tab::Mods && self.mods.text_area().is_none())
            || self.job.is_some()
            || (self.discovery.active() && self.download_editor().is_none())
        {
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        if let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
            self.editing = self.tab != Tab::Mods;
            self.input(text.trim());
            return;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        if let Some(text) = crate::host_hooks::read_clipboard() {
            self.editing = self.tab != Tab::Mods;
            self.input(text.trim());
            return;
        }
        self.error(self.t(
            "无法读取剪贴板，请直接输入。",
            "Clipboard unavailable. Enter the text directly.",
        ));
    }

    pub(crate) fn accepts_choice(&self) -> bool {
        self.job.is_none()
            && !self.confirm
            && (self.interactive || self.tab == Tab::Mods && self.mods.scripted)
            && match &self.discovery {
                Discovery::Idle | Discovery::Prompt | Discovery::Found => true,
                Discovery::Inspecting(job) => !job.online,
                _ => false,
            }
    }

    pub(crate) fn choose(&mut self, path: &Path) {
        if !self.accepts_choice() {
            return;
        }
        if self.discovery.active() {
            self.inspect_choice(path);
            return;
        }
        if self.tab == Tab::Mods {
            self.mods.queue_drop(path);
            return;
        }
        self.tab = Tab::Local;
        self.editing = false;
        self.select_all = false;
        self.status = None;
        let Some(value) = path.to_str() else {
            self.error(self.t("路径包含无法识别的字符。", "The path is not valid Unicode."));
            return;
        };
        self.local = value.to_owned();
    }

    fn browse(&mut self, folder: bool) {
        if !self.interactive {
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            let dialog = rfd::FileDialog::new();
            let path = if folder {
                dialog.pick_folder()
            } else if self.discovery.active() {
                dialog.add_filter("ZIP", &["zip", "ZIP"]).pick_file()
            } else {
                dialog
                    .add_filter("MIX / ZIP", &["mix", "zip", "MIX", "ZIP"])
                    .pick_file()
            };
            if let Some(path) = path {
                self.choose(&path);
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            if crate::host_hooks::open_file_picker(folder, self.discovery.active()) {
                return;
            }
            let _ = folder;
            #[cfg(target_os = "ios")]
            if self.local.trim().is_empty()
                && let Some(dir) = std::env::var_os("RERA21_CONFIG_DIR")
                && let Some(text) = dir.to_str()
            {
                self.local = text.to_owned();
            }
            self.editing = true;
        }
    }

    fn is_zip(&self) -> bool {
        Path::new(self.local.trim())
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = None;
        self.hover = None;
    }

    pub(crate) fn pointer(&mut self, action: &str, x: i32, y: i32) {
        self.hover = Some((x, y));
        if action == "move" {
            return;
        }
        let hit = self
            .buttons()
            .into_iter()
            .find(|b| contains((x, y), b.rect))
            .map(|b| b.id)
            .or_else(|| view::contact_at(self.zh, (x, y)).map(Action::Contact));
        match action {
            "down" => self.pressed = hit,
            "up" => {
                if let Some(id) = self.pressed.take()
                    && Some(id) == hit
                {
                    self.activate(id);
                }
            }
            "right" => self.key("Escape"),
            _ => {}
        }
    }

    pub(crate) fn key(&mut self, key: &str) {
        if self.editing && self.job.is_none() && !self.confirm && self.tab != Tab::Mods {
            match key {
                "Escape" => {
                    self.editing = false;
                    self.select_all = false;
                    return;
                }
                "Ctrl+KeyA" => {
                    self.select_all = true;
                    return;
                }
                "Backspace" | "Delete" => {
                    if self.select_all {
                        self.text_mut().clear();
                        self.select_all = false;
                    } else {
                        self.text_mut().pop();
                    }
                    self.status = None;
                    return;
                }
                "Enter" | "NumpadEnter" | "Space" if self.discovery.active() => return,
                _ => {}
            }
        }
        if self.discovery.active() {
            self.scan_key(key);
            return;
        }
        if self.tab == Tab::Mods {
            self.mod_key(key);
            return;
        }
        if self.job.is_some() || self.confirm {
            if key == "Escape" {
                self.activate(Action::Cancel);
            }
            return;
        }
        match key {
            "Escape" => self.activate(Action::Back),
            "Enter" | "NumpadEnter" => self.activate(Action::Launch),
            "ArrowUp" | "ArrowLeft" if self.tab == Tab::Storage => self.activate(Action::Previous),
            "ArrowDown" | "ArrowRight" if self.tab == Tab::Storage => self.activate(Action::Next),
            "Tab" => self.activate(Action::Tab(match self.tab {
                Tab::Local => Tab::Web,
                Tab::Web => Tab::Storage,
                Tab::Storage => Tab::Mods,
                Tab::Mods => unreachable!(),
            })),
            _ => {}
        }
    }

    fn activate(&mut self, id: Action) {
        // A footer click is independent of the selected folder, pending job and dialog.
        if let Action::Contact(contact) = id {
            if self.interactive {
                self.notice = Some((contact.copy(), std::time::Instant::now() + NOTICE_DURATION));
            }
            return;
        }
        if self.discovery.active() {
            self.scan_action(id);
            return;
        }
        if !self.interactive
            && matches!(
                id,
                Action::Launch | Action::Mount | Action::Verify | Action::Confirm
            )
        {
            return;
        }
        self.status = None;
        if !matches!(id, Action::Field | Action::Paste) {
            self.editing = false;
            self.select_all = false;
        }
        match id {
            Action::Language => self.zh = !self.zh,
            Action::AskScan if self.interactive => {
                self.open_guide();
                self.guide.from_manager = true;
            }
            Action::AskScan
            | Action::AllowScan
            | Action::Play(_)
            | Action::Contact(_)
            | Action::SkipExpansion
            | Action::Cycle(_)
            | Action::PickDownload(_)
            | Action::DownloadField(_)
            | Action::PasteDownload(_)
            | Action::ResetDownload(_)
            | Action::Download
            | Action::GetFiles
            | Action::More => {}
            Action::Back if self.guide.first_run && self.return_roots.is_empty() => {
                self.open_guide()
            }
            Action::Back => self.leave = true,
            Action::Mod(command) => self.mod_action(command),
            Action::Tab(Tab::Mods) => self.show_mods(),
            Action::Tab(tab) => {
                self.tab = tab;
                self.editing = tab == Tab::Web;
                if tab == Tab::Storage {
                    self.update_slots();
                }
            }
            Action::Profile(profile) if self.tab == Tab::Storage => self.select_slot(profile),
            Action::Profile(profile) => self.profile = profile,
            Action::Folder => self.browse(true),
            Action::File => self.browse(false),
            Action::Paste => self.paste(),
            Action::Field => self.editing = true,
            Action::Link => self.copy = false,
            Action::Copy => self.copy = true,
            Action::Previous | Action::Next => {
                self.index = if id == Action::Previous {
                    self.index.saturating_sub(1)
                } else {
                    (self.index + 1).min(self.entries.len().saturating_sub(1))
                };
                if let Some(entry) = self.entries.get(self.index) {
                    self.profile = entry.profile;
                }
            }
            Action::Launch => self.start(Intent::Play),
            Action::Mount => self.start(Intent::Mount),
            Action::Verify => self.start(Intent::Verify),
            Action::Remove => self.confirm = true,
            Action::Cancel => {
                self.job = None;
                self.confirm = false;
            }
            Action::Confirm => {
                self.confirm = false;
                if self.interactive
                    && let (Some(base), Some(entry)) = (&self.base, self.entries.get(self.index))
                {
                    if let Err(e) = store::remove(base, entry) {
                        self.error(e.to_string());
                        return;
                    }
                    if entry
                        .path(base)
                        .is_ok_and(|path| self.return_roots.contains(&path))
                    {
                        self.return_roots.clear();
                    }
                    self.entries.remove(self.index);
                    self.index = self.index.min(self.entries.len().saturating_sub(1));
                    self.update_slots();
                    if self.entries.is_empty() && self.return_roots.is_empty() {
                        self.tab = Tab::Local;
                    }
                    let yuri = self.slot(ProfileId::Yuri);
                    if yuri.index.is_some() && !yuri.ready {
                        self.error(self.t("已移除。尤里的复仇资源不完整，请重新挂载缺少的文件。",
                            "Removed. Yuri’s Revenge is incomplete. Mount the missing files to play."));
                    } else {
                        self.status = Some((self.t("已移除。", "Removed.").into(), false));
                    }
                }
            }
        }
    }

    fn error(&mut self, error: impl Into<String>) {
        self.status = Some((error.into(), true));
    }

    fn mount_error(&mut self, error: String) {
        if self.zh
            && let Some(files) = error.strip_prefix(store::MISSING_BASE)
        {
            self.error(format!("请先挂载红色警戒 2。缺少 {files}"));
        } else {
            self.error(error);
        }
    }

    fn start(&mut self, intent: Intent) {
        if !self.interactive {
            return;
        }
        let (profile, request) = match self.tab {
            Tab::Mods => return,
            Tab::Storage => {
                let Some(entry) = self.entries.get(self.index) else {
                    return;
                };
                (self.profile, Request::Existing(entry.clone()))
            }
            Tab::Web => {
                if !store::valid_url(self.url.trim()) {
                    self.editing = true;
                    self.select_all = true;
                    self.error(self.t(
                        "请输入不含用户名或密码的 HTTPS ZIP 直链。",
                        "Enter an HTTPS ZIP link without a username or password.",
                    ));
                    return;
                }
                (self.profile, Request::Download(self.url.trim().to_owned()))
            }
            Tab::Local => {
                if self.local.trim().is_empty() {
                    self.error(self.t(
                        "请先选择游戏文件夹、MIX 文件或 ZIP 包。",
                        "Choose a folder, MIX file or ZIP first.",
                    ));
                    return;
                }
                let mut path = PathBuf::from(self.local.trim());
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("mix"))
                    && path.is_file()
                {
                    path.pop();
                    if path.as_os_str().is_empty() {
                        path.push(".");
                    }
                }
                let req = if self.copy || self.is_zip() {
                    Request::Import(path)
                } else {
                    Request::Link(path)
                };
                (self.profile, req)
            }
        };
        self.prepare(profile, request, intent);
    }

    fn prepare(&mut self, profile: ProfileId, request: Request, intent: Intent) {
        self.submit(intent, move |base, progress| {
            store::prepare(base, profile, request, progress)
        });
    }

    fn submit(
        &mut self,
        intent: Intent,
        work: impl FnOnce(&Path, &Progress) -> store::Result<Prepared> + Send + 'static,
    ) {
        let Some(base) = self.base.clone() else {
            self.error(self.t(
                "请将 RERA21_CONFIG_DIR 设置为可写目录。",
                "Set RERA21_CONFIG_DIR to a writable folder.",
            ));
            return;
        };
        let progress = Arc::new(Progress::default());
        let worker = Arc::clone(&progress);
        let (tx, result) = mpsc::channel();
        let builder = std::thread::Builder::new().name("game-data".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        let task = builder.spawn(move || {
            let prepared = work(&base, &worker).map_err(|e| e.to_string());
            let _ = tx.send(prepared);
        });
        match task {
            Ok(_) => {
                self.job = Some(Job {
                    progress,
                    result,
                    intent,
                })
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    pub(crate) fn frame(&mut self, c: &mut Canvas) -> Option<Outcome> {
        if std::mem::take(&mut self.leave) {
            return Some(if self.return_roots.is_empty() {
                Outcome::Quit
            } else {
                Outcome::Return
            });
        }
        if self.tab == Tab::Mods
            && let Some(outcome) = self.poll_mods()
        {
            return Some(outcome);
        }
        self.poll_scan();
        if let Some(job) = &self.job {
            let intent = job.intent;
            let result = match job.result.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(_) => Some(Err("Asset check interrupted".into())),
            };
            if let Some(result) = result {
                self.job = None;
                self.pressed = None;
                match result {
                    Ok(_) if intent == Intent::Verify => {
                        self.update_slots();
                        self.status =
                            Some((self.t("校验通过。", "Verification passed.").into(), false))
                    }
                    Ok(done) => {
                        let base = self.base.as_ref().expect("job requires a storage folder");
                        match done.commit(base) {
                            Ok((profile, _, _)) if intent == Intent::Mount => {
                                match store::entries(base) {
                                    Ok(entries) => {
                                        self.entries = entries;
                                        self.tab = Tab::Storage;
                                        self.profile = profile;
                                        self.index = 0;
                                        self.update_slots();
                                        self.local.clear();
                                        self.url.clear();
                                        self.status = Some((self.t("已挂载。可继续添加资源，或选择版本启动。", "Mounted. Add another source or select a game to play.").into(), false));
                                    }
                                    Err(e) => self.error(e.to_string()),
                                }
                            }
                            Ok((profile, roots, lib)) => {
                                return Some(Outcome::Start(profile, roots, Box::new(lib)));
                            }
                            Err(e) => self.error(e.to_string()),
                        }
                    }
                    Err(error)
                        if self.discovery.active() && error.starts_with(store::MISSING_BASE) =>
                    {
                        self.mount_error(error);
                    }
                    Err(error) if self.discovery.active() => {
                        self.error(if self.zh {
                            if matches!(self.discovery, Discovery::Online(..)) {
                                "下载或校验失败。请重试，或返回选择本地文件。".to_owned()
                            } else {
                                "无法载入所选游戏文件，请确认文件完整或重新选择。".to_owned()
                            }
                        } else {
                            error
                        });
                    }
                    Err(error) => {
                        self.editing = self.tab == Tab::Web;
                        self.select_all = self.editing;
                        self.update_slots();
                        self.mount_error(error);
                    }
                }
            }
        }
        self.draw(c);
        None
    }
}
