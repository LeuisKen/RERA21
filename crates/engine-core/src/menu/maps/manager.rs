//! The library and its background work are presentation state only. A selected
//! file is validated and frozen into the local store before it enters a lobby.
mod view;
use super::super::{dialogs::Rect, setup};
use super::{Entry, Image, Library, ProfileId, parse_modes, preview_to_image};
use crate::map_store::{self as store, Item};
use std::path::Path;
#[cfg(any(test, not(target_arch = "wasm32")))]
use std::sync::mpsc::channel;
use std::sync::mpsc::{Receiver, TryRecvError};

#[cfg(target_arch = "wasm32")]
const MAP_STORE_UNAVAILABLE: &str = "瀏覽器版不支援桌面地圖匯入與匯出。";

pub(super) struct Installed {
    pub entry: Entry,
    pub dialog: Option<Vec<(String, String)>>,
}

impl Installed {
    pub fn read(profile: ProfileId, item: Item) -> Result<Self, String> {
        let bytes = store::read(profile, &item.name)?;
        let preview = rera21_assets::map::preview(&bytes).ok();
        let modes = preview
            .as_ref()
            .and_then(|p| p.game_mode.as_deref())
            .map_or_else(Vec::new, parse_modes);
        Ok(Self {
            entry: Entry {
                name: item.name,
                label: item.title,
                modes,
                players: item.players,
                preview: preview.and_then(|p| preview_to_image(&p, item.players)),
            },
            dialog: setup::map_dialog(&bytes),
        })
    }
}

pub(super) enum Change {
    Select(Box<Installed>),
    Removed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Library,
    Disk,
    Web,
}

enum Outcome {
    Rows(Vec<Item>),
    Update(Change),
    #[cfg(any(test, not(target_arch = "wasm32")))]
    Saved(String),
}

#[derive(Default, Debug, serde::Deserialize, serde::Serialize)]
struct Sources {
    #[serde(default)]
    folder: String,
    #[serde(default)]
    server: String,
}

impl Sources {
    fn filename(profile: ProfileId) -> String {
        format!("{}.map-sources.json", profile.name())
    }
    fn read(profile: ProfileId) -> Self {
        crate::settings::directory()
            .and_then(|dir| std::fs::read(dir.join(Self::filename(profile))).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }
    fn remember(profile: ProfileId, tab: Tab, source: String) {
        let Some(dir) = crate::settings::directory() else {
            return;
        };
        let mut sources = Self::read(profile);
        match tab {
            Tab::Disk => sources.folder = source,
            Tab::Web if !source.contains(['?', '#', '@']) => sources.server = source,
            _ => return,
        }
        let _ = crate::settings::write_json(&dir, &Self::filename(profile), &sources);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Focus {
    Source,
    Filter,
}

#[derive(Debug)]
pub(in crate::menu) struct Manager {
    profile: ProfileId,
    pub open: bool,
    tab: Tab,
    sources: Sources,
    focus: Option<Focus>,
    filter: String,
    matches: Vec<usize>,
    items: Vec<Item>,
    selected: usize,
    pub preview: Option<Image>,
    pending: Option<Receiver<Result<Outcome, String>>>,
    #[cfg(any(test, target_os = "ios", target_os = "android"))]
    selection: Option<Receiver<std::path::PathBuf>>,
    confirming: bool,
    pub notice: String,
}

impl Manager {
    pub fn new(profile: ProfileId) -> Self {
        Self {
            profile,
            open: false,
            tab: Tab::Library,
            sources: Sources::read(profile),
            focus: None,
            filter: String::new(),
            matches: Vec::new(),
            items: Vec::new(),
            selected: 0,
            preview: None,
            pending: None,
            #[cfg(any(test, target_os = "ios", target_os = "android"))]
            selection: None,
            confirming: false,
            notice: String::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn installed(&self) -> bool {
        self.current().is_some_and(Item::installed)
    }
    pub fn can_select(&self) -> bool {
        !self.busy() && !self.confirming && !self.matches.is_empty()
    }
    pub fn show(&mut self) {
        self.open = true;
        self.switch(Tab::Library);
    }

    pub fn close(&mut self) {
        // Dropping the receiving end prevents a late reply from changing a
        // subsequent browser session or the pick to which Cancel returns.
        self.pending = None;
        self.open = false;
        self.clear_results();
    }

    fn clear_results(&mut self) {
        #[cfg(any(test, target_os = "ios", target_os = "android"))]
        {
            self.selection = None;
        }
        self.confirming = false;
        self.focus = None;
        self.items.clear();
        self.matches.clear();
        self.filter.clear();
        self.selected = 0;
        self.preview = None;
        self.notice.clear();
    }

    fn switch(&mut self, tab: Tab) {
        self.clear_results();
        self.tab = tab;
        #[cfg(target_arch = "wasm32")]
        {
            self.notice = MAP_STORE_UNAVAILABLE.into();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if tab == Tab::Library {
            self.search();
        }
    }

    // Built-in maps come from the mounted library. The desktop map store
    // needs local directories and background workers unavailable in a browser.
    #[cfg(target_arch = "wasm32")]
    fn start(&mut self, _message: &str, _task: impl FnOnce(ProfileId) -> Result<Outcome, String>) {
        self.notice = MAP_STORE_UNAVAILABLE.into();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(
        &mut self,
        message: &str,
        task: impl FnOnce(ProfileId) -> Result<Outcome, String> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        let profile = self.profile;
        self.focus = None;
        let builder = std::thread::Builder::new().name("map-library".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        match builder.spawn(move || {
            let _ = tx.send(task(profile));
        }) {
            Ok(_) => {
                self.pending = Some(rx);
                self.notice = message.into();
            }
            Err(err) => self.notice = err.to_string(),
        }
    }

    fn source(&self) -> &str {
        match self.tab {
            Tab::Library => "",
            Tab::Disk => &self.sources.folder,
            Tab::Web => &self.sources.server,
        }
    }

    fn field(&mut self) -> &mut String {
        match self.tab {
            Tab::Web => &mut self.sources.server,
            _ => &mut self.sources.folder,
        }
    }

    fn search(&mut self) {
        let tab = self.tab;
        self.clear_results();
        let source = self.source().trim().to_string();
        if tab != Tab::Library && source.is_empty() {
            self.notice = "請先輸入目錄或地圖伺服器網址".into();
            self.focus = Some(Focus::Source);
            return;
        }
        self.start("正在讀取地圖列表…", move |profile| {
            let rows = match tab {
                Tab::Library => store::list(profile)?,
                Tab::Disk => store::scan(profile, Path::new(&source))?,
                #[cfg(not(target_arch = "wasm32"))]
                Tab::Web => store::remote(profile, &source)?,
                #[cfg(target_arch = "wasm32")]
                Tab::Web => return Err(MAP_STORE_UNAVAILABLE.into()),
            };
            if tab != Tab::Library {
                Sources::remember(profile, tab, source);
            }
            Ok(Outcome::Rows(rows))
        });
    }

    pub fn select(&mut self) {
        if !self.can_select() {
            return;
        }
        let item = self.items[self.matches[self.selected]].clone();
        self.start("正在讀取及檢查地圖…", move |profile| {
            let saved = store::import(profile, &item)?;
            let selected = Installed::read(profile, saved)?;
            Ok(Outcome::Update(Change::Select(Box::new(selected))))
        });
    }

    fn remove(&mut self, committed: &str, candidate: &str) {
        let Some(item) = self.current().filter(|row| row.installed()) else {
            return;
        };
        if item.name == committed || item.name == candidate {
            self.notice = "地圖正在使用中，請先選擇其他地圖。".into();
            return;
        }
        if !self.confirming {
            self.confirming = true;
            self.notice = "移至回收目錄？再次按下確認，Esc 取消。".into();
            return;
        }
        let name = item.name.clone();
        self.confirming = false;
        self.start("正在移除…", move |p| {
            store::remove(p, &name)?;
            Ok(Outcome::Update(Change::Removed(name)))
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub fn save(&mut self, _lib: &Library, _id: &str, _external: bool) {
        self.notice = MAP_STORE_UNAVAILABLE.into();
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn save(&mut self, lib: &Library, id: &str, external: bool) {
        if self.busy() || self.open {
            return;
        }
        let file = format!("{}.map", id.trim_end_matches(".rmg"));
        let target: Option<std::path::PathBuf> = if external {
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let picked = rfd::FileDialog::new()
                .set_file_name(&file)
                .add_filter("Map", &["map"])
                .save_file();
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            let picked = None;
            if picked.is_none() {
                return;
            }
            picked
        } else {
            None
        };
        let scene = match crate::scenario::generate(lib, id) {
            Ok(scene) => scene,
            Err(error) => {
                self.notice = error;
                return;
            }
        };
        self.start("正在封裝地形、礦藏與預覽…", move |p| {
            let label = file.trim_end_matches(".map");
            let bytes = crate::map_export::encode(
                &scene.map,
                &scene.preview,
                &scene.terrain,
                &scene.occupants,
                label,
            )?;
            if let Some(path) = target {
                let path = if path.extension().is_none() {
                    path.with_extension("map")
                } else {
                    path
                };
                crate::map_export::write_new(&path, &bytes)?;
                return Ok(Outcome::Saved(format!("已匯出  {}", path.display())));
            }
            let saved = store::install(p, &file, &bytes)?;
            Ok(Outcome::Saved(format!(
                "已存入「我的地圖」  {}",
                saved.title
            )))
        });
    }

    pub(super) fn poll(&mut self) -> Option<Change> {
        #[cfg(any(test, target_os = "ios", target_os = "android"))]
        if let Some(rx) = &self.selection {
            match rx.try_recv() {
                Ok(path) => {
                    self.tab = Tab::Disk;
                    self.sources.folder = path.to_string_lossy().into_owned();
                    self.search();
                }
                Err(TryRecvError::Disconnected) => self.selection = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("地圖工作未完成，請重試。".into()),
        };
        self.pending = None;
        match result {
            Ok(Outcome::Rows(rows)) => {
                self.items = rows;
                self.refilter(0);
                if self.matches.is_empty() {
                    self.notice = "沒有找到適用於此版本的遭遇戰地圖".into();
                }
            }
            #[cfg(any(test, not(target_arch = "wasm32")))]
            Ok(Outcome::Saved(message)) => self.notice = message,
            Err(message) => self.notice = message,
            Ok(Outcome::Update(change)) => {
                if let Change::Removed(name) = &change {
                    self.items.retain(|item| &item.name != name);
                    self.refilter(self.selected);
                    self.notice = "已移到地圖目錄的 Trash 資料夾".into();
                }
                return Some(change);
            }
        }
        None
    }

    fn current(&self) -> Option<&Item> {
        self.matches.get(self.selected).map(|&idx| &self.items[idx])
    }

    fn refilter(&mut self, chosen: usize) {
        self.matches.clear();
        let query = self.filter.trim().to_lowercase();
        self.matches
            .extend(self.items.iter().enumerate().filter_map(|(i, item)| {
                (query.is_empty()
                    || item.title.to_lowercase().contains(&query)
                    || item.name.to_lowercase().contains(&query))
                .then_some(i)
            }));
        self.jump(chosen);
    }

    fn jump(&mut self, idx: usize) {
        self.selected = idx.min(self.matches.len().saturating_sub(1));
        self.confirming = false;
        self.focus = None;
        self.notice.clear();
        self.preview = self.current().and_then(|item| {
            let p = item.preview()?;
            preview_to_image(&p, item.players)
        });
    }

    pub fn scroll(&mut self, delta: isize) {
        if self.busy() || self.matches.is_empty() {
            return;
        }
        let next = self
            .selected
            .saturating_add_signed(delta)
            .min(self.matches.len() - 1);
        if next != self.selected {
            self.jump(next);
        }
    }

    pub fn area(&self) -> Option<Rect> {
        if !self.open {
            return None;
        }
        Some(match self.focus? {
            Focus::Filter => view::FILTER,
            Focus::Source => view::FIELD,
        })
    }

    pub fn input(&mut self, text: &str) {
        let Some(focus) = self.focus else { return };
        let (value, limit) = match focus {
            Focus::Source => (self.field(), 4096),
            Focus::Filter => (&mut self.filter, 128),
        };
        for ch in text.chars().filter(|c| !c.is_control()) {
            if value.len() + ch.len_utf8() > limit {
                break;
            }
            value.push(ch);
        }
        match focus {
            Focus::Source => self.clear_results(),
            Focus::Filter => self.refilter(0),
        }
        self.focus = Some(focus);
    }

    pub fn key(&mut self, key: &str) {
        if key == "Escape" {
            if self.confirming || self.focus.is_some() {
                self.confirming = false;
                self.focus = None;
                self.notice.clear();
            } else {
                self.close();
            }
        } else if !self.busy() {
            match key {
                "Backspace" | "Ctrl+KeyA" if self.focus.is_some() => {
                    let text = if self.focus == Some(Focus::Filter) {
                        &mut self.filter
                    } else {
                        self.field()
                    };
                    if key == "Backspace" {
                        text.pop();
                    } else {
                        text.clear();
                    }
                    self.input("");
                }
                "Enter" | "NumpadEnter" if self.focus == Some(Focus::Source) => self.search(),
                "Enter" | "NumpadEnter" if self.focus == Some(Focus::Filter) => self.focus = None,
                "Enter" | "NumpadEnter" => self.select(),
                "ArrowUp" => self.scroll(-1),
                "ArrowDown" => self.scroll(1),
                "PageUp" => self.scroll(-(view::ROWS as isize)),
                "PageDown" => self.scroll(view::ROWS as isize),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_late_reply_cannot_replace_a_new_pick_or_reopen_the_manager() {
        let mut m = Manager::new(ProfileId::Ra2);
        m.open = true;
        let (tx, rx) = channel();
        m.pending = Some(rx);
        m.key("Escape");
        assert!(!m.open);
        assert!(tx.send(Ok(Outcome::Saved("old".into()))).is_err());
        assert!(m.poll().is_none());
        assert!(m.notice.is_empty());
    }
    #[test]
    fn picker_results_are_scoped_to_the_requesting_map_dialog() {
        let mut manager = Manager::new(ProfileId::Yuri);
        manager.open = true;
        let (tx, rx) = channel();
        manager.selection = Some(rx);
        manager.close();
        assert!(tx.send("old.map".into()).is_err());
        assert!(manager.poll().is_none());
        assert!(!manager.open);
        let (tx, rx) = channel();
        manager.open = true;
        manager.selection = Some(rx);
        manager.switch(Tab::Web);
        assert!(tx.send("stale.map".into()).is_err());
        assert_eq!(manager.tab, Tab::Web);
    }

    #[test]
    fn editing_a_different_server_clears_the_previous_results() {
        let mut m = Manager::new(ProfileId::Yuri);
        m.open = true;
        m.switch(Tab::Web);
        m.focus = Some(Focus::Source);
        m.input("https://test.invalid/res");
        m.notice = "old".into();
        m.key("Ctrl+KeyA");
        m.input("https://new.invalid");
        assert_eq!(m.source(), "https://new.invalid");
        assert!(m.notice.is_empty());
        assert!(!m.can_select());
        m.key("Escape");
        assert!(m.area().is_none());
        assert!(m.open);
    }
}
