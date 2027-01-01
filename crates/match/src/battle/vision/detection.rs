//! Match-boundary combat visibility: gap fields, bridge repair cues and AllyReveal.
//! The simulation owns cloak, disguise and radar coverage.
//!
//! - Snapshots and orders ask [`visible_at`].
//! - After each simulation step: [`collect_bridge_repairs`] and [`drain_and_apply_gaps`].
//! - On power / diplomacy: forward to `battle.detection_set_power` /
//!   `battle.detection_refresh_power` / `battle.detection_refresh_diplomacy`.
//! - On alliance form / building birth / capture: [`ally_reveal_applies`] then
//!   paint the base footprint via [`super::VisionState::reveal_building`].

use rera21_sim::battle::{Battle, RadarEventKind, RadarPulse};
use rera21_sim::world::{VisionLink, VisionParty, reveals_allied_base};

use super::{VisionBank, VisionState};

/// Neutral / MultiplayPassive seat ids used by AllyReveal party flags.
const SIDE_PASSIVE: u8 = 2;
const SIDE_NEUTRAL: u8 = 3;

/// Match-local gap refresh row: `(owner, id, x, y, radius, powered, spy_sat)`.
type GapPulseRow = (u8, u32, i32, i32, u16, bool, bool);

/// A sensor cue contains no actor identity. The display owns suppression
/// and expiry, even when several detectors cover the same cell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SensorCue {
    pub x: i32,
    pub y: i32,
    pub tick: u32,
}

impl SensorCue {
    pub const EVENT_TYPE: u8 = RadarEventKind::EnemyObjectSensed as u8;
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

/// Append the bridge repairs among the radar pulses of a simulation step to
/// `cues`, in simulation order. `viewer` is the only house that gets a
/// notification cell. The other pulses have no presentation and are dropped.
pub fn collect_bridge_repairs(
    cues: &mut Vec<BridgeRepairCue>,
    pulses: Vec<RadarPulse>,
    viewer: u8,
) {
    let repairs = pulses
        .into_iter()
        .filter(|p| p.kind == RadarEventKind::BridgeRepaired);
    cues.extend(repairs.map(|p| BridgeRepairCue {
        hut: p.source,
        local_alert: (p.side == viewer).then_some((p.x, p.y)),
        tick: p.tick,
    }));
}

/// Whether `viewer` sees the unit in slot `index`: its cells are explored, or it
/// shares its sight with the viewer, and no cloak or disguise hides it.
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
        && let Some((x, y)) = battle.sight_cell(index)
        && !v.is_explored(x, y)
        && !(unit.kind == rera21_sim::battle::KIND_BASE
            && battle.structure_size(unit.id).is_some_and(|(w, h)| {
                (0..h).any(|dy| (0..w).any(|dx| v.is_explored(unit.x + dx, unit.y + dy)))
            }))
    {
        return false;
    }
    battle.body_visible_at(viewer, index)
}

/// Apply drained gap *refresh* pulses onto a multi-faction bank.
///
/// Only a powered field obscures hostile layers. Restoring satellite view
/// depends on the viewer's uplink and overlapping fields, never the emitter's.
///
/// Reuses [`VisionBank`]'s sides scratch — no per-call side-id allocation.
fn apply_gap_pulses(bank: &mut VisionBank, battle: &Battle, pulses: &[GapPulseRow]) -> bool {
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

/// Drain sim gap pulses and apply them to `bank` in one step.
pub fn drain_and_apply_gaps(bank: &mut VisionBank, battle: &mut Battle) -> bool {
    let pulses = battle.drain_gap_pulses();
    apply_gap_pulses(bank, battle, &pulses)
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
    fn bridge_repairs_preserve_each_world_sound_and_only_the_viewers_alerts() {
        let pulse = |kind, tick, side| RadarPulse {
            kind,
            x: 10,
            y: 11,
            source: (11, 11),
            side,
            tick,
        };
        let mut cues = Vec::new();
        for (tick, side) in [(71, 0), (72, 1), (73, 0)] {
            let pulses = [RadarEventKind::BridgeRepaired, RadarEventKind::RadarOn]
                .map(|kind| pulse(kind, tick, side));
            collect_bridge_repairs(&mut cues, pulses.into(), 0);
        }
        assert_eq!(
            cues,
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
    }

    #[test]
    fn ground_visibility_tracks_the_centre_without_moving_the_sight_source() {
        use rera21_sim::battle::{KIND_TANK, LocomotorKind, TARGETS_ALL, UnitSpec};
        for (kind, loco) in [
            (KIND_INFANTRY, LocomotorKind::Foot),
            (KIND_TANK, LocomotorKind::Drive),
        ] {
            let mut b = Battle::new(
                16,
                16,
                vec![
                    u(1, SIDE_PLAYER, kind, 1, 1),
                    u(2, SIDE_ENEMY, KIND_BASE, 15, 15),
                ],
                vec![false; 256],
            );
            assert!(b.configure(
                1,
                UnitSpec {
                    max_hp: 100,
                    targets: TARGETS_ALL,
                    range_256: 0,
                    damage: 0,
                    rof: 8,
                    speed: 7,
                    armor: 0,
                    verses: [1000; 11],
                    secondary: None
                }
            ));
            assert!(b.configure_motion(1, 65));
            assert!(b.configure_locomotor(1, loco));
            let mut from = VisionState::new(16, 16);
            let mut to = VisionState::new(16, 16);
            from.explored.set(17, true);
            to.explored.set(18, true);
            b.move_to(&[1], 2, 1);
            b.tick();
            assert_eq!(b.units()[0].x, 2);
            assert!(b.stride_ticks(1) > 1);
            let seen =
                |b: &Battle, layer: &VisionState| visible_at(b, 0, SIDE_ENEMY, Some(layer), false);
            assert!(seen(&b, &from));
            assert!(!seen(&b, &to));
            let mut crossed_before_arrival = false;
            for _ in 0..b.stride_ticks(1) {
                b.tick();
                let ([x, _, _], _) = b.surface_position(1).unwrap();
                let crossed = x >= 256 + 128;
                assert_eq!(seen(&b, &to), crossed);
                assert_eq!(seen(&b, &from), !crossed);
                if crossed && x < 512 {
                    assert_eq!(b.sight_origin(0).unwrap()[0], 1);
                    crossed_before_arrival = true;
                }
            }
            assert!(
                crossed_before_arrival,
                "kind {kind} should cross mid-stride"
            );
            assert!(!seen(&b, &from));
            assert!(seen(&b, &to));
        }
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
        assert!(!visible_at(&b, 1, SIDE_PLAYER, Some(&explored), false));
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
        assert!(b.is_cloaked(2));
        assert_eq!(b.mobile_opacity(2), 128);
        assert!(visible_at(&b, 1, SIDE_PLAYER, Some(&explored), false));
        b.detection_set_power(SIDE_PLAYER, false);
        b.detection_refresh_power(SIDE_PLAYER);
        assert!(!visible_at(&b, 1, SIDE_PLAYER, Some(&explored), false));
    }
}
