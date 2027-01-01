//! Native local saves. Persist reproducible inputs and player view, never a
//! filtered world snapshot or pointers into a live session. Build and validate
//! an independent session before handing it to the normal battle startup path.
mod journal;
mod storage;

use super::{
    BattleResponse, BattleSession, Canvas, Config, Decor, Game, Library, LoadingScreen, MatchTime,
    Motion, Request, Setup, startup,
};
use crate::config::{max_faction_for_profile, seat_country_valid};
use crate::scenario::LoadedScenario;
use journal::Journal;
use rera21_match::battle::{MAX_MAP_AXIS, PlannedOrder};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
use std::thread::JoinHandle;
use storage::{Source, Store};
use web_time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveInfo {
    pub id: String,
    pub name: String,
    pub map: String,
    pub timestamp: u64,
    pub campaign: bool,
    pub tick: u32,
}

#[derive(Serialize, Deserialize)]
struct SaveContent {
    mod_id: String,
    library: [u8; 32],
}

// Rebuilding a skirmish replays deployment before the journal's first input.
const OPENING_REVISION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Header {
    #[serde(default)]
    opening_revision: u32,
    name: String,
    time_ms: u64,
    map: String,
    profile: String,
    faction: u8,
    campaign: bool,
    difficulty: crate::config::Difficulty,
    setup: Setup,
    tick: u32,
    speed: u32,
    assets: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content: Option<SaveContent>,
    /// Global variables the mission started from.
    mission_globals: u64,
}

impl Header {
    fn check_opening(&self) -> Result<(), String> {
        if !self.campaign && self.opening_revision != OPENING_REVISION {
            return Err(
                "遭遇战开局规则版本不兼容，无法继续此存档。 / Incompatible skirmish opening rules."
                    .into(),
            );
        }
        Ok(())
    }

    fn info(&self, id: &str) -> SaveInfo {
        SaveInfo {
            id: id.to_owned(),
            name: self.name.clone(),
            map: self.map.clone(),
            timestamp: self.time_ms / 1000,
            campaign: self.campaign,
            tick: self.tick,
        }
    }

    fn validate(&self, profile: &str) -> Result<(), String> {
        if self.name.trim().is_empty()
            || self.name.chars().any(char::is_control)
            || self.name.chars().count() > 128
        {
            return Err("请输入有效的存档名称。".into());
        }
        if self.setup.lan_humans != 0
            || self.profile != profile
            || self.faction > max_faction_for_profile(profile)
            || self
                .content
                .as_ref()
                .is_some_and(|c| !crate::mod_session::valid_id(&c.mod_id))
        {
            return Err("存档与当前游戏版本不符。".into());
        }
        // Campaigns retain the pre-mission lobby, independent of the mission map.
        let capacity = if self.campaign {
            self.setup.rows.len()
        } else {
            crate::scenario::generated_capacity(profile, &self.map)
                .unwrap_or(rera21_profiles::seats::CLASSIC_MAX_SEATS)
        };
        if self.map.trim().is_empty()
            || self.map.len() > 2048
            || self
                .map
                .split(['/', '\\'])
                .any(|s| matches!(s, "." | ".." | ""))
            || self.map.chars().any(char::is_control)
            || self.speed > crate::config::MAX_SPEED
            // Even a map entirely occupied by infantry has finite subcells.
            || self.setup.unit_count > 5 * (MAX_MAP_AXIS as u32).pow(2)
            || !crate::config::valid_rows(&self.setup.rows, profile, capacity)
        {
            return Err("存档中的场景设置无效。".into());
        }
        Ok(())
    }

    fn config(&self, host: &Config) -> Config {
        // Assets and automation options are always taken from the live host.
        let mut cfg = Config {
            map: self.map.clone(),
            faction: self.faction,
            faction_pinned: true,
            campaign: self.campaign,
            difficulty: self.difficulty,
            setup: self.setup.clone(),
            mission_globals: self.mission_globals,
            ..host.clone()
        };
        cfg.set_local_speed(self.speed);
        cfg
    }
}

#[derive(Serialize, Deserialize)]
struct View {
    elapsed: u64,
    paused: bool,
    camera: (i32, i32),
    script_camera: super::camera::CampaignCamera,
    bookmarks: [Option<(i32, i32)>; 4],
    follow: Option<u32>,
    groups: [Vec<u32>; 10],
    selected: Vec<u32>,
    inspected: Option<u32>,
    lines: Option<super::target_lines::SavedLines>,
    sidebar: crate::hud::SavedSidebar,
    #[serde(default)]
    attachments: crate::art::SavedAttachments,
    lobby_countries: Option<Vec<u8>>,
    lobby_faction: Option<u8>,
    lobby_seed: Option<u32>,
}

impl View {
    fn valid(&self, header: &Header) -> bool {
        let profile = &header.profile;
        self.lobby_faction
            .is_none_or(|id| id <= max_faction_for_profile(profile))
            && self.lobby_countries.as_ref().is_none_or(|countries| {
                countries.len() == header.setup.rows.len()
                    && countries
                        .iter()
                        .copied()
                        .all(|id| seat_country_valid(profile, id))
            })
            && self.elapsed / 60 <= u64::from(u32::MAX)
            && self.sidebar.valid()
    }
}

// On save borrow the two large fields. Only deserialization allocates new copies.
#[derive(Serialize, Deserialize)]
struct Body<M = Motion, J = Journal> {
    stamp: u64,
    state_crc: u32,
    view: View,
    motion: M,
    journal: J,
}

fn asset_crc(lib: &Library, cfg: &Config) -> Result<u32, String> {
    let mut crc = crc32fast::Hasher::new();
    for name in std::iter::once(cfg.map.trim())
        .chain(lib.rules_ini_names().iter().copied())
        .chain(lib.art_ini_names().iter().copied())
    {
        let data = if crate::scenario::generated::parse(name).is_none() && lib.has(name) {
            lib.read(name)?
        } else {
            Vec::new()
        };
        crc.update(name.as_bytes());
        crc.update(&(data.len() as u64).to_le_bytes());
        crc.update(&data);
    }
    Ok(crc.finalize())
}

fn state_crc(state: &BattleResponse) -> Result<u32, String> {
    serde_json::to_vec(state)
        .map(|bytes| crc32fast::hash(&bytes))
        .map_err(|e| e.to_string())
}

#[derive(Default)]
pub(super) struct Saves {
    journal: Journal,
    assets: Option<u32>,
    load: Option<Box<Pending>>,
}

#[derive(Default)]
struct Progress {
    percent: AtomicU8,
    cancelled: AtomicBool,
}

struct Pending {
    progress: Arc<Progress>,
    worker: Option<JoinHandle<Result<Box<Restored>, String>>>,
    screen: LoadingScreen,
    shown: bool,
    ready: Option<Box<Restored>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
    }
}

// No graphics-bound resources cross the thread boundary. Only data from the
// host's own library is interpreted as a scenario, never embedded asset paths.
struct Restored {
    cfg: Config,
    lib: Library,
    scenario: Box<LoadedScenario>,
    decor: Box<Decor>,
    body: Body,
}

impl Saves {
    pub(super) fn new(lib: &Library, cfg: &Config) -> Self {
        Self {
            assets: asset_crc(lib, cfg).ok(),
            ..Self::default()
        }
    }

    #[inline]
    pub(super) fn record(
        &mut self,
        tick: u32,
        input: &Request,
        campaign: bool,
        session: &BattleSession,
    ) {
        self.journal.record(tick, input, campaign, session);
    }

    #[inline]
    pub(super) fn checkpoint(&mut self, from: u32, to: u32, session: &BattleSession) {
        self.journal.checkpoint(from, to, session);
    }

    pub(super) fn record_plan(&mut self, tick: u32, steps: &[PlannedOrder]) {
        self.journal.plan(tick, steps);
    }

    pub(super) fn record_cheer(&mut self, tick: u32) {
        self.journal.cheer(tick);
    }

    pub(super) fn progress(&self) -> Option<u8> {
        self.load
            .as_ref()
            .map(|p| p.progress.percent.load(Ordering::Relaxed))
    }

    pub(super) fn loading(&self) -> bool {
        self.load.is_some()
    }

    pub(super) fn cancel_load(&self) {
        if let Some(p) = &self.load {
            p.progress.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

fn rebuild(source: Source, mut cfg: Config, progress: &Progress) -> Result<Box<Restored>, String> {
    let update = |value| {
        if progress.cancelled.load(Ordering::Relaxed) {
            return Err(String::from("已取消读取存档。"));
        }
        progress.percent.store(value, Ordering::Relaxed);
        Ok(())
    };
    update(2)?;
    let (header, mut body) = source.decode()?;
    update(8)?;
    let mut lib = crate::mod_session::mount(&cfg)?;
    if let Some(expected) = header.content.as_ref()
        && lib.content_digest()? != expected.library
    {
        return Err("存档资源已变化 / Game content changed".into());
    }
    startup::mount_side(&mut lib, cfg.faction)?;
    if asset_crc(&lib, &cfg)? != header.assets {
        return Err("地图或游戏规则已改变，无法恢复此存档。".into());
    }
    update(16)?;
    let mut scenario = Box::new(startup::load_scenario(&mut lib, &mut cfg)?);
    let mut decor = Box::new(startup::load_decor(&lib, &cfg, &scenario));
    update(24)?;
    let session = &mut scenario.session;
    scenario.state = journal::restore(&mut body, header.tick, session, &mut decor, |tick| {
        let ratio = u64::from(tick) * 70 / u64::from(header.tick.max(1));
        update(24 + ratio as u8)
    })?;
    update(95)?;
    Ok(Box::new(Restored {
        cfg,
        lib,
        scenario,
        decor,
        body,
    }))
}

impl Game {
    pub(crate) fn list_saves(&self) -> Result<Vec<SaveInfo>, String> {
        Store::for_session(&self.cfg)?.list()
    }

    pub(crate) fn delete_save(&self, id: &str) -> Result<(), String> {
        if self.is_loading() {
            return Err("正在读取存档。".into());
        }
        Store::for_session(&self.cfg)?.delete(id)
    }

    pub(crate) fn save_game(&mut self, name: &str, replace: Option<&str>) -> Result<(), String> {
        if self.cfg.setup.lan_humans != 0 {
            return Err("Single-player saves are unavailable in LAN games.".into());
        }
        self.save_to(&Store::for_session(&self.cfg)?, name, replace)
    }

    fn save_to(&mut self, store: &Store, name: &str, replace: Option<&str>) -> Result<(), String> {
        if self.is_loading()
            || self.closing()
            || !matches!(self.state, Some(BattleResponse::State { winner: None, .. }))
        {
            return Err("当前战局无法保存。".into());
        }
        let session = self.session.as_ref().ok_or("没有进行中的战局。")?;
        let header = Header {
            opening_revision: OPENING_REVISION,
            name: name.trim().to_owned(),
            time_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            map: self.cfg.map.clone(),
            profile: self.cfg.profile.clone(),
            faction: self.cfg.faction,
            campaign: self.cfg.campaign,
            difficulty: self.cfg.difficulty,
            setup: self.cfg.setup.clone(),
            tick: self.tick(),
            speed: self.clock.speed(),
            content: match &self.cfg.mod_id {
                Some(id) => Some(SaveContent {
                    mod_id: id.clone(),
                    library: self.lib.content_digest()?,
                }),
                None => None,
            },
            assets: self.saves.assets.ok_or("无法确认本局所用的地图和规则。")?,
            mission_globals: self.cfg.mission_globals,
        };
        let view = View {
            elapsed: self.match_time.saved_quanta(self.hud.ui_now()),
            paused: if self.hud.menu {
                self.pause_held
            } else {
                self.hud.paused
            },
            camera: self.cam,
            script_camera: self.script_cam,
            bookmarks: self.nav.views,
            follow: self.nav.follow,
            groups: self.input.groups.clone(),
            selected: self.input.selected.clone(),
            inspected: self.input.inspected,
            lines: self.target_lines.saved(header.tick),
            sidebar: self.hud.saved_sidebar(),
            attachments: self
                .art
                .as_ref()
                .map(|art| art.attachments.saved())
                .unwrap_or_default(),
            lobby_countries: self.lobby_countries.clone(),
            lobby_faction: self.lobby_faction,
            lobby_seed: self.lobby_seed.flatten(),
        };
        let body = Body {
            stamp: session.save_stamp().ok_or("战局尚未开始。")?,
            state_crc: state_crc(&session.saved_state())?,
            view,
            motion: &self.motion,
            journal: &self.saves.journal,
        };
        store.write(&header, &body, replace)?;
        Ok(())
    }

    pub(crate) fn load_game(&mut self, id: &str) -> Result<(), String> {
        if self.cfg.setup.lan_humans != 0 {
            return Err("Single-player saves are unavailable in LAN games.".into());
        }
        if self.is_loading() {
            return Err("已经在读取存档。".into());
        }
        let source = Store::for_session(&self.cfg)?.read(id)?;
        self.start_restore(source)
    }

    fn start_restore(&mut self, source: Source) -> Result<(), String> {
        if source.header.content.as_ref().map(|c| c.mod_id.as_str()) != self.cfg.mod_id.as_deref() {
            return Err("存档使用了不同的 MOD / This save uses a different MOD".into());
        }
        source.header.check_opening()?;
        let cfg = source.header.config(&self.cfg);
        let screen = LoadingScreen::from_save(&self.lib, &cfg);
        let progress = Arc::new(Progress::default());
        let worker_progress = Arc::clone(&progress);
        let worker = std::thread::Builder::new()
            .name("restore".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || rebuild(source, cfg, &worker_progress))
            .map_err(|e| e.to_string())?;
        self.saves.load = Some(Box::new(Pending {
            screen,
            progress,
            worker: Some(worker),
            ready: None,
            shown: false,
        }));
        self.leave_canvas();
        self.sync_match_time();
        Ok(())
    }

    pub(super) fn frame_save_load(&mut self, canvas: &mut Canvas) {
        let Some(pending) = self.saves.load.as_mut() else {
            return;
        };
        let cancelled = pending.progress.cancelled.load(Ordering::Relaxed);
        if let Some(ready) = pending.ready.take() {
            self.saves.load = None;
            if !cancelled {
                self.accept_restored(*ready);
            }
            return;
        }
        pending
            .screen
            .draw(canvas, pending.progress.percent.load(Ordering::Relaxed));
        let Some(worker) = pending.worker.as_ref() else {
            return;
        };
        // Frame-indexed captures need a stable loading boundary. Interactive
        // windows must keep pumping their event loop while the worker runs.
        if !pending.shown || (!self.cfg.offscreen && !worker.is_finished()) {
            pending.shown = true;
            return;
        }
        let result = pending
            .worker
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|_| Err("读取存档失败。".into()));
        if cancelled {
            self.saves.load = None;
            return;
        }
        match result {
            Ok(ready) => {
                pending.ready = Some(ready);
                pending.progress.percent.store(100, Ordering::Relaxed);
                pending.screen.draw(canvas, 100);
            }
            Err(err) => {
                self.saves.load = None;
                self.show_load_error(err);
            }
        }
    }

    fn accept_restored(&mut self, mut restored: Restored) {
        // The restored mount may point at relocated files. Reopen the audio
        // regions along with the other resources instead of retaining old paths.
        self.audio = crate::audio::Audio::open(
            &mut restored.lib,
            &restored.cfg.profile,
            restored.cfg.offscreen,
        );
        let Restored {
            cfg,
            lib,
            scenario,
            decor,
            body,
        } = restored;
        let mut parts = startup::assemble(&lib, &cfg, scenario, decor);
        let ui_now = self.hud.ui_now();
        self.menu = None;
        self.lib = lib;
        self.enter_loaded_match(cfg);
        self.results = None;
        parts.home = None;
        parts.motion = body.motion;
        self.deliver_parts(parts);
        let view = body.view;
        if let Some(art) = self.art.as_mut() {
            art.attachments.restore(view.attachments);
        }
        self.saves.journal = body.journal;
        self.lobby_countries = view.lobby_countries;
        self.lobby_faction = view.lobby_faction;
        self.lobby_seed = (!self.cfg.campaign).then_some(view.lobby_seed);
        self.nav.views = view.bookmarks;
        self.nav.follow = view.follow;
        if let Some(lines) = view.lines {
            self.target_lines = lines.into_lines();
        }
        self.input.groups = view.groups;
        self.input.selected = view.selected;
        self.input.inspected = view.inspected;
        if let Some(BattleResponse::State { units, cargo, .. }) = &self.state {
            self.input.sync_live_selection(units, cargo.as_deref());
        }
        self.set_camera(view.camera);
        self.script_cam = view.script_camera;
        self.hud.paused = view.paused;
        self.hud.restore_sidebar(view.sidebar, ui_now);
        self.match_time = MatchTime::restored(view.elapsed);
    }
}
