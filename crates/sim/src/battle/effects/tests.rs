use super::super::{
    CampaignEvent, CombatVisualKind, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_AMPHIBIOUS,
    MOBILITY_FLY, MOBILITY_LAND, MOBILITY_WATER, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL,
    SIDE_PLAYER, Special, Unit, UnitSpec, default_hp,
};
use crate::battle::Battle;
use crate::combat::debris::Blast;
use alloc::vec;
use alloc::vec::Vec;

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

fn open_map(w: i32, h: i32) -> Vec<bool> {
    vec![false; (w as usize).saturating_mul(h as usize)]
}

fn absolute(damage: i32, spread_256: u16, edge_1000: u16) -> Blast {
    Blast {
        damage,
        verses: [1000; 11],
        spread_256,
        edge_1000,
        ..Blast::default()
    }
}

/// Damage by CellSpread=2 and PercentAtMax=0 around a blast at (4, 4). The
/// values are the health that the original game took from infantry there.
#[test]
fn scripted_blast_goes_off_at_the_centre_and_four_diagonal_points() {
    // Offsets from the centre of the cell, in leptons.
    for (dx, dy, expected) in [
        (64, -64, 374),
        (-64, 64, 374),
        (64, 64, 374),
        (-192, -64, 285),
        (-64, -192, 285),
        (192, 64, 285),
        (-320, 64, 170),
        (64, -320, 170),
        (320, -64, 170),
        (-192, -192, 224),
        (-192, -320, 127),
        (320, 192, 127),
        (320, -320, 62),
        (-320, 320, 62),
    ] {
        let units = vec![
            u(1, SIDE_PLAYER, KIND_TANK, 4, 4),
            u(2, SIDE_ENEMY, KIND_TANK, 11, 11),
        ];
        let mut b = Battle::new(12, 12, units, open_map(12, 12));
        b.set_campaign(true);
        b.ensure_occupancy();
        // Move the blast instead of the target, which stands on (4, 4).
        let total: i32 = [(0, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)]
            .into_iter()
            .flat_map(|(ox, oy)| {
                let point = [1024 - dx + ox * 85, 1024 - dy + oy * 85, 0];
                b.scripted_hits(point, absolute(100, 512, 0), Default::default())
            })
            .map(|(id, hit)| {
                assert_eq!(id, 1);
                hit
            })
            .sum();
        assert!(
            (total - expected).abs() <= 1,
            "({dx}, {dy}): {total} instead of {expected}"
        );
    }
}

#[test]
fn scripted_blast_hits_structures_five_times_vehicles_once_and_spares_infantry() {
    let units = vec![
        u(1, SIDE_ENEMY, KIND_BASE, 0, 0),
        u(2, SIDE_ENEMY, KIND_TANK, 4, 0),
        u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
        u(4, SIDE_PLAYER, KIND_BASE, 8, 0),
    ];
    let mut b = Battle::new(10, 4, units, open_map(10, 4));
    b.set_campaign(true);
    assert!(b.reserve_structure(1, 3, 3));
    for unit in &mut b.units {
        unit.hp = 1000;
    }
    // Walking infantry stand on a spot beside the centre of the cell.
    assert!(b.configure_locomotor(3, crate::battle::LocomotorKind::Foot));
    let agent = &mut b.agents[2];
    agent.motion.walk = Some(Default::default());
    agent.motion.scale = 1;
    agent.spec = Some(UnitSpec {
        max_hp: 1000,
        targets: 0,
        range_256: 0,
        damage: 0,
        rof: 0,
        speed: 1,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    });
    assert!(b.set_unit_sub_cell(3, 2));
    // Any cell of the foundation counts once. Its neighbour does not.
    for (x, y) in [(2, 2), (3, 0), (4, 0), (5, 0)] {
        b.scenario_blast(x, y, absolute(100, 0, 1000), Default::default());
    }
    let hp: Vec<_> = b.units().iter().map(|unit| unit.hp).collect();
    assert_eq!(hp, [500, 900, 1000, 1000]);
}

#[test]
fn destroy_removes_units_and_buildings_with_gates() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 2),
    );
    assert!(b.reserve_structure(2, 2, 1));
    b.scenario_destroy(&[1, 2]);
    assert!(b.units().iter().any(|x| x.id == 1));
    b.set_campaign(true);
    b.scenario_destroy(&[1, 2]);
    assert!(!b.units().iter().any(|x| x.id == 1));
    assert!(!b.units().iter().any(|x| x.id == 2));
    assert!(b.units().iter().any(|x| x.id == 3 && x.hp > 0));
    // Freed footprint cells accept a reinforce.
    assert!(b.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 0)));
    b.end_campaign(SIDE_PLAYER);
    let n = b.units().len();
    b.scenario_destroy(&[3]);
    assert_eq!(b.units().len(), n, "ended campaign rejects destroy");
}

#[test]
fn destroy_releases_control_and_carrier_cargo() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(4, SIDE_PLAYER, KIND_TANK, 2, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let verses = [1000; 11];
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(b.control_fire(ai, ti));
    assert!(b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);

    assert!(b.board(&[(3, 1)], 4, 4, 1));
    assert_eq!(b.carried_count(), 1);

    b.scenario_destroy(&[1, 4]);
    assert!(!b.is_controlled(2));
    assert_eq!(
        b.units().iter().find(|x| x.id == 2).map(|x| x.side),
        Some(SIDE_ENEMY),
        "victim restores when controller is destroyed"
    );
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(3).is_none(), "passenger dies with carrier");
    assert!(b.index_of(4).is_none());
}

#[test]
fn destroy_hidden_passenger_spares_carrier() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert_eq!(b.carried_count(), 2);

    b.scenario_destroy(&[1]);
    assert!(!b.is_carried(1));
    assert!(b.is_carried(2));
    assert_eq!(b.carried_count(), 1);
    assert!(b.index_of(1).is_none(), "deleted cargo is not restored");
    assert!(
        b.index_of(3).is_some_and(|i| b.units[i].hp > 0),
        "carrier survives passenger-only destroy"
    );
    assert!(b.unload(3));
    assert!(b.index_of(2).is_some());
    assert!(b.index_of(1).is_none());
}

#[test]
fn transfer_flips_side_clears_orders_same_side_returns() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
        ],
        open_map(8, 1),
    );
    assert!(b.scenario_transfer(&[1], SIDE_PLAYER).is_empty());
    b.set_campaign(true);
    let idx = b.index_of(1).unwrap();
    b.agents[idx].order = Order::Attack { target: 3 };
    b.agents[idx].retaliate = true;

    let got = b.scenario_transfer(&[1, 2, 99], SIDE_PLAYER);
    assert_eq!(got, vec![1, 2]);
    assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_PLAYER);
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    assert!(b.order_idle(1));
    assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

    // Same side still listed.
    let again = b.scenario_transfer(&[1, 3], SIDE_PLAYER);
    assert_eq!(again, vec![1, 3]);
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_PLAYER);

    assert!(b.scenario_transfer(&[1], SIDE_NEUTRAL).is_empty());
    assert!(b.scenario_transfer(&[1], 9).is_empty());
    b.end_campaign(SIDE_PLAYER);
    assert!(b.scenario_transfer(&[2], SIDE_ALLY).is_empty());
}

#[test]
fn transfer_same_side_clears_control_and_orders() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        open_map(6, 2),
    );
    b.set_campaign(true);
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let verses = [1000; 11];
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
    assert!(b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    let vi = b.index_of(2).unwrap();
    b.agents[vi].order = Order::Attack { target: 3 };
    b.agents[vi].retaliate = true;

    let got = b.scenario_transfer(&[2], SIDE_PLAYER);
    assert_eq!(got, vec![2]);
    assert!(!b.is_controlled(2));
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_PLAYER,
        "same-side detach keeps takeover side"
    );
    assert!(b.order_idle(2));
    assert!(!b.agents[b.index_of(2).unwrap()].retaliate);
}

#[test]
fn transfer_drops_control_without_restoring_new_side() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(6, 2),
    );
    b.set_campaign(true);
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let verses = [1000; 11];
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
    assert!(b.is_controlled(2));
    let got = b.scenario_transfer(&[2], SIDE_ALLY);
    assert_eq!(got, vec![2]);
    assert!(!b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ALLY);
}

#[test]
fn transfer_boarded_passenger_merges_ids_and_keeps_side() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
        ],
        open_map(6, 4),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));

    // Cargo-only input still transfers and returns the limbo id.
    let cargo_only = b.scenario_transfer(&[1], SIDE_ENEMY);
    assert_eq!(cargo_only, vec![1]);
    let sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
    assert_eq!(sides, vec![(1, SIDE_ENEMY), (2, SIDE_PLAYER)]);

    // Merge on-map + cargo hits, sorted unique.
    let merged = b.scenario_transfer(&[4, 2, 99], SIDE_ALLY);
    assert_eq!(merged, vec![2, 4]);
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ALLY);
    let sides: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
    assert_eq!(sides, vec![(1, SIDE_ENEMY), (2, SIDE_ALLY)]);

    assert!(b.unload(3));
    assert_eq!(b.units[b.index_of(1).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_ALLY);
    assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));
}

#[test]
fn damage_hits_cell_and_footprint_without_forged_shots() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 3, 0),
        ],
        open_map(6, 2),
    );
    assert!(b.reserve_structure(2, 2, 1));
    b.scenario_damage(1, 0, 40);
    assert_eq!(
        b.units[b.index_of(1).unwrap()].hp,
        default_hp(KIND_INFANTRY)
    );
    b.set_campaign(true);

    let before = b.units[b.index_of(1).unwrap()].hp;
    b.scenario_damage(1, 0, 40);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);
    assert!(b.shots().is_empty());
    assert!(b.hits().is_empty());

    // Footprint cell (4,0) covers building anchored at (3,0) with w=2.
    let bhp = b.units[b.index_of(2).unwrap()].hp;
    b.scenario_damage(4, 0, 25);
    assert_eq!(b.units[b.index_of(2).unwrap()].hp, bhp - 25);

    b.scenario_damage(1, 0, 0);
    b.scenario_damage(1, 0, -5);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);

    // Lethal damage removes the unit and frees the cell.
    b.scenario_damage(1, 0, 10_000);
    assert!(b.index_of(1).is_none());
    assert!(b.reinforce(u(5, SIDE_PLAYER, KIND_INFANTRY, 1, 0)));
}

#[test]
fn scenario_damage_health_pending_promotes_next_tick_not_early() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 2),
    );
    b.set_campaign(true);
    let ui = b.index_of(1).unwrap();
    b.units[ui].hp = 80;
    let max = b.unit_max_hp(ui);

    // Post-observe script damage: readable stays empty until next advance.
    b.scenario_damage(1, 0, 30);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, 50);
    assert!(
        b.campaign_health_changes().is_empty(),
        "pending must not surface before next tick cleanup"
    );
    assert!(b.hits().is_empty());
    assert!(b.shots().is_empty());

    // Second script hit before promote must not duplicate or drop the first.
    b.scenario_damage(1, 0, 10);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, 40);

    b.tick();
    let ch = b.campaign_health_changes();
    assert_eq!(ch.len(), 2, "both pending entries promoted once");
    assert_eq!(ch[0], (1, 80.min(max), 50.min(max), max, false));
    assert_eq!(ch[1], (1, 50.min(max), 40.min(max), max, false));

    // Next cleanup clears the promoted buffer; no replay.
    b.tick();
    assert!(b.campaign_health_changes().is_empty());
}

#[test]
fn scenario_damage_non_campaign_creates_no_health_events() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    let before = b.units[b.index_of(1).unwrap()].hp;
    b.scenario_damage(1, 0, 40);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, before);
    assert!(b.campaign_health_changes().is_empty());
}

#[test]
fn scenario_bridge_cell_damage_gates_and_empty_cell_path() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 0)],
        open_map(4, 1),
    );
    // Non-campaign / ended: no bridge collapse.
    assert!(!b.scenario_bridge_cell_damage(1, 0));
    b.set_campaign(true);
    assert!(!b.scenario_bridge_cell_damage(-1, 0));
    // Empty cell with no piece: source-free no-op (no forged attacker / Destroyed).
    b.clear_campaign_events();
    b.scenario_damage(1, 0, 50);
    assert!(b.campaign_events().is_empty());
    assert!(!b.scenario_bridge_cell_damage(1, 0));
}

#[test]
fn scenario_bridge_cell_damage_hits_deck_and_syncs_passability() {
    use super::super::overlay_ids;
    let mut b = Battle::new(
        6,
        2,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 5, 0)],
        open_map(6, 2),
    );
    b.set_campaign(true);
    // Mid-span wood piece (not a head): first hit halves, second collapses.
    assert!(b.field_add_bridge(2, 0, overlay_ids::LOW_WOOD_MIN + 8, 100));
    assert!(b.terrain_passable(2, 0, MOBILITY_LAND));
    assert!(
        !b.scenario_bridge_cell_damage(2, 0),
        "first hit only damages"
    );
    let pieces = b.field_bridge_pieces();
    let hp = pieces
        .iter()
        .find(|p| p.x == 2 && p.y == 0)
        .map(|p| p.hp)
        .unwrap_or(0);
    assert_eq!(hp, 50);
    assert!(b.scenario_bridge_cell_damage(2, 0), "second hit collapses");
    let collapsed = b
        .field_bridge_pieces()
        .iter()
        .find(|p| p.x == 2 && p.y == 0)
        .map(|p| p.hp == 0)
        .unwrap_or(true);
    assert!(collapsed);
    // Collapse clears the terrain deck; empty-cell script path stays source-free.
    b.clear_campaign_events();
    b.scenario_damage(2, 0, 50);
    assert!(b.campaign_events().is_empty());
}

#[test]
fn scenario_damage_empty_cell_collapses_bridge_via_deck() {
    use super::super::overlay_ids;
    let mut b = Battle::new(
        4,
        1,
        vec![u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0)],
        open_map(4, 1),
    );
    b.set_campaign(true);
    assert!(b.field_add_bridge(1, 0, overlay_ids::LOW_WOOD_MIN + 8, 80));
    // Occupancy empty → scenario_damage forwards to bridge deck.
    b.scenario_damage(1, 0, 1);
    let hp = b
        .field_bridge_pieces()
        .iter()
        .find(|p| p.x == 1 && p.y == 0)
        .map(|p| p.hp)
        .unwrap_or(0);
    assert_eq!(hp, 40, "empty-cell script damage half-hits the deck");
    b.scenario_damage(1, 0, 1);
    let dead = b
        .field_bridge_pieces()
        .iter()
        .find(|p| p.x == 1 && p.y == 0)
        .map(|p| p.hp == 0)
        .unwrap_or(true);
    assert!(
        dead,
        "second empty-cell hit collapses through real bridge layer"
    );
}

#[test]
fn scenario_damage_lethal_records_unsourced_destroyed_and_frees_cell() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 2),
    );
    b.set_campaign(true);
    let before = b.units[b.index_of(1).unwrap()].hp;
    b.clear_campaign_events();

    // Non-lethal: HP drops, no Destroyed / Deleted.
    b.scenario_damage(1, 0, 40);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, before - 40);
    assert!(b.campaign_events().is_empty());

    b.clear_campaign_events();
    b.scenario_damage(1, 0, 10_000);
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Destroyed { id: 1, attacker: 0 }],
        "script cell kill is unsourced Destroyed, never Deleted"
    );
    assert!(
        !b.campaign_events()
            .iter()
            .any(|e| matches!(e, CampaignEvent::Deleted { .. }))
    );
    assert!(b.index_of(1).is_none());
    assert!(b.shots().is_empty());
    assert!(b.hits().is_empty());
    // Occupancy released so a new unit can enter the same cell.
    assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 1, 0)));
}

#[test]
fn scenario_damage_lethal_building_clears_footprint_and_events_once() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(2, SIDE_ENEMY, KIND_BASE, 3, 0),
            u(7, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
        ],
        open_map(6, 2),
    );
    b.set_campaign(true);
    assert!(b.reserve_structure(2, 2, 1));
    b.clear_campaign_events();

    // Hit via covered footprint cell (4,0), not only the anchor.
    b.scenario_damage(4, 0, 10_000);
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Destroyed { id: 2, attacker: 0 }]
    );
    assert_eq!(
        b.campaign_events()
            .iter()
            .filter(|e| matches!(e, CampaignEvent::Destroyed { id: 2, .. }))
            .count(),
        1,
        "one lethal application records Destroyed once"
    );
    assert!(b.index_of(2).is_none());
    assert!(!b.building_covers(2, 3, 0));
    assert!(!b.building_covers(2, 4, 0));
    // Both footprint cells free after prune.
    // reinforce_as requires fresh ids strictly above living max (here 7).
    assert!(b.reinforce(u(8, SIDE_PLAYER, KIND_INFANTRY, 3, 0)));
    assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0)));
}

#[test]
fn teleport_places_descending_without_overlap_and_gates() {
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(3, SIDE_PLAYER, KIND_BASE, 6, 6),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        ],
        open_map(8, 8),
    );
    assert!(b.set_mobility(4, MOBILITY_FLY));
    assert!(
        b.scenario_teleport(4, 4, 60, |id| [1, 2].contains(&id))
            .is_empty()
    );

    b.set_campaign(true);
    assert!(
        b.scenario_teleport(-1, 0, 60, |id| [1, 2].contains(&id))
            .is_empty()
    );
    assert!(
        b.scenario_teleport(99, 99, 60, |id| [1, 2].contains(&id))
            .is_empty()
    );

    let i1 = b.index_of(1).unwrap();
    b.agents[i1].order = Order::Move { x: 7, y: 7 };
    b.agents[i1].retaliate = true;

    let moved = b.scenario_teleport(4, 4, 60, |id| [1, 2, 3, 4, 99].contains(&id));
    assert_eq!(moved, vec![2, 1], "id descending; skip base/flyer/missing");
    assert!(b.scenario_teleport(1, 1, 60, |_| true).is_empty());
    for _ in 0..60 {
        b.tick();
        assert!(b.in_chrono_transition(1));
        assert!(b.status_invulnerable(1));
        let p1 = b.units[b.index_of(1).unwrap()];
        assert_eq!((p1.x, p1.y), (0, 0));
    }
    b.tick();
    assert!(!b.status_invulnerable(1));
    let p1 = b.units[b.index_of(1).unwrap()];
    let p2 = b.units[b.index_of(2).unwrap()];
    assert_eq!((p2.x, p2.y), (4, 4), "highest id takes the waypoint");
    assert_eq!((p1.x, p1.y), (5, 3));
    assert_eq!(
        b.combat_visuals()
            .iter()
            .filter(|v| matches!(v.kind, CombatVisualKind::WarpOut(_)))
            .count(),
        2
    );
    assert_eq!(
        b.combat_visuals()
            .iter()
            .filter(|v| matches!(
                v.kind,
                CombatVisualKind::WarpArrival {
                    defer_ring: true,
                    ..
                }
            ))
            .count(),
        2
    );
    assert_ne!((p1.x, p1.y), (p2.x, p2.y));
    assert!((p1.x - 4).abs().max((p1.y - 4).abs()) <= 10);
    assert_eq!(b.units[b.index_of(3).unwrap()].x, 6, "building stays");
    assert_eq!(b.units[b.index_of(4).unwrap()].x, 2, "flyer stays");
    assert!(b.order_idle(1));
    assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

    b.end_campaign(SIDE_PLAYER);
    let after = b.units[b.index_of(1).unwrap()];
    assert!(b.scenario_teleport(0, 0, 60, |id| id == 1).is_empty());
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (after.x, after.y)
    );
}

fn settle_warp(b: &mut Battle) {
    for _ in 0..Battle::CHRONO_TRANSIT_TICKS {
        b.tick();
    }
}

#[test]
fn teleport_keeps_planned_cells_across_orders_and_roster_compaction() {
    let mut b = Battle::new(
        20,
        15,
        (1..=14)
            .map(|id| u(id, SIDE_PLAYER, KIND_TANK, id as i32, 1))
            .collect(),
        open_map(20, 15),
    );
    b.set_campaign(true);
    let order = b.scenario_teleport(10, 9, 5, |_| true);
    assert_eq!(order, (1..=14).rev().collect::<Vec<_>>());
    b.order_stop(&[1, 2]);
    b.move_to(&[3, 4], 7, 7);
    let hp = b.units[2].hp;
    assert_eq!(b.power_damage(3, hp, 0, SIDE_ENEMY, false), 0);
    b.scenario_destroy(&[7]);
    settle_warp(&mut b);
    // Removing a member must not renumber the destinations of its neighbours.
    let offsets = [
        (0, 0),
        (1, -1),
        (0, -1),
        (-1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
        (-1, -2),
        (0, -2),
        (1, -2),
        (-2, -1),
        (2, -1),
    ];
    for (id, (dx, dy)) in order.into_iter().zip(offsets) {
        if id == 7 {
            assert!(b.index_of(id).is_none());
            continue;
        }
        let u = b.units[b.index_of(id).unwrap()];
        assert_eq!((u.x, u.y), (10 + dx, 9 + dy), "{id}");
    }
}

#[test]
fn teleport_retries_a_newly_occupied_site_and_only_then_uses_recovery() {
    let planned = |x| {
        let mut b = Battle::new(
            12,
            12,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 3, 8),
                u(2, SIDE_PLAYER, KIND_BASE, 3, 4),
            ],
            open_map(12, 12),
        );
        b.set_campaign(true);
        assert_eq!(b.scenario_teleport(x, 4, 5, |id| id == 1), [1]);
        b
    };
    let mut b = planned(7);
    assert_ne!(b.sync_stamp(), planned(8).sync_stamp());
    assert!(b.reserve_structure(2, 5, 3));
    assert!(b.set_factory_apron(2));
    settle_warp(&mut b);
    assert_eq!((b.units[0].x, b.units[0].y), (3, 8));
    assert!(b.status_invulnerable(1));
    b.tick();
    assert_eq!((b.units[0].x, b.units[0].y), (6, 3));
    assert!(!b.status_invulnerable(1));
    for _ in 0..5 {
        assert!(b.in_chrono_transition(1));
        b.tick();
    }
    assert!(!b.in_chrono_transition(1));
    assert_eq!(b.scenario_teleport(8, 8, 5, |id| id == 1), [1]);
    settle_warp(&mut b);
    assert_eq!((b.units[0].x, b.units[0].y), (8, 8));
    b.tick();
    assert!(
        !b.in_chrono_transition(1),
        "a prior redirect has no effect here"
    );
}

#[test]
fn teleport_skips_blocked_cells_and_keeps_cargo_with_carrier() {
    let mut blocked = open_map(5, 5);
    // Seal the waypoint; spiral must step to a free neighbor.
    blocked[2 * 5 + 2] = true;
    let mut b = Battle::new(
        5,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 4),
        ],
        blocked,
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));

    let moved = b.scenario_teleport(2, 2, 60, |id| [3, 1, 2].contains(&id));
    assert_eq!(moved, vec![3], "cargo ids do not teleport alone");
    settle_warp(&mut b);
    let tank = b.units[b.index_of(3).unwrap()];
    assert_ne!((tank.x, tank.y), (2, 2), "blocked waypoint skipped");
    assert!((tank.x - 2).abs().max((tank.y - 2).abs()) <= 10);
    assert!(b.is_carried(1));
    assert!(b.is_carried(2));
    assert_eq!(b.carried_count(), 2);
}

#[test]
fn teleport_does_not_scan_beyond_transfer_radius() {
    let mut blocked = vec![true; 15];
    blocked[13] = false;
    blocked[14] = false;
    let mut b = Battle::new(
        15,
        1,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 14, 0)],
        blocked,
    );
    b.set_campaign(true);
    assert!(b.scenario_teleport(0, 0, 60, |id| id == 1).is_empty());
    assert_eq!(b.units[b.index_of(1).unwrap()].x, 14);
}

#[test]
fn teleport_stops_when_local_spiral_is_full() {
    // Only two land-passable cells exist near the waypoint; third unit stays put.
    let mut blocked = vec![true; 25];
    blocked[2 * 5 + 2] = false;
    blocked[5 + 2] = false;
    let mut b = Battle::new(
        5,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
        ],
        blocked,
    );
    b.set_campaign(true);
    let moved = b.scenario_teleport(2, 2, 60, |id| [1, 2, 3].contains(&id));
    assert_eq!(
        moved,
        vec![3, 2],
        "land spiral stops when local pocket is full"
    );
    settle_warp(&mut b);
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (0, 0)
    );
    let a = b.units[b.index_of(3).unwrap()];
    let c = b.units[b.index_of(2).unwrap()];
    assert_eq!((a.x, a.y), (2, 2));
    assert_eq!((c.x, c.y), (2, 1));
}

#[test]
fn teleport_mixed_land_sea_consumes_one_shared_cursor() {
    let w = 8;
    let h = 8;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(5, SIDE_PLAYER, KIND_TANK, 0, 1),
        ],
        open_map(w, h),
    );
    b.set_surfaces(open_map(w, h), open_map(w, h));
    assert!(b.set_mobility(1, MOBILITY_LAND));
    assert!(b.set_mobility(2, MOBILITY_LAND));
    assert!(b.set_mobility(5, MOBILITY_WATER));
    b.set_campaign(true);

    let land = b.index_of(1).unwrap();
    b.agents[land].order = Order::Move { x: 7, y: 7 };
    b.agents[land].retaliate = true;
    let ship = b.index_of(5).unwrap();
    b.agents[ship].order = Order::Move { x: 6, y: 6 };
    b.agents[ship].retaliate = true;

    let moved = b.scenario_teleport(4, 4, 60, |id| [1, 2, 5].contains(&id));
    assert!(moved.is_empty());
    assert!(!b.order_idle(1));
    assert!(b.agents[land].retaliate);
    assert!(!b.order_idle(5));
    assert!(b.agents[ship].retaliate);

    let mut water = open_map(w, h);
    water[3 * 8 + 5] = true;
    b.set_surfaces(water, open_map(w, h));
    let moved = b.scenario_teleport(4, 4, 60, |_| true);
    assert_eq!(moved, vec![5, 2, 1]);
    settle_warp(&mut b);
    for (id, pos) in [(5, (5, 3)), (2, (4, 3)), (1, (3, 3))] {
        let u = b.units[b.index_of(id).unwrap()];
        assert_eq!((u.x, u.y), pos);
    }
}

#[test]
fn heal_base_fills_living_building_without_gates_bypass() {
    let mut b = Battle::new(
        4,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 2),
    );
    assert!(b.reserve_structure(1, 2, 1));
    let max = default_hp(KIND_BASE);
    let ui = b.index_of(1).unwrap();
    b.units[ui].hp = max / 2;
    assert!(!b.scenario_heal_base(1));

    b.set_campaign(true);
    assert!(b.scenario_heal_base(1));
    assert_eq!(b.units[ui].hp, max);
    assert!(!b.scenario_heal_base(2), "infantry rejected");
    assert!(!b.scenario_heal_base(99));

    b.units[ui].hp = 1;
    b.end_campaign(SIDE_PLAYER);
    assert!(!b.scenario_heal_base(1));
    assert_eq!(b.units[ui].hp, 1);
}

#[test]
fn heal_mobile_rejects_full_hp_and_invalid_targets() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_BASE, 2, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 5, 0),
        ],
        open_map(6, 2),
    );
    assert!(b.reserve_structure(2, 2, 1));
    let max = default_hp(KIND_INFANTRY);
    let ui = b.index_of(1).unwrap();
    assert_eq!(b.units[ui].hp, max);
    assert!(!b.heal_mobile(1, 5), "full hp is no-op");
    assert_eq!(b.units[ui].hp, max);

    assert!(!b.heal_mobile(1, 0));
    assert!(!b.heal_mobile(1, -3));
    assert!(!b.heal_mobile(99, 10));
    assert!(!b.heal_mobile(2, 10), "building rejected");

    let dead = b.index_of(3).unwrap();
    b.units[dead].hp = 0;
    assert!(!b.heal_mobile(3, 10), "dead rejected");
}

#[test]
fn heal_mobile_restores_damaged_up_to_max_without_side_effects() {
    let mut b = Battle::new(
        6,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 2),
    );
    let max = default_hp(KIND_INFANTRY);
    let ui = b.index_of(1).unwrap();
    b.units[ui].hp = max / 2;
    b.agents[ui].order = Order::Attack { target: 2 };
    b.agents[ui].retaliate = true;
    let side = b.units[ui].side;
    let credits_before = b.credits();

    assert!(b.heal_mobile(1, 10));
    assert_eq!(b.units[ui].hp, max / 2 + 10);
    assert_eq!(b.units[ui].side, side);
    assert_eq!(b.agents[ui].order, Order::Attack { target: 2 });
    assert!(b.agents[ui].retaliate);
    assert_eq!(b.credits(), credits_before);

    // Cap at unit_max_hp; still reports a change when some HP was applied.
    b.units[ui].hp = max - 3;
    assert!(b.heal_mobile(1, 50));
    assert_eq!(b.units[ui].hp, max);
    assert_eq!(b.agents[ui].order, Order::Attack { target: 2 });
    assert_eq!(b.units[ui].side, side);

    assert!(!b.heal_mobile(1, 1), "already at cap");
    assert_eq!(b.units[ui].hp, max);
}

#[test]
fn damage_prefers_ground_over_stacked_air() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.set_campaign(true);
    let g = b.index_of(1).unwrap();
    let a = b.index_of(2).unwrap();
    b.units[g].hp = 80;
    b.units[a].hp = 80;
    b.scenario_damage(1, 0, 30);
    assert_eq!(b.units[b.index_of(1).unwrap()].hp, 50, "ground preferred");
    assert_eq!(
        b.units[b.index_of(2).unwrap()].hp,
        80,
        "air spared while ground lives"
    );
}

#[test]
fn damage_hits_air_when_ground_layer_empty() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.set_campaign(true);
    let a = b.index_of(2).unwrap();
    b.units[a].hp = 70;
    b.scenario_damage(1, 0, 25);
    assert_eq!(b.units[b.index_of(2).unwrap()].hp, 45);
}

#[test]
fn teleport_claims_ground_under_flyer_without_moving_air() {
    let mut b = Battle::new(
        6,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 3, 3),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
        ],
        open_map(6, 6),
    );
    assert!(b.set_mobility(4, MOBILITY_FLY));
    b.set_campaign(true);
    let flyer_before = b.units[b.index_of(4).unwrap()];
    let moved = b.scenario_teleport(3, 3, 60, |id| id == 1);
    assert_eq!(moved, vec![1]);
    settle_warp(&mut b);
    let land = b.units[b.index_of(1).unwrap()];
    let flyer = b.units[b.index_of(4).unwrap()];
    assert_eq!((land.x, land.y), (3, 3), "ground may share flyer cell");
    assert_eq!(
        (flyer.x, flyer.y),
        (flyer_before.x, flyer_before.y),
        "flyer must stay put"
    );
    assert_eq!(b.agents[b.index_of(4).unwrap()].mobility, MOBILITY_FLY);
}

#[test]
fn recall_worker_rejects_unreachable_oob_occupied_and_non_worker() {
    let mut blocked = open_map(6, 4);
    blocked[6 + 3] = true; // (3,1) impassable — y*w+x with y=1,w=6
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        blocked,
    );
    b.set_worker(1, true);
    let ui = b.index_of(1).unwrap();
    b.agents[ui].order = Order::Move { x: 5, y: 0 };
    b.agents[ui].retaliate = true;

    assert!(!b.recall_worker(1, 3, 1), "blocked terrain");
    assert!(!b.recall_worker(1, -1, 0), "out of bounds");
    assert!(!b.recall_worker(1, 99, 0), "out of bounds far");
    assert!(!b.recall_worker(1, 2, 0), "occupied ground");
    assert!(!b.recall_worker(3, 1, 1), "non-worker");
    assert!(!b.recall_worker(99, 1, 1), "missing id");
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (0, 0)
    );
    assert_eq!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Move { x: 5, y: 0 },
        "failure must not clear orders"
    );
    assert!(b.agents[b.index_of(1).unwrap()].retaliate);
}

#[test]
fn recall_worker_places_exact_cell_clears_orders_skirmish_and_campaign() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    b.set_worker(1, true);
    let ui = b.index_of(1).unwrap();
    b.agents[ui].order = Order::Attack { target: 9 };
    b.agents[ui].retaliate = true;

    // Skirmish (non-campaign) exact recall.
    assert!(b.recall_worker(1, 3, 2));
    let p = b.units[b.index_of(1).unwrap()];
    assert_eq!((p.x, p.y), (3, 2));
    assert!(b.order_idle(1));
    assert!(!b.agents[b.index_of(1).unwrap()].retaliate);

    // Same cell rejected; unit stays.
    assert!(!b.recall_worker(1, 3, 2));
    let events = b.combat_visuals();
    assert_eq!(events.len(), 2, "a rejected recall must not emit effects");
    assert_eq!((events[0].x, events[0].y), (0, 0));
    assert_eq!((events[1].x, events[1].y), (3, 2));
    assert!(events.iter().all(|event| event.tick == b.tick_count()));
    assert!(matches!(events[0].kind, CombatVisualKind::WarpOut(_)));
    assert!(matches!(
        events[1].kind,
        CombatVisualKind::WarpArrival {
            defer_ring: false,
            ..
        }
    ));
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (3, 2)
    );

    // Campaign path also works; shares flyer cell without moving air.
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.set_campaign(true);
    let flyer_before = b.units[b.index_of(2).unwrap()];
    assert!(b.recall_worker(1, 1, 0));
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (1, 0)
    );
    assert_eq!(
        (
            b.units[b.index_of(2).unwrap()].x,
            b.units[b.index_of(2).unwrap()].y
        ),
        (flyer_before.x, flyer_before.y),
        "air layer preserved"
    );

    // Ended battle rejects further recall.
    b.end_campaign(SIDE_PLAYER);
    assert!(!b.recall_worker(1, 4, 1));
    assert_eq!(
        (
            b.units[b.index_of(1).unwrap()].x,
            b.units[b.index_of(1).unwrap()].y
        ),
        (1, 0)
    );
}

#[test]
fn recall_worker_blocks_arbitrary_teleport_and_ineligible_modes() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 2, 0),
            u(4, SIDE_PLAYER, KIND_BASE, 4, 0),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(6, SIDE_PLAYER, KIND_TANK, 1, 1),
            u(7, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    b.set_worker(1, true);
    assert!(b.set_mobility(2, MOBILITY_FLY));
    b.set_worker(2, true);
    assert!(b.set_mobility(3, MOBILITY_WATER));
    b.set_worker(3, true);
    assert!(b.set_mobility(5, MOBILITY_AMPHIBIOUS));
    b.set_worker(5, true);
    b.set_worker(6, true);
    // Adjacent embark into limbo; carried ids leave the roster.
    assert!(b.board(&[(6, 1)], 7, 1, 1));
    assert!(b.is_carried(6));
    assert!(b.index_of(6).is_none());

    // Non-worker cannot exact-jump; scenario_teleport stays campaign-gated.
    assert!(!b.recall_worker(9, 3, 1));
    assert!(b.scenario_teleport(3, 1, 60, |id| id == 9).is_empty());
    assert_eq!(
        (
            b.units[b.index_of(9).unwrap()].x,
            b.units[b.index_of(9).unwrap()].y
        ),
        (5, 3)
    );

    assert!(!b.recall_worker(2, 3, 1), "flyer rejected");
    assert!(!b.recall_worker(3, 3, 1), "water-only rejected");
    assert!(!b.recall_worker(4, 3, 1), "building rejected");
    assert!(!b.recall_worker(6, 3, 1), "carried rejected");

    // Amphibious worker may land on an exact free cell.
    assert!(b.recall_worker(5, 3, 2));
    assert_eq!(
        (
            b.units[b.index_of(5).unwrap()].x,
            b.units[b.index_of(5).unwrap()].y
        ),
        (3, 2)
    );
}

#[test]
fn eliminate_skirmish_owner_rejects_unconfigured_and_foreign_list() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_BASE, 2, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            u(4, SIDE_ENEMY, KIND_BASE, 6, 0),
        ],
        open_map(8, 3),
    );
    assert!(b.reserve_structure(2, 1, 1));
    assert!(b.reserve_structure(4, 1, 1));

    // Unconfigured seats: full no-op.
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[4]);
    assert_eq!(b.units[b.index_of(3).unwrap()].side, SIDE_ENEMY);
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_ENEMY);
    assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));

    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    // Foreign building in the neutral list must not flip the player's wall.
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[2, 4]);
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_PLAYER,
        "non-own list entry ignored"
    );
    assert_eq!(b.units[b.index_of(4).unwrap()].side, SIDE_NEUTRAL);
    assert!(b.index_of(3).is_none(), "enemy mobile cleared");
    assert!(b.index_of(1).is_some_and(|i| b.units[i].hp > 0));
}

#[test]
fn eliminate_skirmish_owner_walls_neutral_and_frees_cells() {
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(6, 3),
    );
    assert!(b.reserve_structure(2, 2, 1));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

    b.eliminate_skirmish_owner(SIDE_ENEMY, &[2]);
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_NEUTRAL,
        "wall listed for return becomes neutral"
    );
    assert!(b.units[b.index_of(2).unwrap()].hp > 0);
    assert!(b.index_of(3).is_none());
    // Freed infantry cell accepts a reinforce.
    assert!(b.reinforce(u(9, SIDE_PLAYER, KIND_INFANTRY, 4, 0)));
}

#[test]
fn eliminate_skirmish_owner_neutralizes_own_cargo_only() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 1, 2),
            u(9, SIDE_PLAYER, KIND_INFANTRY, 6, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 3, 4, 1));
    assert!(b.scenario_board_one(SIDE_ENEMY, 2, 1, 3, 4, 1));
    // Simulate mixed limbo ownership without relaxing campaign board gates.
    let _ = b.scenario_cargo(&[1], Some(SIDE_PLAYER));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

    b.eliminate_skirmish_owner(SIDE_PLAYER, &[]);
    assert!(b.index_of(9).is_none(), "on-map player cleared");
    let cargo: Vec<_> = b.passengers().map(|(_, u)| (u.id, u.side)).collect();
    assert_eq!(
        cargo,
        vec![(1, SIDE_NEUTRAL), (2, SIDE_ENEMY)],
        "only eliminated-side passenger flips; peer rider stays"
    );
    assert!(
        b.index_of(3).is_some_and(|i| b.units[i].hp > 0),
        "foreign carrier survives"
    );
}

#[test]
fn elimination_does_not_eject_or_draw_passengers_in_a_destroyed_carrier() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_ENEMY, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 1, 2),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 5, 1),
        ],
        open_map(6, 4),
    );
    assert!(b.scenario_board_one(SIDE_ENEMY, 1, 1, 2, 4, 1));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[]);
    assert_eq!(b.carried_count(), 0);
    assert!(b.index_of(1).is_none() && b.index_of(2).is_none());
    assert_eq!(b.combat_visuals().len(), 1);
    assert_eq!(b.combat_visuals()[0].target, 2);
}

#[test]
fn skirmish_elimination_uses_the_same_footprint_and_sequences_as_forced_destruction() {
    let mut b = Battle::new(
        12,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 3, 2),
            u(2, SIDE_ENEMY, KIND_BASE, 4, 2),
            u(3, SIDE_ENEMY, KIND_BASE, 7, 2),
            u(4, SIDE_ENEMY, KIND_TANK, 9, 2),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 10, 2),
        ],
        open_map(12, 6),
    );
    assert!(b.reserve_structure(2, 2, 2));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    b.set_combat_damage(crate::battle::CombatDamage {
        c4_infantry_death: 2,
        ..Default::default()
    });
    b.set_loss_profiles(
        [(
            1,
            crate::combat::debris::Profile {
                explosions: 4,
                force_last: true,
                explosions_ticks: vec![5, 0, 5, 5],
                ..Default::default()
            },
        )]
        .into(),
    );
    for id in [2, 4] {
        assert!(b.configure_abilities(
            id,
            crate::battle::UnitAbilityBind {
                type_key: 1,
                ..Default::default()
            }
        ));
    }
    let survivor = b.units[0];
    let center = b.object_center_256(1);
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[3]);
    assert_eq!(b.units[0], survivor);
    assert_eq!(b.units[1].side, SIDE_NEUTRAL);
    assert!(b.impacts().is_empty() && b.hits().is_empty());
    let events = b.combat_visuals();
    assert_eq!(events.len(), 3);
    assert_eq!((events[0].target, events[0].footprint), (2, (2, 2)));
    let building = b.combat_loss(2).unwrap();
    assert_eq!(building.origin, center);
    assert_eq!(building.bursts.len(), 4);
    assert_eq!(building.explosion, Some(building.bursts[0].index));
    for (slot, burst) in building.bursts.iter().enumerate() {
        let cell = [4 + slot as i32 % 2, 2 + slot as i32 / 2];
        assert!((burst.position[0] - cell[0] * 256).abs() <= 64);
        assert!((burst.position[1] - cell[1] * 256).abs() <= 64);
        assert!(burst.delay <= 3);
        assert!(burst.index < 4);
        assert_ne!(burst.animation_id, 0);
    }
    let vehicle = b.combat_loss(4).unwrap();
    assert_eq!(vehicle.explosion, Some(3));
    assert!(vehicle.bursts.is_empty() && vehicle.pieces.is_empty());
    assert_eq!((events[1].target, events[1].x, events[1].y), (4, 9, 2));
    assert!(matches!(
        events[2].kind,
        CombatVisualKind::InfantryDeath { code: 2, .. }
    ));
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[]);
    assert_eq!(b.combat_visuals().len(), 3);
}

#[test]
fn skirmish_elimination_detonates_only_armed_casualties_and_never_twice() {
    for armed in [false, true] {
        let mut b = Battle::new(
            12,
            6,
            vec![
                u(1, SIDE_ENEMY, KIND_TANK, 3, 2),
                u(2, SIDE_PLAYER, KIND_TANK, 5, 2),
                u(3, SIDE_ENEMY, KIND_TANK, 4, 2),
                u(4, SIDE_PLAYER, KIND_TANK, 10, 2),
            ],
            open_map(12, 6),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        b.manage_skirmish_end();
        for id in [1, 2, 3] {
            assert!(b.configure_abilities(
                id,
                crate::battle::UnitAbilityBind {
                    type_key: 2,
                    explodes: armed && id != 2,
                    ..Default::default()
                }
            ));
        }
        let payload = crate::battle::CrashPayload {
            blast: Blast {
                affects_allies: true,
                ..absolute(2000, 3 * 256, 1000)
            },
            radiation: Some((500, 768)),
            ..Default::default()
        };
        b.bind_death_payloads(2, 0, [Some(payload); 2]);
        b.eliminate_skirmish_owner(SIDE_ENEMY, &[]);
        assert!(b.index_of(1).is_none() && b.index_of(3).is_none());
        assert_eq!(b.index_of(2).is_none(), armed);
        assert!(b.index_of(4).is_some());
        assert_eq!(b.impacts().len(), if armed { 2 } else { 0 });
        assert_eq!(b.rad_site_level_at(3, 2) > 0, armed);
        assert_eq!(
            b.combat_visuals().iter().filter(|v| v.target == 3).count(),
            1
        );
        assert!(!b.hits().iter().any(|h| h.to == 1), "no direct attacker");
        let mut losses = b
            .drain_score_events()
            .filter_map(|event| match event {
                crate::battle::ScoreEvent::Destroyed { owner, killer, .. } => Some((owner, killer)),
                _ => None,
            })
            .collect::<Vec<_>>();
        losses.sort_unstable();
        let mut expected = vec![(SIDE_ENEMY, None); 2];
        if armed {
            expected.push((SIDE_PLAYER, Some(SIDE_ENEMY)));
        }
        expected.sort_unstable();
        assert_eq!(losses, expected, "only secondary hits have an attacker");
        b.eliminate_skirmish_owner(SIDE_ENEMY, &[]);
        assert_eq!(b.impacts().len(), if armed { 2 } else { 0 });
        assert!(b.drain_score_events().next().is_none());
    }
}

#[test]
fn defeat_respects_silent_ground_deaths_and_live_parachute_altitude() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 1),
            u(3, SIDE_ENEMY, KIND_TANK, 3, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    b.set_combat_damage(crate::battle::CombatDamage {
        c4_infantry_death: 0,
        ..Default::default()
    });
    assert!(
        b.release_paratrooper(
            u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 1),
            MOBILITY_LAND,
            0,
            600,
            true,
            &mut Default::default(),
        )
        .is_some()
    );
    let position = b.object_center_256(b.index_of(4).unwrap());
    b.eliminate_skirmish_owner(SIDE_ENEMY, &[]);
    assert_eq!(b.combat_visuals().len(), 2);
    assert_eq!(b.combat_visuals()[0].target, 3);
    assert!(b.combat_loss(3).is_none(), "no invented explosion slot");
    let passenger = b.combat_visuals()[1];
    assert_eq!(passenger.target, 4);
    assert!(matches!(
        passenger.kind,
        CombatVisualKind::InfantryDeath { code: 3, position: p, .. } if p == position
    ));
    assert_eq!(position[2], 600);
    assert!(!b.advance_paratrooper(4, 0));
}

#[test]
fn eliminate_skirmish_owner_batch_clears_marks_and_spares_others() {
    let mut b = Battle::new(
        12,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_BASE, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
            u(5, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
            u(6, SIDE_ENEMY, KIND_BASE, 6, 0),
            u(7, SIDE_ENEMY, KIND_TANK, 8, 0),
            u(8, 4, KIND_INFANTRY, 10, 0),
        ],
        open_map(12, 3),
    );
    assert!(b.reserve_structure(2, 1, 1));
    assert!(b.reserve_structure(6, 1, 1));
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
    assert!(b.control_links().next().is_none());

    b.eliminate_skirmish_owner(SIDE_ENEMY, &[6]);
    assert!(b.skirmish_eliminated(SIDE_ENEMY));
    assert!(!b.skirmish_eliminated(SIDE_PLAYER));
    assert!(!b.skirmish_eliminated(4));
    assert!(b.is_combatant(SIDE_ENEMY), "seat row kept after defeat");
    assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));

    assert!(b.index_of(3).is_none());
    assert!(b.index_of(4).is_none());
    assert!(b.index_of(5).is_none());
    assert!(b.index_of(7).is_none());
    assert_eq!(
        b.units[b.index_of(6).unwrap()].side,
        SIDE_NEUTRAL,
        "listed building batched to neutral"
    );
    assert!(b.units[b.index_of(6).unwrap()].hp > 0);
    assert_eq!(
        b.units[b.index_of(1).unwrap()].side,
        SIDE_PLAYER,
        "other combatant spared"
    );
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    assert!(b.index_of(1).is_some_and(|i| b.units[i].hp > 0));
    assert_eq!(b.units[b.index_of(8).unwrap()].side, 4);
    assert!(b.index_of(8).is_some_and(|i| b.units[i].hp > 0));
}

#[test]
fn eliminate_skirmish_owner_with_control_link_rechecks_restored_victim() {
    let mut b = Battle::new(
        8,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_BASE, 3, 0),
            u(4, SIDE_ENEMY, KIND_INFANTRY, 6, 0),
        ],
        open_map(8, 3),
    );
    assert!(b.reserve_structure(3, 1, 1));
    assert!(b.configure_special(
        1,
        Special {
            capacity: 1,
            ..Special::default()
        },
    ));
    let verses = [1000; 11];
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: 1,
            range_256: 5 * 256,
            damage: 1,
            rof: 12,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.control_fire(b.index_of(1).unwrap(), b.index_of(2).unwrap()));
    assert!(b.control_links().next().is_some());
    assert!(b.is_controlled(2));
    assert_eq!(b.units[b.index_of(2).unwrap()].side, SIDE_PLAYER);
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));

    b.eliminate_skirmish_owner(SIDE_PLAYER, &[3]);
    assert!(b.skirmish_eliminated(SIDE_PLAYER));
    assert!(b.index_of(1).is_none(), "controller cleared");
    assert!(
        b.control_links().next().is_none(),
        "link released with controller"
    );
    assert_eq!(
        b.units[b.index_of(2).unwrap()].side,
        SIDE_ENEMY,
        "restored victim not mis-killed after release"
    );
    assert!(b.units[b.index_of(2).unwrap()].hp > 0);
    assert_eq!(
        b.units[b.index_of(3).unwrap()].side,
        SIDE_NEUTRAL,
        "listed building neutralized under link path"
    );
    assert!(b.units[b.index_of(3).unwrap()].hp > 0);
    assert!(
        b.index_of(4).is_some_and(|i| b.units[i].hp > 0),
        "other combatant spared"
    );
}

#[test]
fn scenario_destroy_records_unsourced_destroyed_for_unit_and_cargo() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        6,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(5, SIDE_ENEMY, KIND_BASE, 4, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 2),
        ],
        open_map(6, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1)], 3, 4, 1));
    b.clear_campaign_events();

    b.scenario_destroy(&[3, 5]);
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Destroyed { id: 3, attacker: 0 },
            CampaignEvent::Destroyed { id: 5, attacker: 0 },
            CampaignEvent::Destroyed { id: 1, attacker: 0 },
        ],
        "script kill is unsourced; passenger inherits carrier attacker 0"
    );
    assert!(b.index_of(1).is_none());
    assert!(b.index_of(3).is_none());
    assert!(b.index_of(5).is_none());

    // Non-campaign must not grow the buffer.
    let mut plain = Battle::new(
        3,
        1,
        vec![u(7, SIDE_ENEMY, KIND_INFANTRY, 0, 0)],
        open_map(3, 1),
    );
    plain.scenario_destroy(&[7]);
    assert!(plain.campaign_events().is_empty());
    assert!(plain.index_of(7).is_some());
}

#[test]
fn scenario_destroy_listed_passenger_only_is_unsourced() {
    use super::super::CampaignEvent;
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(3, SIDE_PLAYER, KIND_TANK, 1, 2),
        ],
        open_map(5, 3),
    );
    b.set_campaign(true);
    assert!(b.board(&[(1, 1), (2, 1)], 3, 5, 1));
    b.clear_campaign_events();
    b.scenario_destroy(&[1]);
    assert_eq!(
        b.campaign_events(),
        &[CampaignEvent::Destroyed { id: 1, attacker: 0 }]
    );
    assert!(b.is_carried(2));
    assert!(b.index_of(3).is_some_and(|i| b.units[i].hp > 0));
}

#[test]
fn scripted_psychic_effects_distinguish_damage_and_berserk_without_a_firer() {
    use super::super::{StatusBind, WarheadEffects};
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 4),
        ],
        open_map(8, 8),
    );
    b.set_campaign(true);
    assert!(b.configure_special(
        1,
        Special {
            immune_psionic_weapons: true,
            ..Default::default()
        }
    ));
    assert!(b.configure_status(
        2,
        StatusBind {
            immune_psionics: true,
            ..Default::default()
        }
    ));
    let hp = b.units[0].hp;
    b.scenario_detonate(
        4,
        4,
        absolute(10, 512, 1000),
        WarheadEffects {
            psychedelic: true,
            ..Default::default()
        },
    );
    assert!(b.is_berserk(1));
    assert!(!b.is_berserk(2));
    assert_eq!((b.units[0].hp, b.units[1].hp), (hp, hp));
    b.scenario_detonate(
        4,
        4,
        absolute(10, 512, 1000),
        WarheadEffects {
            psychic_damage: true,
            ..Default::default()
        },
    );
    assert_eq!((b.units[0].hp, b.units[1].hp), (hp, hp - 10));
}
