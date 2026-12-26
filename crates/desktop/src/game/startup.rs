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
use std::time::{Duration, Instant};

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
    Decor,
    ArtHud,
    /// Paint 100% this frame; deliver on the next.
    ShowDone,
    Deliver,
}

/// Everything a battle starts with.
pub(super) struct Parts {
    /// Waypoint that the first view of a mission is centered on.
    pub home: Option<u32>,
    pub land: Terrain,
    pub session: BattleSession,
    pub state: BattleResponse,
    pub decor: Decor,
    pub art: Art,
    pub fog: Fog,
    pub motion: Motion,
    pub input: Input,
    pub hud: Hud,
    pub bar: crate::bottom::Bar,
}

/// In-progress menu→battle load (menu kept until [`Step::Deliver`]).
pub(super) struct Startup {
    pub screen: LoadingScreen,
    pub percent: u8,
    pub step: Step,
    last_ui: Option<Instant>,
    // Results of the finished stages. Each waits for the stage that uses it.
    scenario: Option<LoadedScenario>,
    decor: Option<Decor>,
    parts: Option<Parts>,
}

impl Startup {
    pub(super) fn begin(screen: LoadingScreen, campaign: bool) -> Self {
        Self {
            screen,
            percent: initial_percent(campaign),
            step: Step::ShowStart,
            last_ui: None,
            scenario: None,
            decor: None,
            parts: None,
        }
    }

    pub(super) fn draw(&self, c: &mut crate::canvas::Canvas) {
        self.screen.draw(c, self.percent);
    }

    /// Raise displayed percent; never decreases.
    pub(super) fn bump(&mut self, next: u8) {
        self.percent = bump_percent(self.percent, next);
    }

    /// Finish async assembly into owned battle parts.
    pub(super) fn into_parts(self) -> Result<Parts, String> {
        self.parts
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
    scenario::load(lib, cfg)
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
    scenario: LoadedScenario,
    decor: Decor,
) -> Parts {
    let LoadedScenario {
        land,
        session,
        state,
        map,
        client,
        facings,
    } = scenario;
    let ClientRules {
        hud: hud_rules,
        front_types,
    } = client;
    let mut art = Art::new(lib, &cfg.profile, &land.map.theater, hud_rules.clone());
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
    Parts {
        home: home_waypoint(cfg.campaign, &map),
        land,
        session,
        state,
        decor,
        art,
        fog: Fog::new(lib),
        motion,
        input,
        hud,
        bar: crate::bottom::Bar::new(lib),
    }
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

/// Run every stage synchronously (`--direct`).
pub(super) fn prepare_sync(lib: &mut Library, cfg: &mut Config) -> Result<Parts, String> {
    mount_side(lib, cfg.faction)?;
    let scenario = load_scenario(lib, cfg)?;
    let decor = load_decor(lib, cfg, &scenario);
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
            mount_side(lib, cfg.faction)?;
            startup.bump(PCT_MOUNT);
            startup.step = Step::Scenario;
            Ok(false)
        }
        Step::Scenario => {
            startup.scenario = Some(load_scenario(lib, cfg)?);
            startup.bump(PCT_SCENARIO);
            startup.step = Step::Decor;
            Ok(false)
        }
        Step::Decor => {
            let scenario = startup
                .scenario
                .as_ref()
                .ok_or("startup decor without scenario")?;
            startup.decor = Some(load_decor(lib, cfg, scenario));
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
    fn sidebar_reports_opening_faction() {
        let mut hud = Hud::default();
        for (faction, expected) in [(0, 0), (1, 1), (2, 2), (99, 0)] {
            hud.set_side(faction);
            assert_eq!(hud.report_controls()["side"], expected);
        }
    }
}
