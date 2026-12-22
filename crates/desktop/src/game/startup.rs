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
use std::collections::HashMap;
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

/// Partial battle assets accumulated across async stages.
pub(super) struct Parts {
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

/// Art / HUD / fog / bar bundle from the ArtHud stage.
pub(super) struct ArtHudBundle {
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
    home: Option<u32>,
    map_ini: Option<Ini>,
    hud_rules: Option<ClientRules>,
    land: Option<Terrain>,
    session: Option<BattleSession>,
    state: Option<BattleResponse>,
    /// Scenario unit id → raw map facing `0..255`; handed to Motion at ArtHud.
    initial_facings: HashMap<u32, u8>,
    decor: Option<Decor>,
    art: Option<Art>,
    fog: Option<Fog>,
    motion: Option<Motion>,
    input: Option<Input>,
    hud: Option<Hud>,
    bar: Option<crate::bottom::Bar>,
}

impl Startup {
    pub(super) fn begin(screen: LoadingScreen, campaign: bool) -> Self {
        Self {
            screen,
            percent: initial_percent(campaign),
            step: Step::ShowStart,
            last_ui: None,
            home: None,
            map_ini: None,
            hud_rules: None,
            land: None,
            session: None,
            state: None,
            initial_facings: HashMap::new(),
            decor: None,
            art: None,
            fog: None,
            motion: None,
            input: None,
            hud: None,
            bar: None,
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
        Ok(Parts {
            home: self.home,
            land: self
                .land
                .ok_or_else(|| "startup missing land".to_string())?,
            session: self
                .session
                .ok_or_else(|| "startup missing session".to_string())?,
            state: self
                .state
                .ok_or_else(|| "startup missing state".to_string())?,
            decor: self
                .decor
                .ok_or_else(|| "startup missing decor".to_string())?,
            art: self.art.ok_or_else(|| "startup missing art".to_string())?,
            fog: self.fog.ok_or_else(|| "startup missing fog".to_string())?,
            motion: self
                .motion
                .ok_or_else(|| "startup missing motion".to_string())?,
            input: self.input.unwrap_or_default(),
            hud: self.hud.unwrap_or_default(),
            bar: self.bar.ok_or_else(|| "startup missing bar".to_string())?,
        })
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
pub(super) fn load_decor(
    lib: &Library, cfg: &Config, land: &Terrain, map_ini: &Ini, session: &BattleSession,
) -> Decor {
    Decor::load_with_session(lib, &cfg.profile, land, map_ini, Some(session))
}

/// A mission's local house has its own remap, independent of skirmish seats.
fn player_remap(map: &Ini) -> Option<u8> {
    let player = map.get("Basic", "Player")?.trim();
    let color = map.get(player, "Color")?.trim();
    crate::art::HOUSE_COLORS.iter()
        .position(|name| name.eq_ignore_ascii_case(color))
        .map(|i| i as u8)
}

/// Art, map lighting, fog, motion, HUD, and bottom bar.
pub(super) fn load_art_hud(
    lib: &Library,
    cfg: &Config,
    land: &Terrain,
    state: &BattleResponse,
    session: &BattleSession,
    map: &Ini,
    client: ClientRules,
    initial_facings: HashMap<u32, u8>,
) -> ArtHudBundle {
    let ClientRules { hud: hud_rules, front_types } = client;
    let mut art = Art::new(lib, &cfg.profile, &land.map.theater, hud_rules.clone());
    art.pips.apply_passenger_map(map);
    art.configure_particle_detail(map);
    if let BattleResponse::State { units, tick, .. } = state {
        art.update_damage_particles(lib, units, *tick);
    }
    if cfg.frames.is_some() {
        art.enable_effect_report();
    }
    art.set_player_color(cfg.setup.rows[0].color);
    // Cached voxel rasters use neutral light. The live scene applies the map once.
    let mut motion = Motion::with_initial_facings(initial_facings);
    motion.update_with_session(state, session);
    let mut input = Input::default();
    input.front_types = front_types;
    let mut hud = Hud::default();
    // Sidebar chrome / cameo sort follow the opening local faction (same as mount_side).
    hud.set_side(cfg.faction);
    hud.load_assets(lib, hud_rules);
    if cfg.campaign {
        art.bind_campaign_colors(map, session);
        if let Some(index) = player_remap(map) {
            let mut colors = [None; 10];
            colors[0] = Some(index);
            art.set_player_color(index);
            art.set_seat_colors(colors);
            hud.set_seat_colors(colors);
        }
    } else {
        let colors = cfg.setup.resolved_colors();
        art.set_seat_colors(colors);
        hud.set_seat_colors(colors);
        input.set_skirmish(&cfg.setup);
    }
    ArtHudBundle {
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
    let (land, session, state, map_ini, hud_rules, initial_facings) = load_scenario(lib, cfg)?;
    let decor = load_decor(lib, cfg, &land, &map_ini, &session);
    let ArtHudBundle {
        art,
        fog,
        motion,
        input,
        hud,
        bar,
    } = load_art_hud(lib, cfg, &land, &state, &session, &map_ini, hud_rules, initial_facings);
    Ok(Parts {
        home: home_waypoint(cfg.campaign, &map_ini),
        land,
        session,
        state,
        decor,
        art,
        fog,
        motion,
        input,
        hud,
        bar,
    })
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
            let (land, session, state, map_ini, hud_rules, initial_facings) = load_scenario(lib, cfg)?;
            startup.home = home_waypoint(cfg.campaign, &map_ini);
            startup.land = Some(land);
            startup.session = Some(session);
            startup.state = Some(state);
            startup.map_ini = Some(map_ini);
            startup.hud_rules = Some(hud_rules);
            startup.initial_facings = initial_facings;
            startup.bump(PCT_SCENARIO);
            startup.step = Step::Decor;
            Ok(false)
        }
        Step::Decor => {
            let land = startup
                .land
                .as_ref()
                .ok_or_else(|| "startup decor without land".to_string())?;
            let map_ini = startup
                .map_ini
                .as_ref()
                .ok_or_else(|| "startup decor without map_ini".to_string())?;
            let session = startup.session.as_ref().ok_or("startup missing session")?;
            startup.decor = Some(load_decor(lib, cfg, land, map_ini, session));
            startup.bump(PCT_DECOR);
            startup.step = Step::ArtHud;
            Ok(false)
        }
        Step::ArtHud => {
            let land = startup
                .land
                .as_ref()
                .ok_or_else(|| "startup art without land".to_string())?;
            let state = startup
                .state
                .as_ref()
                .ok_or_else(|| "startup art without state".to_string())?;
            let initial_facings = std::mem::take(&mut startup.initial_facings);
            let session = startup.session.as_ref().ok_or("startup missing session")?;
            let hud_rules = startup.hud_rules.take().ok_or("startup missing sidebar rules")?;
            let map = startup.map_ini.as_ref().ok_or("startup missing map")?;
            let bundle = load_art_hud(lib, cfg, land, state, session, map, hud_rules, initial_facings);
            startup.art = Some(bundle.art);
            startup.fog = Some(bundle.fog);
            startup.motion = Some(bundle.motion);
            startup.input = Some(bundle.input);
            startup.hud = Some(bundle.hud);
            startup.bar = Some(bundle.bar);
            startup.map_ini = None;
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
    #[test]
    fn campaign_remap_follows_local_house() {
        let map = super::Ini::parse(
            b"[Basic]\nPlayer=BlueTeam\n[Other]\nColor=DarkRed\n[BlueTeam]\nColor=Green\n",
        ).unwrap();
        assert_eq!(super::player_remap(&map), Some(2));
        assert_eq!(super::player_remap(&super::Ini::default()), None);
    }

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
    fn art_hud_stage_hands_facings_to_motion_constructor() {
        // Staged ArtHud takes scenario facings once, then Motion::with_initial_facings.
        let mut startup_facings = HashMap::new();
        startup_facings.insert(11u32, 192u8);
        let taken = std::mem::take(&mut startup_facings);
        assert!(startup_facings.is_empty());
        assert_eq!(taken.get(&11), Some(&192));
        let _motion = Motion::with_initial_facings(taken);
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
