//! A package is only staged while its metadata is being reviewed. Switching
//! the running session is a separate operation, after a complete mount succeeds.
#[cfg(test)]
mod tests;
mod view;

use super::{Action, Outcome, Page, Tab};
use crate::{
    config::Config,
    library::{Library, ProfileId},
    mods::{self, Entry, Prepared, Progress},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering::Relaxed, mpsc},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Import,
    Files,
    Folder,
    Back,
    Previous,
    Next,
    Row(usize),
    Field(Field),
    Profile(ProfileId),
    Link(bool),
    Install,
    InstallPlay,
    Play,
    Restore,
    Open,
    Remove,
    Confirm,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    Name,
    Version,
}

struct Review {
    package: Prepared,
    folder: Option<PathBuf>,
    focus: Option<Field>,
    select_all: bool,
}

impl Review {
    fn value(&mut self) -> Option<&mut String> {
        let entry = &mut self.package.entry;
        Some(match self.focus? {
            Field::Name => &mut entry.name,
            Field::Version => &mut entry.version,
        })
    }
}

#[derive(Default)]
enum Panel {
    #[default]
    List,
    Import,
    Review(Box<Review>),
    Confirm,
}

enum Ready {
    Review(Box<Review>),
    Install {
        package: Box<Prepared>,
        opened: Option<(Vec<PathBuf>, Box<Library>)>,
    },
    Launch(Outcome),
    Removed(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Import,
    Install,
    Mount,
    Restore,
    Remove,
}

struct Worker {
    stage: Stage,
    progress: Arc<Progress>,
    result: mpsc::Receiver<Result<Ready, String>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.progress.cancel.store(true, Relaxed);
    }
}

pub(super) struct Manager {
    original: ProfileId,
    pub(super) scripted: bool,
    entries: Vec<Entry>,
    active: Option<String>,
    failed: Option<(ProfileId, String)>,
    selected: usize,
    panel: Panel,
    drops: Vec<PathBuf>,
    worker: Option<Worker>,
}

impl Manager {
    pub(super) fn new(original: ProfileId) -> Self {
        Self {
            original,
            scripted: false,
            entries: Vec::new(),
            active: crate::mod_session::active(original),
            failed: None,
            selected: 0,
            panel: Panel::List,
            drops: Vec::new(),
            worker: None,
        }
    }

    fn selection(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    fn active(&self, entry: &Entry) -> bool {
        self.original == entry.profile && self.active.as_deref() == Some(&entry.digest)
    }

    fn failed(&self, entry: &Entry) -> bool {
        self.failed
            .as_ref()
            .is_some_and(|(profile, digest)| *profile == entry.profile && digest == &entry.digest)
    }

    fn duplicate(&self, entry: &Entry) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.profile == entry.profile && e.digest == entry.digest)
    }

    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn modal(&self) -> bool {
        self.busy() || !matches!(self.panel, Panel::List)
    }

    pub(super) fn queue_drop(&mut self, path: &Path) {
        if !self.busy() && matches!(self.panel, Panel::List | Panel::Import) {
            // The window host delivers a separate event per file in a drop.
            self.drops.push(path.to_owned());
        }
    }

    pub(super) fn text_area(&self) -> Option<super::Rect> {
        if !self.busy()
            && let Panel::Review(r) = &self.panel
        {
            return r.focus.map(Field::rect);
        }
        None
    }

    pub(super) fn input(&mut self, text: &str) -> bool {
        if self.busy() {
            return false;
        }
        let Panel::Review(r) = &mut self.panel else {
            return false;
        };
        let clear = std::mem::take(&mut r.select_all);
        let Some(value) = r.value() else { return false };
        if clear {
            value.clear();
        }
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if value.len() + ch.len_utf8() > 1024 {
                break;
            }
            value.push(ch);
        }
        true
    }
}

impl Page {
    pub(crate) fn new_assets(cfg: &Config, error: Option<String>) -> Self {
        let profile = ProfileId::parse(&cfg.profile).expect("validated game profile");
        let failed = error.is_some();
        let mut page = Self::new(profile, &cfg.roots, cfg.interactive(), error);
        page.mods.active = cfg.mod_id.clone();
        if failed {
            page.mods.failed = cfg.mod_id.clone().map(|id| (profile, id));
        }
        // Scripted imports require an explicit, separate settings directory.
        page.mods.scripted = cfg.manage_mods
            && cfg.offscreen
            && std::env::var_os("RERA21_CONFIG_DIR")
                .is_some_and(|path| Path::new(&path).is_absolute());
        page
    }

    pub(crate) fn new_mods(cfg: &Config, error: Option<String>) -> Self {
        let mut page = Self::new_assets(cfg, error);
        page.show_mods();
        page
    }

    pub(super) fn show_mods(&mut self) {
        self.tab = Tab::Mods;
        self.update_slots();
        self.editing = false;
        self.select_all = false;
        if let Some(base) = &self.base {
            match mods::entries(base) {
                Ok(entries) => {
                    self.mods.entries = entries;
                    self.mods.selected = self
                        .mods
                        .entries
                        .iter()
                        .position(|e| self.mods.active(e))
                        .unwrap_or(0);
                }
                Err(e) => self.error(e),
            }
        } else {
            self.error(self.t(
                "未找到配置目录。请设置 RERA21_CONFIG_DIR。",
                "Set RERA21_CONFIG_DIR to a writable folder.",
            ));
        }
    }

    pub(super) fn mod_key(&mut self, key: &str) {
        use Command::*;
        if self.mods.busy() {
            if key == "Escape" {
                self.mod_action(Back);
            }
            return;
        }
        if let Panel::Review(r) = &mut self.mods.panel {
            if key == "Tab" {
                r.focus = Some(match r.focus {
                    Some(self::Field::Name) => self::Field::Version,
                    _ => self::Field::Name,
                });
                r.select_all = true;
                return;
            }
            if r.focus.is_some() {
                match key {
                    "Ctrl+KeyA" => r.select_all = true,
                    "Backspace" | "Delete" => {
                        let clear = std::mem::take(&mut r.select_all);
                        if let Some(value) = r.value() {
                            if clear {
                                value.clear()
                            } else {
                                value.pop();
                            }
                        }
                    }
                    "Enter" | "NumpadEnter" | "Escape" => {
                        r.focus = None;
                        r.select_all = false;
                    }
                    _ => {}
                }
                return;
            }
        }
        if key == "Escape" {
            self.activate(if self.mods.modal() {
                Action::Mod(Back)
            } else {
                Action::Back
            });
        } else if !self.mods.modal() {
            self.activate(match key {
                "Tab" => Action::Tab(Tab::Local),
                "ArrowUp" | "ArrowLeft" => Action::Mod(Previous),
                "ArrowDown" | "ArrowRight" => Action::Mod(Next),
                "Enter" | "NumpadEnter" if self.mods.entries.is_empty() => Action::Mod(Import),
                "Enter" | "NumpadEnter" => Action::Mod(Play),
                _ => return,
            });
        }
    }

    pub(super) fn mod_action(&mut self, command: Command) {
        use Command::*;
        if command == Back {
            if self
                .mods
                .worker
                .as_ref()
                .is_some_and(|w| w.stage == Stage::Remove)
            {
                return;
            }
            self.mods.worker = None;
            self.mods.panel = Panel::List;
            self.mods.drops.clear();
            return;
        }
        if self.mods.busy() {
            return;
        }
        if matches!(command, Files | Folder | Open) && !self.interactive {
            return;
        }
        if let Panel::Review(r) = &mut self.mods.panel {
            r.focus = None;
            r.select_all = false;
        }
        match command {
            Import => self.mods.panel = Panel::Import,
            Files | Folder => self.pick_mod(command == Folder),
            Previous => self.mods.selected = self.mods.selected.saturating_sub(1),
            Next => {
                self.mods.selected =
                    (self.mods.selected + 1).min(self.mods.entries.len().saturating_sub(1))
            }
            Row(index) => self.mods.selected = index,
            Field(field) => {
                if let Panel::Review(r) = &mut self.mods.panel {
                    r.focus = Some(field);
                    r.select_all = true;
                }
            }
            Profile(profile) => {
                if let Panel::Review(r) = &mut self.mods.panel {
                    r.package.entry.profile = profile;
                }
            }
            Link(link) => {
                if let Panel::Review(r) = &self.mods.panel
                    && link == r.package.entry.managed()
                    && let Some(path) = r.folder.clone()
                {
                    self.stage_mod(vec![path], link);
                }
            }
            Install | InstallPlay => self.install_mod(command == InstallPlay),
            Play => {
                if let Some(entry) = self.mods.selection().cloned() {
                    self.mount_mod(Some(entry));
                }
            }
            Restore => self.mount_mod(None),
            Open => {
                if let Some(entry) = self.mods.selection()
                    && let Some(base) = &self.base
                    && let Err(e) = entry.path(base).and_then(open_folder)
                {
                    self.error(e);
                }
            }
            Remove => {
                if let Some(entry) = self.mods.selection() {
                    if self.mods.active(entry) {
                        self.error(self.t(
                            "请先恢复原版或启用其他 MOD。",
                            "Restore the base game or enable another mod first.",
                        ));
                    } else {
                        self.mods.panel = Panel::Confirm;
                    }
                }
            }
            Confirm if matches!(self.mods.panel, Panel::Confirm) => {
                if let Some(entry) = self.mods.selection().cloned() {
                    self.mod_worker(Stage::Remove, move |base, _| {
                        mods::remove(base, &entry).map(Ready::Removed)
                    });
                }
            }
            Confirm | Back => {}
        }
    }

    fn pick_mod(&mut self, folder: bool) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            let dialog = rfd::FileDialog::new();
            if folder {
                if let Some(path) = dialog.pick_folder() {
                    self.choose(&path);
                }
            } else if let Some(paths) = dialog.pick_files() {
                for path in paths {
                    self.choose(&path);
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        crate::host_hooks::open_file_picker(folder, false);
    }

    fn mod_worker(
        &mut self,
        stage: Stage,
        run: impl FnOnce(&Path, &Progress) -> Result<Ready, String> + Send + 'static,
    ) {
        let Some(base) = self.base.clone() else {
            self.error(self.t(
                "需要可写的配置目录。",
                "A writable settings folder is required.",
            ));
            return;
        };
        if !self.interactive && !self.mods.scripted {
            return;
        }
        let progress = Arc::<Progress>::default();
        let worker = Arc::clone(&progress);
        let (tx, result) = mpsc::channel();
        let builder = std::thread::Builder::new().name("mod-data".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        let task = builder.spawn(move || {
            let _ = tx.send(run(&base, &worker));
        });
        match task {
            Ok(_) => {
                self.mods.worker = Some(Worker {
                    stage,
                    progress,
                    result,
                })
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn stage_mod(&mut self, files: Vec<PathBuf>, link: bool) {
        self.status = None;
        let previous = match &self.mods.panel {
            Panel::Review(r) => Some(r.package.entry.clone()),
            _ => None,
        };
        let profile = self.profile;
        self.mod_worker(Stage::Import, move |base, progress| {
            let folder = (files.len() == 1 && files[0].is_dir()).then(|| files[0].clone());
            let mut package =
                mods::prepare(base, &files, link && folder.is_some(), profile, progress)?;
            if let Some(prev) = previous {
                package.entry.name = prev.name;
                package.entry.version = prev.version;
                package.entry.profile = prev.profile;
            }
            Ok(Ready::Review(Box::new(Review {
                package,
                folder,
                focus: None,
                select_all: false,
            })))
        });
    }

    fn install_mod(&mut self, play: bool) {
        if !self.interactive && !self.mods.scripted {
            return;
        }
        let Panel::Review(r) = &self.mods.panel else {
            return;
        };
        if r.package.entry.name.trim().is_empty() {
            self.error(self.t("请输入 MOD 名称。", "Enter a mod name."));
            return;
        }
        if let Some(index) = self.mods.duplicate(&r.package.entry) {
            self.mods.selected = index;
            self.mods.panel = Panel::List;
            self.error(self.t(
                "内容相同的 MOD 已安装。",
                "A mod with identical content is already installed.",
            ));
            return;
        }
        let roots = play.then(|| self.mod_roots(r.package.entry.profile));
        if roots.as_ref().is_some_and(Vec::is_empty) {
            self.error(self.t(
                "请先在「本地资源」中导入对应版本的基础游戏。",
                "Import the matching base game in Local files first.",
            ));
            return;
        }
        let Panel::Review(r) = std::mem::take(&mut self.mods.panel) else {
            return;
        };
        self.mod_worker(Stage::Install, move |base, progress| {
            let package = Box::new(r.package);
            package.verify(base, progress)?;
            let opened = if let Some(roots) = roots {
                let lib =
                    Library::open_with_mod(&roots, package.entry.profile.name(), &package.path)?;
                Some((roots, Box::new(lib)))
            } else {
                None
            };
            Ok(Ready::Install { package, opened })
        });
    }

    fn mod_roots(&self, profile: ProfileId) -> Vec<PathBuf> {
        if profile == self.mods.original && !self.return_roots.is_empty() {
            return self.return_roots.clone();
        }
        let Some(base) = &self.base else {
            return Vec::new();
        };
        super::store::saved_in(base, Some(profile.name()))
            .map(|(_, roots)| roots)
            .unwrap_or_default()
    }

    fn mount_mod(&mut self, entry: Option<Entry>) {
        let profile = entry.as_ref().map_or(self.mods.original, |e| e.profile);
        let roots = self.mod_roots(profile);
        if roots.is_empty() {
            self.error(self.t(
                "请先在「本地资源」中导入对应版本的基础游戏。",
                "Import the matching base game in Local files first.",
            ));
            return;
        }
        let stage = if entry.is_some() {
            Stage::Mount
        } else {
            Stage::Restore
        };
        self.mod_worker(stage, move |base, progress| {
            let lib = match &entry {
                Some(e) => {
                    let root = mods::verify(base, e, progress)?;
                    Library::open_with_mod(&roots, profile.name(), &root)?
                }
                None => Library::open(&roots, profile.name())?,
            };
            Ok(Ready::Launch(Outcome::PlayMod(
                profile,
                roots,
                entry.map(Box::new),
                Box::new(lib),
            )))
        });
    }

    pub(super) fn poll_mods(&mut self) -> Option<Outcome> {
        if !self.mods.drops.is_empty() && !self.mods.busy() {
            let files = std::mem::take(&mut self.mods.drops);
            self.stage_mod(files, true);
        }
        let worker = self.mods.worker.as_ref()?;
        let result = match worker.result.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(self
                .t("操作中断，请重试。", "Operation interrupted. Try again.")
                .into()),
        };
        let stage = worker.stage;
        let result = result.map_err(|error| {
            if stage == Stage::Mount {
                self.mods.failed = self.mods.selection().map(|e| (e.profile, e.digest.clone()));
            }
            if self.zh {
                let message = match stage {
                    Stage::Import => "无法导入，请检查 MOD 包。",
                    Stage::Install => "安装失败，请重新导入。",
                    Stage::Mount => "MOD 加载失败。",
                    Stage::Restore => "基础游戏加载失败，请检查资源目录。",
                    Stage::Remove => "无法移除，请检查文件权限。",
                };
                format!("{message} {error}")
            } else {
                error
            }
        });
        self.mods.worker = None;
        self.pressed = None;
        match result {
            Ok(Ready::Review(r)) => self.mods.panel = Panel::Review(r),
            Ok(Ready::Install { package, opened }) => {
                // Only this event handler can publish a verified package. Cancel
                // drops the receiver and the worker's staging directory together.
                let base = self.base.as_deref()?;
                match package.commit(base) {
                    Ok(entry) => {
                        if let Some((roots, library)) = opened {
                            return Some(Outcome::PlayMod(
                                entry.profile,
                                roots,
                                Some(Box::new(entry)),
                                library,
                            ));
                        }
                        self.mods.entries.insert(0, entry);
                        self.mods.selected = 0;
                        self.status = Some((
                            self.t(
                                "安装成功。当前游戏未切换。",
                                "Installed. Current game unchanged.",
                            )
                            .into(),
                            false,
                        ));
                    }
                    Err(e) => self.error(e),
                }
            }
            Ok(Ready::Launch(outcome)) => return Some(outcome),
            Ok(Ready::Removed(clean)) => {
                self.mods.panel = Panel::List;
                let removed = self.mods.entries.remove(self.mods.selected);
                if self.mods.failed(&removed) {
                    self.mods.failed = None;
                }
                self.mods.selected = self
                    .mods
                    .selected
                    .min(self.mods.entries.len().saturating_sub(1));
                if clean {
                    self.status = Some((self.t("已移除。", "Removed.").into(), false));
                } else {
                    self.error(self.t(
                        "已移除记录。副本异常，保留磁盘文件。",
                        "Registration removed. Unexpected files were kept on disk.",
                    ));
                }
            }
            Err(e) => {
                if matches!(self.mods.panel, Panel::Confirm) {
                    self.mods.panel = Panel::List;
                }
                self.error(e);
            }
        }
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn open_folder(path: PathBuf) -> Result<(), String> {
    if !path.is_absolute() || !mods::metadata(&path).is_ok_and(|m| m.is_dir()) {
        return Err("The folder is unavailable.".into());
    }
    #[cfg(target_os = "macos")]
    let app = "/usr/bin/open";
    #[cfg(target_os = "linux")]
    let app = "xdg-open";
    #[cfg(target_os = "windows")]
    let app = "explorer.exe";
    let mut command = std::process::Command::new(app);
    // Reveal folders rather than executing bundle contents.
    #[cfg(target_os = "macos")]
    command.arg("-R");
    let mut child = command.arg(path).spawn().map_err(|e| e.to_string())?;
    let builder = std::thread::Builder::new().name("reveal-folder".into());
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let builder = builder.stack_size(8 * 1024 * 1024);
    builder
        .spawn(move || {
            let _ = child.wait();
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) fn open_folder(_: PathBuf) -> Result<(), String> {
    Err("Open folder is unavailable on this platform.".into())
}
