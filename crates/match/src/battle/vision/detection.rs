//! Match-boundary combat visibility: cloak pierce, disguise reveal, gap, radar.
//! Consumes sim [`rera21_sim::battle::Battle`] detection queries when wired.
//!
//! Baseline: `SharedDetectCloakTrait`, `SharedDetectDisguiseTrait`,
//! `GapGeneratorTrait`, `RadarTrait`, `WeaponTargeting` cloak gate,
//! `MapShroudTrait.revealsAlliedBase` (AllyReveal).
//!
//! # Upstream registration
//!
//! - `BattleSession` / snapshot path should call [`unit_combat_visible`] /
//!   [`sim_unit_visible_to_player`] / [`sim_unit_visible_in_bank`] instead of
//!   shroud-only checks.
//! - After each sim tick: [`sync_detection_after_tick`] (radar HUD + gap refresh),
//!   or the split [`ingest_sim_radar`] + [`drain_and_apply_gaps`] pair.
//! - On power / diplomacy: forward to `battle.detection_set_power` /
//!   `battle.detection_refresh_power` / `battle.detection_refresh_diplomacy`.
//! - On gap spawn / despawn / power: [`sync_friendly_gap_darken`].
//! - On alliance form / building birth / capture: [`ally_reveal_applies`] then
//!   paint the base footprint via [`super::VisionState::reveal_building`].

use rera21_sim::battle::{Battle, RadarEventKind, RadarPulse};
use rera21_sim::world::{VisionLink, VisionParty, reveals_allied_base};

use super::{VisionBank, VisionState};

/// Neutral / MultiplayPassive seat ids used by AllyReveal party flags.
const SIDE_PASSIVE: u8 = 2;
const SIDE_NEUTRAL: u8 = 3;

/// Match-local gap refresh row: `(owner, id, x, y, radius, powered, spy_sat)`.
pub type GapPulseRow = (u8, u32, i32, i32, u16, bool, bool);

/// Wire DTO for sidebar radar lamp + recent pulses.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct RadarHudDto {
    pub enabled: bool,
    pub pulses: Box<[RadarPulseDto]>,
}

/// One radar / detect marker for the local player HUD.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct RadarPulseDto {
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    pub tick: u32,
}

/// The hut is a world sound source. Only the engineer's house gets the
/// notification cell; no actor identity crosses the visibility boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BridgeRepairCue {
    pub hut: (i32, i32),
    pub local_alert: Option<(i32, i32)>,
    pub tick: u32,
}

impl BridgeRepairCue {
    pub const EVENT_TYPE: u8 = RadarEventKind::BridgeRepaired as u8;
}

/// Session-local radar lamp + pulse ring (no sim mutation).
#[derive(Clone, Debug, Default)]
pub struct RadarHud {
    enabled: bool,
    pulses: Vec<RadarPulseDto>,
    /// One-shot presentation batch, independent of retained marker history.
    repairs: Vec<BridgeRepairCue>,
    /// Max retained pulses (deterministic trim from the front).
    cap: usize,
}

impl RadarHud {
    pub fn new(cap: usize) -> Self {
        Self {
            enabled: false,
            pulses: Vec::new(),
            repairs: Vec::new(),
            cap: cap.max(1),
        }
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Ingest sim pulses for the local viewer side only.
    pub fn ingest_pulses(&mut self, viewer: u8, pulses: &[(u8, u8, i32, i32, u32)]) {
        for &(kind, side, x, y, tick) in pulses {
            if side != viewer {
                continue;
            }
            self.pulses.push(RadarPulseDto { kind, x, y, tick });
        }
        self.trim();
    }

    /// Ingest typed [`RadarPulse`] values from `battle.drain_radar_pulses()`.
    pub fn ingest_radar_pulses(&mut self, viewer: u8, pulses: &[RadarPulse]) {
        for p in pulses {
            if p.kind == RadarEventKind::BridgeRepaired {
                self.repairs.push(BridgeRepairCue {
                    hut: p.source,
                    local_alert: (p.side == viewer).then_some((p.x, p.y)),
                    tick: p.tick,
                });
            }
            if p.side != viewer {
                continue;
            }
            self.pulses.push(RadarPulseDto {
                kind: p.kind as u8,
                x: p.x,
                y: p.y,
                tick: p.tick,
            });
        }
        self.trim();
    }

    pub fn drain_bridge_repairs(&mut self) -> impl Iterator<Item = BridgeRepairCue> + '_ {
        self.repairs.drain(..)
    }

    fn trim(&mut self) {
        if self.pulses.len() > self.cap {
            let drop = self.pulses.len() - self.cap;
            self.pulses.drain(0..drop);
        }
    }

    pub fn dto(&self) -> RadarHudDto {
        RadarHudDto {
            enabled: self.enabled,
            pulses: self.pulses.clone().into_boxed_slice(),
        }
    }

    pub fn clear_pulses(&mut self) {
        self.pulses.clear();
    }
}

/// Sync lamp + ingest drained pulses for `viewer` in one call.
pub fn ingest_sim_radar(hud: &mut RadarHud, battle: &mut Battle, viewer: u8) {
    hud.set_enabled(battle.radar_enabled(viewer));
    let pulses = battle.drain_radar_pulses();
    hud.ingest_radar_pulses(viewer, &pulses);
}

/// Shroud + detection gate for one unit in a player-facing snapshot.
///
/// `sight_ok` is the existing explored / ally contributor result.
/// When sim detection is unbound, pass `cloaked=false`, `disguised=false`.
pub fn unit_combat_visible(
    sight_ok: bool,
    cloaked: bool,
    cloak_detected: bool,
    disguised: bool,
    disguise_detected: bool,
    terrain_disguise: bool,
) -> bool {
    if !sight_ok {
        return false;
    }
    if cloaked && !cloak_detected {
        return false;
    }
    // Terrain mirage hides the unit sprite until pierced; infantry disguise
    // still occupies the cell but is filtered the same for enemy observers.
    if disguised && !disguise_detected {
        return false;
    }
    let _ = terrain_disguise;
    true
}

/// Query helpers wrapping sim detection once the battle owns those tables.
pub fn sim_unit_visible_to_player(
    battle: &Battle,
    unit_id: u32,
    unit_side: u8,
    unit_x: i32,
    unit_y: i32,
    viewer: u8,
    vision: Option<&VisionState>,
    sight_contributor: bool,
) -> bool {
    let Ok(index) = battle.units().binary_search_by_key(&unit_id, |u| u.id) else {
        return false;
    };
    let unit = &battle.units()[index];
    (unit.side, unit.x, unit.y) == (unit_side, unit_x, unit_y)
        && visible_at(battle, index, viewer, vision, sight_contributor)
}

pub(in crate::battle) fn visible_at(
    battle: &Battle,
    index: usize,
    viewer: u8,
    vision: Option<&VisionState>,
    sight_contributor: bool,
) -> bool {
    let Some(unit) = battle.units().get(index) else {
        return false;
    };
    if let Some(v) = vision
        && !sight_contributor
        && !v.is_explored(unit.x, unit.y)
        && !battle.structure_size(unit.id).is_some_and(|(w, h)| {
            (0..h).any(|dy| (0..w).any(|dx| v.is_explored(unit.x + dx, unit.y + dy)))
        })
    {
        return false;
    }
    battle.body_visible_at(viewer, index)
}

/// Multi-faction variant: pick the viewer's layer from [`VisionBank`].
pub fn sim_unit_visible_in_bank(
    battle: &Battle,
    unit_id: u32,
    unit_side: u8,
    unit_x: i32,
    unit_y: i32,
    viewer: u8,
    bank: Option<&VisionBank>,
    sight_contributor: bool,
) -> bool {
    let vision = bank.and_then(|b| b.get(viewer));
    sim_unit_visible_to_player(
        battle,
        unit_id,
        unit_side,
        unit_x,
        unit_y,
        viewer,
        vision,
        sight_contributor,
    )
}

/// Apply powered hostile gap unreveal disks onto the local explored map.
/// Returns whether any cell cleared (caller bumps revision via VisionState).
pub fn apply_hostile_gaps(vision: &mut VisionState, gaps: &[(i32, i32, i32)]) -> bool {
    let mut changed = false;
    for &(x, y, radius) in gaps {
        if vision.hide_disk(x, y, radius) {
            changed = true;
        }
    }
    changed
}

/// Mark friendly / allied gap darken flags (visual only; explored stays).
pub fn apply_friendly_gap_darken(
    vision: &mut VisionState,
    gaps: &[(i32, i32, i32)],
    enabled: bool,
) {
    for &(x, y, radius) in gaps {
        vision.set_darken_disk(x, y, radius, enabled);
    }
}

/// Apply drained gap *refresh* pulses onto a multi-faction bank.
///
/// Only a powered field obscures hostile layers. Restoring satellite view
/// depends on the viewer's uplink and overlapping fields, never the emitter's.
/// Friendly darken stays on spawn/despawn via [`apply_friendly_gap_darken`].
///
/// Reuses [`VisionBank`]'s sides scratch — no per-call side-id allocation.
pub fn apply_gap_pulses(bank: &mut VisionBank, battle: &Battle, pulses: &[GapPulseRow]) -> bool {
    let mut sides = bank.take_sides_scratch();
    bank.sides_into(&mut sides);
    let mut changed = false;
    for &(owner, _id, x, y, radius_u, powered, _) in pulses {
        let radius = i32::from(radius_u);
        for &side in sides.iter() {
            if side == owner || battle.allied(side, owner) {
                continue;
            }
            let Some(vision) = bank.get_mut(side) else {
                continue;
            };
            if powered && vision.hide_disk(x, y, radius) {
                changed = true;
            }
        }
    }
    bank.put_sides_scratch(sides);
    changed
}

/// Apply or clear friendly gap darken for every living powered gap of `owner`
/// (and allies) onto `viewer`'s layer — call on spawn / power / ownership change.
pub fn sync_friendly_gap_darken(
    vision: &mut VisionState,
    battle: &Battle,
    viewer: u8,
    enabled: bool,
) {
    for (owner, _id, x, y, radius, _spy) in battle.list_all_gap_disks() {
        if owner == viewer || battle.allied(viewer, owner) {
            vision.set_darken_disk(x, y, i32::from(radius), enabled);
        }
    }
}

/// Drain sim gap pulses and apply them to `bank` in one step.
pub fn drain_and_apply_gaps(bank: &mut VisionBank, battle: &mut Battle) -> bool {
    let pulses = battle.drain_gap_pulses();
    apply_gap_pulses(bank, battle, &pulses)
}

/// Collect powered gap disks for `owner` from a live battle.
pub fn live_gap_disks(battle: &Battle, owner: u8) -> Vec<(i32, i32, i32)> {
    let mut out: Vec<(i32, i32, i32)> = battle
        .list_gap_disks(owner)
        .into_iter()
        .map(|(_id, x, y, radius, _spy)| (x, y, i32::from(radius)))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Write powered gap disks for `owner` into `out` (cleared first).
pub fn live_gap_disks_into(battle: &Battle, owner: u8, out: &mut Vec<(i32, i32, i32)>) {
    out.clear();
    for (_id, x, y, radius, _spy) in battle.list_gap_disks(owner) {
        out.push((x, y, i32::from(radius)));
    }
    out.sort_unstable();
    out.dedup();
}

/// Sync local radar lamp from sim for `viewer`.
pub fn sync_radar_hud(hud: &mut RadarHud, battle: &Battle, viewer: u8) {
    hud.set_enabled(battle.radar_enabled(viewer));
}

/// Full post-tick match hook: radar HUD + hostile gap refresh on the bank.
/// Returns whether any fog layer cleared cells.
pub fn sync_detection_after_tick(
    bank: &mut VisionBank,
    hud: &mut RadarHud,
    battle: &mut Battle,
    viewer: u8,
) -> bool {
    ingest_sim_radar(hud, battle, viewer);
    drain_and_apply_gaps(bank, battle)
}

/// AllyReveal gate for one viewer looking at an owner's base.
///
/// Mirrors `MapShroudTrait.revealsAlliedBase`: AudioVisual AllyReveal on, both
/// living non-passive combatants, mutual alliance, and no full intel share
/// (campaign scenario houses without mutual control).
pub fn ally_reveal_applies(
    ally_reveal: bool,
    viewer: u8,
    owner: u8,
    mutual_allied: bool,
    viewer_defeated: bool,
    owner_defeated: bool,
    campaign: bool,
) -> bool {
    if !ally_reveal || viewer == owner || !mutual_allied {
        return false;
    }
    // Skirmish seats already share full intel (`haveSharedIntel`); AllyReveal
    // is the campaign weak path for scenario houses without mutual control.
    if !campaign {
        return false;
    }
    let viewer_p = vision_party(viewer, viewer_defeated, campaign);
    let owner_p = vision_party(owner, owner_defeated, campaign);
    // Campaign mutual alliance without shared-intel / scenario-control.
    let link = VisionLink {
        allied: [true, true],
        shares_vision: false,
    };
    reveals_allied_base(viewer_p, owner_p, link, ally_reveal)
}

fn vision_party(side: u8, defeated: bool, campaign: bool) -> VisionParty {
    VisionParty::from_flags(
        u16::from(side),
        false,
        side == SIDE_NEUTRAL,
        side == SIDE_PASSIVE,
        campaign,
        false,
        defeated,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{
        KIND_BASE, KIND_INFANTRY, SIDE_ENEMY, SIDE_PLAYER, SensorBind, Unit, default_hp,
    };

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    #[test]
    fn ally_reveal_campaign_without_intel() {
        // Campaign scenario houses, mutual allies, AllyReveal on → expose base.
        assert!(ally_reveal_applies(true, 0, 1, true, false, false, true));
        assert!(!ally_reveal_applies(false, 0, 1, true, false, false, true));
        assert!(!ally_reveal_applies(true, 0, 1, false, false, false, true));
        // Skirmish non-scenario parties get full intel → AllyReveal stays off.
        assert!(!ally_reveal_applies(true, 0, 1, true, false, false, false));
        // Passive / same side / neutral-passive seats never lift shroud.
        assert!(!ally_reveal_applies(true, 0, 1, true, true, false, true));
        assert!(!ally_reveal_applies(true, 0, 0, true, false, false, true));
        assert!(!ally_reveal_applies(
            true,
            0,
            SIDE_PASSIVE,
            true,
            false,
            false,
            true
        ));
    }

    #[test]
    fn combat_visible_hides_undetected_cloak() {
        assert!(!unit_combat_visible(true, true, false, false, false, false));
        assert!(unit_combat_visible(true, true, true, false, false, false));
        assert!(!unit_combat_visible(
            false, false, false, false, false, false
        ));
    }

    #[test]
    fn combat_visible_hides_undetected_disguise() {
        assert!(!unit_combat_visible(true, false, false, true, false, true));
        assert!(unit_combat_visible(true, false, false, true, true, true));
    }

    #[test]
    fn radar_hud_caps_and_filters_side() {
        let mut hud = RadarHud::new(2);
        hud.ingest_pulses(0, &[(1, 0, 1, 2, 10), (1, 1, 3, 4, 11), (5, 0, 5, 6, 12)]);
        assert_eq!(hud.dto().pulses.len(), 2);
        assert_eq!(hud.dto().pulses[0].x, 1);
        assert_eq!(hud.dto().pulses[1].kind, 5);
    }

    #[test]
    fn bridge_repairs_preserve_each_world_sound_and_only_the_viewers_alerts() {
        let mut hud = RadarHud::new(1);
        for (tick, side) in [(71, 0), (72, 1), (73, 0)] {
            hud.ingest_radar_pulses(
                0,
                &[RadarPulse {
                    kind: RadarEventKind::BridgeRepaired,
                    x: 10,
                    y: 11,
                    source: (11, 11),
                    side,
                    tick,
                }],
            );
        }
        assert_eq!(hud.dto().pulses.len(), 1);
        assert_eq!(
            hud.drain_bridge_repairs().collect::<Vec<_>>(),
            [
                BridgeRepairCue {
                    hut: (11, 11),
                    local_alert: Some((10, 11)),
                    tick: 71
                },
                BridgeRepairCue {
                    hut: (11, 11),
                    local_alert: None,
                    tick: 72
                },
                BridgeRepairCue {
                    hut: (11, 11),
                    local_alert: Some((10, 11)),
                    tick: 73
                },
            ]
        );
        assert_eq!(hud.drain_bridge_repairs().count(), 0);
    }

    #[test]
    fn sim_gap_and_radar_round_trip() {
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_ENEMY, KIND_BASE, 4, 1),
                u(2, SIDE_PLAYER, KIND_BASE, 0, 0),
            ],
            vec![false; 64],
        );
        assert!(b.configure_gap(1, 3, false));
        b.detection_set_power(SIDE_ENEMY, true);
        let disks = live_gap_disks(&b, SIDE_ENEMY);
        assert!(disks.iter().any(|d| d.0 == 4 && d.1 == 1 && d.2 == 3));

        assert!(b.configure_radar(2, true, false));
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        let mut hud = RadarHud::new(8);
        sync_radar_hud(&mut hud, &b, SIDE_PLAYER);
        assert!(hud.enabled());
    }

    #[test]
    fn apply_hostile_gaps_clears_explored() {
        let mut vision = VisionState::new(8, 8);
        vision.apply_effect(crate::mission::SightEffect::RevealAll);
        assert!(vision.is_explored(4, 4));
        assert!(apply_hostile_gaps(&mut vision, &[(4, 4, 1)]));
        assert!(!vision.is_explored(4, 4));
        assert!(!vision.is_darkened(4, 4));
    }

    #[test]
    fn friendly_gap_darken_reference_counts() {
        let mut vision = VisionState::new(6, 6);
        apply_friendly_gap_darken(&mut vision, &[(2, 2, 1)], true);
        assert!(vision.is_darkened(2, 2));
        apply_friendly_gap_darken(&mut vision, &[(2, 2, 1)], false);
        assert!(!vision.is_darkened(2, 2));
    }

    #[test]
    fn gap_pulses_unreveal_hostile_only() {
        let mut bank = VisionBank::new(10, 10);
        bank.ensure(SIDE_PLAYER)
            .apply_effect(crate::mission::SightEffect::RevealAll);
        bank.ensure(SIDE_ENEMY)
            .apply_effect(crate::mission::SightEffect::RevealAll);
        let mut b = Battle::new(
            10,
            10,
            vec![u(1, SIDE_ENEMY, KIND_BASE, 5, 5)],
            vec![false; 100],
        );
        assert!(b.configure_gap(1, 2, false));
        b.detection_set_power(SIDE_ENEMY, true);
        b.tick_detection();
        let pulses = b.drain_gap_pulses();
        assert!(!pulses.is_empty());
        assert!(apply_gap_pulses(&mut bank, &b, &pulses));
        assert!(!bank.get(SIDE_PLAYER).unwrap().is_explored(5, 5));
        // Owner layer is not unrevealed by own gap refresh.
        assert!(bank.get(SIDE_ENEMY).unwrap().is_explored(5, 5));
        // Darken is a separate spawn-path concern.
        sync_friendly_gap_darken(bank.get_mut(SIDE_ENEMY).unwrap(), &b, SIDE_ENEMY, true);
        assert!(bank.get(SIDE_ENEMY).unwrap().is_darkened(5, 5));
    }

    #[test]
    fn live_gap_disks_into_reuses_buffer() {
        let mut b = Battle::new(
            16,
            4,
            vec![u(1, SIDE_ENEMY, KIND_BASE, 4, 1)],
            vec![false; 64],
        );
        assert!(b.configure_gap(1, 3, false));
        b.detection_set_power(SIDE_ENEMY, true);
        let mut buf = vec![(9, 9, 9)];
        live_gap_disks_into(&b, SIDE_ENEMY, &mut buf);
        assert_eq!(buf, live_gap_disks(&b, SIDE_ENEMY));
    }

    #[test]
    fn sync_detection_after_tick_drains_gaps_and_radar() {
        let mut bank = VisionBank::new(10, 10);
        bank.ensure(SIDE_PLAYER)
            .apply_effect(crate::mission::SightEffect::RevealAll);
        let mut b = Battle::new(
            10,
            10,
            vec![
                u(1, SIDE_ENEMY, KIND_BASE, 5, 5),
                u(2, SIDE_PLAYER, KIND_BASE, 0, 0),
            ],
            vec![false; 100],
        );
        assert!(b.configure_gap(1, 2, false));
        assert!(b.configure_radar(2, true, false));
        b.detection_set_power(SIDE_ENEMY, true);
        b.detection_set_power(SIDE_PLAYER, true);
        b.detection_refresh_power(SIDE_PLAYER);
        b.tick_detection();
        let mut hud = RadarHud::new(8);
        assert!(sync_detection_after_tick(
            &mut bank,
            &mut hud,
            &mut b,
            SIDE_PLAYER
        ));
        assert!(hud.enabled());
        assert!(!bank.get(SIDE_PLAYER).unwrap().is_explored(5, 5));
    }

    #[test]
    fn cloaked_enemy_hidden_until_sensor_counts() {
        let mut b = Battle::new(
            16,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 2, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            ],
            vec![false; 64],
        );
        use rera21_sim::battle::UnitAbilityBind;
        assert!(b.configure_abilities(
            2,
            UnitAbilityBind {
                cloakable: true,
                ..UnitAbilityBind::default()
            }
        ));
        b.tick_abilities();
        assert!(b.is_cloaked(2));
        let vision = VisionState::new(16, 4);
        // Explored but cloaked → hidden.
        let mut explored = vision;
        explored.apply_effect(crate::mission::SightEffect::RevealAll);
        assert!(!sim_unit_visible_to_player(
            &b,
            2,
            SIDE_ENEMY,
            4,
            0,
            SIDE_PLAYER,
            Some(&explored),
            false,
        ));
        assert!(b.configure_sensors(
            1,
            SensorBind {
                sensors: true,
                sensor_range: 5,
                needs_power: true,
                ..Default::default()
            }
        ));
        b.detection_set_power(SIDE_PLAYER, true);
        b.tick_detection();
        assert!(!b.is_cloaked(2));
        assert!(sim_unit_visible_to_player(
            &b,
            2,
            SIDE_ENEMY,
            4,
            0,
            SIDE_PLAYER,
            Some(&explored),
            false,
        ));
    }
}
