//! Staged battle startup shared by menu loading and `--direct` sync start.
//!
//! Menu path shows a loading screen and advances one real stage at a time under
//! a 15Hz UI progress gate. Direct path calls the same stage helpers inline.

use crate::art::Art;
use crate::config::Config;
use crate::decor::Decor;
use crate::fog::Fog;
use crate::hud::Hud;
use crate::input::Input;
use crate::library::Library;
use crate::menu::loading::LoadingScreen;
use crate::motion::Motion;
use crate::scenario::{self, ClientRules, LoadedScenario};
use crate::terrain::Terrain;
use rera21_assets::ini::Ini;
use rera21_match::battle::{BattleResponse, BattleSession};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
use std::thread::JoinHandle;
use web_time::{Duration, Instant};

/// Worker stack size matching Windows link stack and save restore thread (8 MB).
/// iOS main threads default to 1 MB, which overflows during battle startup.
pub(super) const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Skirmish first paint; campaign starts at 3 (verified loading API).
pub(super) fn initial_percent(campaign: bool) -> u8 {
    if campaign { 3 } else { 0 }
}

/// After side chrome mount (`Library::select_side`). Aligned with loader ~30.
pub(super) const PCT_MOUNT: u8 = 30;
/// After `scenario::load` / game create checkpoint (~45).
pub(super) const PCT_SCENARIO: u8 = 45;
/// After map decor (~60 mid-prep checkpoint).
pub(super) const PCT_DECOR: u8 = 60;
/// After Art + HUD assembly (~95 pre-enter checkpoint).
pub(super) const PCT_ART: u8 = 95;
/// Must be painted before battlefield delivery.
pub(super) const PCT_DONE: u8 = 100;

/// Minimum gap between loading UI progress updates (15Hz).
pub(super) const UI_PROGRESS_GAP: Duration = Duration::from_millis(1000 / 15);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    /// First frame: paint initial percent only.
    ShowStart,
    Mount,
    Scenario,
    #[cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
    Decor,
    ArtHud,
    /// Paint 100% this frame; deliver on the next.
    ShowDone,
    Deliver,
}

/// Everything a battle starts with (large components boxed to stay off the 1 MB iOS stack).
pub(super) struct Parts {
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub lan_digest: Option<[u8; 32]>,
    /// Waypoint that the first view of a mission is centered on.
    pub home: Option<u32>,
    pub land: Box<Terrain>,
    pub session: Box<BattleSession>,
    pub state: BattleResponse,
    pub decor: Box<Decor>,
    pub art: Box<Art>,
    pub fog: Fog,
    pub motion: Motion,
    pub input: Input,
    pub hud: Hud,
    pub bar: crate::bottom::Bar,
}

#[derive(Default)]
struct Progress {
    percent: AtomicU8,
    cancelled: AtomicBool,
}

struct WorkerResult {
    lib: Library,
    cfg: Config,
    outcome: Result<(Box<LoadedScenario>, Box<Decor>), String>,
}

/// In-progress menu→battle load (menu kept until [`Step::Deliver`]).
pub(super) struct Startup {
    pub screen: LoadingScreen,
    pub percent: u8,
    pub step: Step,
    last_ui: Option<Instant>,
    progress: Arc<Progress>,
    worker: Option<JoinHandle<WorkerResult>>,
    // Results of the finished stages. Each waits for the stage that uses it.
    scenario: Option<Box<LoadedScenario>>,
    decor: Option<Box<Decor>>,
    parts: Option<Box<Parts>>,
}

impl Drop for Startup {
    fn drop(&mut self) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Startup {
    pub(super) fn begin(screen: LoadingScreen, campaign: bool) -> Box<Self> {
        Box::new(Self {
            screen,
            percent: initial_percent(campaign),
            step: Step::ShowStart,
            last_ui: None,
            progress: Arc::new(Progress::default()),
            worker: None,
            scenario: None,
            decor: None,
            parts: None,
        })
    }

    pub(super) fn abort_into(mut self, lib: &mut Library) {
        self.progress.cancelled.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take()
            && let Ok(res) = worker.join()
        {
            *lib = res.lib;
        }
    }

    pub(super) fn draw(&self, c: &mut crate::canvas::Canvas) {
        self.screen.draw(c, self.percent);
    }

    /// Raise displayed percent; never decreases.
    pub(super) fn bump(&mut self, next: u8) {
        self.percent = bump_percent(self.percent, next);
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn opening(&self) -> Result<([u8; 32], u64), String> {
        let parts = self.parts.as_ref().ok_or("Missing LAN battle")?;
        let hash = parts.lan_digest.ok_or("Missing LAN scenario digest")?;
        let stamp = parts.session.sync_stamp().ok_or("Invalid opening")?;
        Ok((hash, stamp))
    }

    /// Finish async assembly into owned battle parts.
    pub(super) fn into_parts(mut self) -> Result<Box<Parts>, String> {
        self.parts
            .take()
            .ok_or_else(|| "startup missing battle".to_string())
    }
}

/// True when a loading UI progress update / stage start may run.
pub(super) fn ui_progress_ready(last: &mut Option<Instant>, now: Instant) -> bool {
    match *last {
        None => {
            *last = Some(now);
            true
        }
        Some(prev) if now.duration_since(prev) >= UI_PROGRESS_GAP => {
            *last = Some(now);
            true
        }
        _ => false,
    }
}

pub(super) fn bump_percent(current: u8, next: u8) -> u8 {
    current.max(next).min(100)
}

/// Side resource mount used by both sync and staged paths.
pub(super) fn mount_side(lib: &mut Library, faction: u8) -> Result<(), String> {
    lib.select_side(faction)
}

/// Scenario / session load (includes campaign initial facings; skirmish empty).
pub(super) fn load_scenario(lib: &mut Library, cfg: &mut Config) -> Result<LoadedScenario, String> {
    let mut scene = scenario::load(lib, cfg)?;
    if cfg.setup.lan_humans != 0 {
        let setup = &mut cfg.setup;
        let local = setup.lan_local;
        if local >= setup.rows.len()
            || !scene
                .session
                .set_local_human(crate::config::Setup::side_for_row(local))
        {
            return Err("Missing local LAN house".into());
        }
        scene.state = scene
            .session
            .dispatch(rera21_match::battle::Request::State {});
        // Only the presentation roster is projected. Resolve palette conflicts
        // in canonical order before swapping the two visible house labels.
        let colors = setup.resolved_colors();
        for (i, s) in setup.rows.iter_mut().enumerate() {
            if let Some(c) = colors[crate::config::Setup::side_for_row(i) as usize] {
                s.color = c;
            }
        }
        setup.rows.swap(0, local);
        if local < setup.lan_names.len() {
            setup.lan_names.swap(0, local);
        }
        cfg.faction = crate::config::faction_for_country(setup.rows[0].country);
        mount_side(lib, cfg.faction)?;
    }
    Ok(scene)
}

/// Map decor overlays.
pub(super) fn load_decor(lib: &Library, cfg: &Config, scenario: &LoadedScenario) -> Decor {
    let LoadedScenario {
        land, session, map, ..
    } = scenario;
    Decor::load_with_session(lib, &cfg.profile, land, map, Some(session))
}

/// Art, map lighting, fog, motion, HUD, and bottom bar for a loaded scenario.
pub(super) fn assemble(
    lib: &Library,
    cfg: &Config,
    scenario: Box<LoadedScenario>,
    decor: Box<Decor>,
) -> Box<Parts> {
    let LoadedScenario {
        lan_digest,
        land,
        session,
        state,
        map,
        client,
        facings,
    } = *scenario;
    let ClientRules {
        hud: hud_rules,
        front_types,
    } = client;
    let mut art = Box::new(Art::new(
        lib,
        &cfg.profile,
        &land.map.theater,
        hud_rules.clone(),
    ));
    art.pips.apply_passenger_map(&map);
    art.configure_particle_detail(&map);
    if let BattleResponse::State { units, tick, .. } = &state {
        art.update_damage_sparks(units, *tick);
    }
    if cfg.frames.is_some() {
        art.enable_effect_report();
    }
    art.set_player_color(cfg.setup.rows[0].color);
    // Cached voxel rasters use neutral light. The live scene applies the map once.
    let mut motion = Motion::with_initial_facings(facings);
    motion.update_with_session(&state, &session);
    let mut input = Input::default();
    input.front_types = front_types;
    let mut hud = Hud::default();
    // Sidebar chrome / cameo sort follow the opening local faction (same as mount_side).
    hud.set_side(cfg.faction);
    hud.load_assets(lib, hud_rules);
    hud.configure_panel(lib, cfg, land.scenario_title.as_deref());
    if cfg.campaign {
        if let Some(ink) = art.bind_campaign_colors(&map, &session) {
            hud.set_campaign_ink(ink);
        }
    } else {
        let colors = cfg.setup.resolved_colors();
        art.set_seat_colors(colors);
        hud.set_seat_colors(colors);
        input.set_skirmish(&cfg.setup);
    }
    Box::new(Parts {
        lan_digest,
        home: home_waypoint(cfg.campaign, &map),
        land: Box::new(land),
        session: Box::new(session),
        state,
        decor,
        art,
        fog: Fog::new(lib),
        motion,
        input,
        hud,
        bar: crate::bottom::Bar::new(lib),
    })
}

/// A scenario can start away from the construction yard. Multiplayer maps
/// share the waypoint table, but their view belongs to the local seat.
fn home_waypoint(campaign: bool, map: &Ini) -> Option<u32> {
    if !campaign {
        return None;
    }
    match map.get("Basic", "HomeCell") {
        Some(value) => value.trim().parse().ok(),
        None => Some(98),
    }
}

fn spawn_heavy_stages(
    mut lib: Library,
    mut cfg: Config,
    progress: Arc<Progress>,
) -> Result<JoinHandle<WorkerResult>, String> {
    std::thread::Builder::new()
        .name("battle-startup".into())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let outcome = (|| {
                if progress.cancelled.load(Ordering::Relaxed) {
                    return Err("Battle startup cancelled.".to_string());
                }
                mount_side(&mut lib, cfg.faction)?;
                progress.percent.store(PCT_MOUNT, Ordering::Relaxed);
                if progress.cancelled.load(Ordering::Relaxed) {
                    return Err("Battle startup cancelled.".to_string());
                }
                let scenario = Box::new(load_scenario(&mut lib, &mut cfg)?);
                progress.percent.store(PCT_SCENARIO, Ordering::Relaxed);
                if progress.cancelled.load(Ordering::Relaxed) {
                    return Err("Battle startup cancelled.".to_string());
                }
                let decor = Box::new(load_decor(&lib, &cfg, &scenario));
                progress.percent.store(PCT_DECOR, Ordering::Relaxed);
                Ok((scenario, decor))
            })();
            WorkerResult { lib, cfg, outcome }
        })
        .map_err(|e| e.to_string())
}

/// Run every stage synchronously (`--direct`). On mobile, execute heavy init on an 8 MB worker stack.
pub(super) fn prepare_sync(lib: &mut Library, cfg: &mut Config) -> Result<Box<Parts>, String> {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        let profile = lib.profile();
        let owned_lib = std::mem::replace(lib, Library::empty(profile));
        let owned_cfg = cfg.clone();
        let progress = Arc::new(Progress::default());
        let worker = spawn_heavy_stages(owned_lib, owned_cfg, progress)?;
        let res = worker
            .join()
            .map_err(|_| "battle startup worker panicked".to_string())?;
        *lib = res.lib;
        *cfg = res.cfg;
        let (scenario, decor) = res.outcome?;
        return Ok(assemble(lib, cfg, scenario, decor));
    }
    mount_side(lib, cfg.faction)?;
    let scenario = Box::new(load_scenario(lib, cfg)?);
    let decor = Box::new(load_decor(lib, cfg, &scenario));
    Ok(assemble(lib, cfg, scenario, decor))
}

/// Advance one staged step when the 15Hz gate allows (or on first paint).
///
/// Returns `Ok(true)` when the caller should deliver on the next opportunity
/// (`step` is already [`Step::Deliver`] and 100% has been shown).
pub(super) fn advance(
    startup: &mut Startup,
    lib: &mut Library,
    cfg: &mut Config,
    now: Instant,
) -> Result<bool, String> {
    // On iOS, poll the active 8 MB worker thread without blocking UI.
    if startup.step == Step::Scenario && startup.worker.is_some() {
        let pct = startup.progress.percent.load(Ordering::Relaxed);
        if pct > startup.percent {
            startup.bump(pct);
        }
        let Some(worker) = startup.worker.as_ref() else {
            return Err("startup missing worker".to_string());
        };
        if !cfg.offscreen && !worker.is_finished() {
            return Ok(false);
        }
        let res = startup
            .worker
            .take()
            .expect("checked worker above")
            .join()
            .map_err(|_| "battle startup worker panicked".to_string())?;
        *lib = res.lib;
        *cfg = res.cfg;
        let (scenario, decor) = res.outcome?;
        startup.scenario = Some(scenario);
        startup.decor = Some(decor);
        startup.bump(PCT_DECOR);
        startup.step = Step::ArtHud;
        return Ok(false);
    }

    // First frame always advances past ShowStart after paint; later stages use 15Hz.
    let allow = match startup.step {
        Step::ShowStart => {
            let _ = ui_progress_ready(&mut startup.last_ui, now);
            true
        }
        Step::Deliver => true,
        _ => ui_progress_ready(&mut startup.last_ui, now),
    };
    if !allow {
        return Ok(false);
    }

    match startup.step {
        Step::ShowStart => {
            startup.step = Step::Mount;
            Ok(false)
        }
        Step::Mount => {
            if cfg!(any(target_os = "ios", target_os = "android")) && !cfg.offscreen {
                let profile = lib.profile();
                let owned_lib = std::mem::replace(lib, Library::empty(profile));
                let owned_cfg = cfg.clone();
                let progress = Arc::clone(&startup.progress);
                startup.worker = Some(spawn_heavy_stages(owned_lib, owned_cfg, progress)?);
            } else {
                mount_side(lib, cfg.faction)?;
                startup.bump(PCT_MOUNT);
            }
            startup.step = Step::Scenario;
            Ok(false)
        }
        Step::Scenario => {
            startup.scenario = Some(Box::new(load_scenario(lib, cfg)?));
            startup.bump(PCT_SCENARIO);
            startup.step = Step::Decor;
            Ok(false)
        }
        Step::Decor => {
            let scenario = startup
                .scenario
                .as_ref()
                .ok_or("startup decor without scenario")?;
            startup.decor = Some(Box::new(load_decor(lib, cfg, scenario)));
            startup.bump(PCT_DECOR);
            startup.step = Step::ArtHud;
            Ok(false)
        }
        Step::ArtHud => {
            let scenario = startup
                .scenario
                .take()
                .ok_or("startup art without scenario")?;
            let decor = startup.decor.take().ok_or("startup art without decor")?;
            startup.parts = Some(assemble(lib, cfg, scenario, decor));
            startup.bump(PCT_ART);
            startup.step = Step::ShowDone;
            Ok(false)
        }
        Step::ShowDone => {
            startup.bump(PCT_DONE);
            startup.step = Step::Deliver;
            Ok(false)
        }
        Step::Deliver => Ok(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn campaign_home_references_a_waypoint_and_skirmish_uses_its_seat() {
        let ini = Ini::parse(b"[Basic]\nHomeCell=15\n").unwrap();
        assert_eq!(home_waypoint(true, &ini), Some(15));
        assert_eq!(home_waypoint(false, &ini), None);
        assert_eq!(home_waypoint(true, &Ini::default()), Some(98));
    }

    #[test]
    fn initial_percent_skirmish_zero_campaign_three() {
        assert_eq!(initial_percent(false), 0);
        assert_eq!(initial_percent(true), 3);
    }

    #[test]
    fn stage_percents_are_monotonic_through_done() {
        let chain = [
            initial_percent(false),
            PCT_MOUNT,
            PCT_SCENARIO,
            PCT_DECOR,
            PCT_ART,
            PCT_DONE,
        ];
        for w in chain.windows(2) {
            assert!(w[0] < w[1], "{} then {}", w[0], w[1]);
        }
        let campaign = [
            initial_percent(true),
            PCT_MOUNT,
            PCT_SCENARIO,
            PCT_DECOR,
            PCT_ART,
            PCT_DONE,
        ];
        for w in campaign.windows(2) {
            assert!(w[0] < w[1], "{} then {}", w[0], w[1]);
        }
    }

    #[test]
    fn bump_percent_never_decreases_and_caps() {
        assert_eq!(bump_percent(45, 30), 45);
        assert_eq!(bump_percent(45, 60), 60);
        assert_eq!(bump_percent(95, 200), 100);
    }

    #[test]
    fn ui_progress_ready_gates_at_fifteen_hz() {
        let t0 = Instant::now();
        let mut last = None;
        assert!(ui_progress_ready(&mut last, t0));
        assert!(!ui_progress_ready(
            &mut last,
            t0 + Duration::from_millis(10)
        ));
        assert!(ui_progress_ready(
            &mut last,
            t0 + UI_PROGRESS_GAP + Duration::from_millis(1)
        ));
    }

    #[test]
    fn show_start_differs_from_deliver() {
        assert_ne!(Step::ShowStart, Step::Deliver);
        assert_ne!(Step::ShowDone, Step::Deliver);
    }

    #[test]
    fn worker_stack_is_eight_megabytes() {
        assert_eq!(WORKER_STACK_BYTES, 8 * 1024 * 1024);
    }

    #[test]
    fn sidebar_reports_opening_faction() {
        let mut hud = Hud::default();
        for (faction, expected) in [(0, 0), (1, 1), (2, 2), (99, 0)] {
            hud.set_side(faction);
            assert_eq!(hud.report_controls()["side"], expected);
        }
    }
}
