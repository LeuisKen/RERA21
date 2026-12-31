use super::*;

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
    vec![false; (w * h) as usize]
}

#[test]
fn indexed_roster_matches_binary_search_across_gaps_and_removals() {
    let row = |id| u(id, SIDE_PLAYER, KIND_TANK, 0, 0);
    let check = |units: &[Unit]| {
        for id in (0..=130).chain([u32::MAX - 2, u32::MAX - 1, u32::MAX]) {
            assert_eq!(
                Unit::index_in_sorted(units, id),
                units.binary_search_by_key(&id, |unit| unit.id).ok(),
                "id {id}"
            );
        }
    };
    check(&[]);
    let mut units: Vec<_> = (2..=127).map(row).collect();
    check(&units);
    units.remove(0);
    units.remove(17);
    units.push(row(u32::MAX));
    check(&units);
    check(&[row(0), row(1), row(1), row(3), row(6), row(6)]);
    check(&[row(u32::MAX - 1), row(u32::MAX)]);
}

#[test]
fn default_hp_by_kind() {
    assert_eq!(default_hp(KIND_INFANTRY), 100);
    assert_eq!(default_hp(KIND_TANK), 240);
    assert_eq!(default_hp(KIND_BASE), 800);
}

#[test]
fn move_paths_around_block_and_ignores_enemy_and_base() {
    let w = 5;
    let h = 3;
    let mut blocked = open_map(w, h);
    blocked[w as usize + 1] = true;
    blocked[w as usize + 2] = true;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 4, 2),
        ],
        blocked,
    );
    let base_before = *b.units().iter().find(|x| x.id == 2).unwrap();
    let enemy_before = *b.units().iter().find(|x| x.id == 9).unwrap();
    b.move_to(&[1, 2, 9], 4, 1);
    // Infantry moves one cell every 5 ticks; path length ~6 needs headroom.
    for _ in 0..80 {
        b.tick();
    }
    let infantry = b.units().iter().find(|x| x.id == 1).unwrap();
    assert_eq!((infantry.x, infantry.y), (4, 1));
    let base = b.units().iter().find(|x| x.id == 2).unwrap();
    assert_eq!((base.x, base.y), (base_before.x, base_before.y));
    let enemy = b.units().iter().find(|x| x.id == 9).unwrap();
    assert_eq!((enemy.x, enemy.y), (enemy_before.x, enemy_before.y));
}

#[test]
fn multi_move_assigns_distinct_cells() {
    let w = 4;
    let h = 4;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(8, SIDE_ENEMY, KIND_BASE, 3, 3),
        ],
        open_map(w, h),
    );
    b.move_to(&[1, 2, 3], 2, 1);
    for _ in 0..60 {
        b.tick();
    }
    let mut cells: Vec<(i32, i32)> = b
        .units()
        .iter()
        .filter(|u| u.side == SIDE_PLAYER && u.kind == KIND_INFANTRY)
        .map(|u| (u.x, u.y))
        .collect();
    cells.sort();
    cells.dedup();
    assert_eq!(cells.len(), 3);
}

#[test]
fn lethal_vehicle_contact_uses_the_surface_and_flight_state() {
    use CombatVisualKind::{AirLoss, ShipSinking, VehicleDeath};
    for (mode, water, weighted, warping, height, expected) in [
        (MOBILITY_WATER, true, true, false, 0, ShipSinking),
        (MOBILITY_WATER, true, false, false, 0, VehicleDeath),
        (MOBILITY_WATER, true, true, true, 0, VehicleDeath),
        (MOBILITY_AMPHIBIOUS, false, true, false, 0, VehicleDeath),
        (
            MOBILITY_FLY,
            true,
            false,
            false,
            300,
            AirLoss { type_key: 0 },
        ),
        (MOBILITY_FLY, false, false, false, 0, VehicleDeath),
    ] {
        let mut b = Battle::new(
            2,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
            ],
            open_map(2, 1),
        );
        b.set_surfaces(vec![water, false], vec![]);
        assert!(b.set_mobility(1, mode));
        assert!(b.set_air_height(1, height));
        b.agents[0].naval.sinks_on_water = weighted;
        b.agents[0].naval.crashable = mode == MOBILITY_FLY;
        b.agents[0].warp_until = u32::from(warping);
        b.units[0].hp = 0;
        b.combat_fell(0, 1);
        b.cull_dead();
        assert_eq!(b.combat_visuals().len(), 1);
        assert_eq!(b.combat_visuals()[0].kind, expected, "mode={mode}");
        assert_eq!(
            b.sinking_hulls().len(),
            usize::from(expected == ShipSinking)
        );
    }
}

#[test]
fn lethal_vehicle_hit_survives_culling_but_removal_does_not_explode() {
    let mut target = u(2, SIDE_ENEMY, KIND_TANK, 1, 0);
    target.hp = 1;
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            target,
            u(3, SIDE_ENEMY, KIND_TANK, 3, 0),
        ],
        open_map(4, 1),
    );
    b.attack(&[1], 2);
    b.tick();
    assert!(b.index_of(2).is_none());
    let events = b.combat_visuals();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, CombatVisualKind::VehicleDeath);
    assert_eq!((events[0].target, events[0].x, events[0].y), (2, 1, 0));
    assert_eq!(events[0].tick, b.tick_count());
    let ui = b.index_of(3).unwrap();
    b.units[ui].hp = 0;
    b.tick();
    assert!(b.combat_visuals().is_empty());
}

#[test]
fn attack_damage_cooldown_death_and_winner() {
    let w = 3;
    let h = 1;
    let mut b = Battle::new(
        w,
        h,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 20,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(w, h),
    );
    b.attack(&[1], 2);
    // Immediate first shot — no player prep freeze.
    b.tick();
    assert!(b.units().iter().any(|u| u.id == 2 && u.hp == 8));
    assert_eq!(b.shots().len(), 1);
    assert_eq!(b.shots()[0].from, 1);
    assert_eq!(b.shots()[0].to, 2);
    // Cooldown prevents instant second shot.
    let hp_after = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, hp_after);
    for _ in 0..20 {
        b.tick();
        if b.winner().is_some() {
            break;
        }
    }
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
    assert!(b.units().iter().all(|u| u.side == SIDE_PLAYER));
    // Finished battles ignore further orders and ticks.
    let snap: Vec<_> = b.units().to_vec();
    b.move_to(&[1], 2, 0);
    b.tick();
    assert_eq!(b.units(), snap.as_slice());
}

#[test]
fn player_acts_immediately_enemy_aggro_waits() {
    let w = 6;
    let h = 1;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
        ],
        open_map(w, h),
    );
    let enemy_x0 = b.units().iter().find(|u| u.id == 2).unwrap().x;
    b.move_to(&[1], 1, 0);
    b.tick();
    // Player may move on the first tick (then waits move_period).
    let player = b.units().iter().find(|u| u.id == 1).unwrap();
    assert_eq!((player.x, player.y), (1, 0));
    // Enemy stays put through the aggro delay when unprovoked.
    for _ in 1..ENEMY_AGGRO_TICKS {
        b.tick();
    }
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().x, enemy_x0);
    let hp2 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    for _ in 0..40 {
        b.tick();
    }
    let enemy = b.units().iter().find(|u| u.id == 2);
    assert!(enemy.map(|e| e.x < enemy_x0 || e.hp < hp2).unwrap_or(true) || b.units().len() < 2);
}

#[test]
fn player_auto_retaliates_when_struck() {
    let w = 2;
    let h = 1;
    let mut b = Battle::new(
        w,
        h,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(w, h),
    );
    // Force enemy attack order before global aggro delay.
    if let Some(i) = b.units.iter().position(|u| u.id == 2) {
        b.agents[i].order = Order::Attack { target: 1 };
    }
    let player_hp = b.units().iter().find(|u| u.id == 1).unwrap().hp;
    for _ in 0..30 {
        b.tick();
        if b.units().iter().find(|u| u.id == 2).map(|u| u.hp) != Some(100) {
            break;
        }
    }
    let enemy_hp = b
        .units()
        .iter()
        .find(|u| u.id == 2)
        .map(|u| u.hp)
        .unwrap_or(0);
    let player_now = b
        .units()
        .iter()
        .find(|u| u.id == 1)
        .map(|u| u.hp)
        .unwrap_or(0);
    assert!(player_now < player_hp, "player should take damage");
    assert!(enemy_hp < 100, "player should retaliate");
}

#[test]
fn move_to_rejects_i32_extremes() {
    let mut b = Battle::new(
        3,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 2),
        ],
        open_map(3, 3),
    );
    b.move_to(&[1], i32::MAX, 1);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 0);
    b.move_to(&[1], 1, i32::MIN);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().y, 0);
}

#[test]
fn campaign_ground_spots_preserve_a_swap_and_both_center_codes() {
    let mut b = Battle::new(
        12,
        12,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 4),
            u(4, SIDE_PLAYER, KIND_INFANTRY, 4, 4),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 5, 4),
            u(6, SIDE_ENEMY, KIND_TANK, 11, 11),
        ],
        open_map(12, 12),
    );
    b.set_campaign(true);
    b.seed_infantry_spots(&[(1, 4), (2, 3), (3, 2), (4, 0), (5, 1)]);
    for (id, slot) in [(1, 4), (2, 3), (3, 2), (4, 0), (5, 0)] {
        assert_eq!(b.unit_sub_cell(id), Some(slot));
    }
    b.tick();
    b.seed_infantry_spots(&[(1, 0)]);
    assert_eq!(b.unit_sub_cell(1), Some(4));
}

#[test]
fn infantry_move_period_is_five_ticks() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        open_map(8, 1),
    );
    b.move_to(&[1], 7, 0);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 1);
    // Next four ticks: still on cell 1.
    for _ in 0..4 {
        b.tick();
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 1);
    }
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 2);
}

#[test]
fn tank_move_period_is_three_ticks() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        open_map(8, 1),
    );
    b.move_to(&[1], 7, 0);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 1);
    for _ in 0..2 {
        b.tick();
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 1);
    }
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().x, 2);
}

#[test]
fn move_cooldown_does_not_block_fire() {
    let mut b = Battle::new(
        2,
        1,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(2, 1),
    );
    // Saturate move cooldown while issuing an in-range attack.
    if let Some(i) = b.index_of(1) {
        b.agents[i].move_cooldown = 5;
    }
    b.attack(&[1], 2);
    b.tick();
    assert!(!b.shots().is_empty());
    assert!(b.units().iter().find(|u| u.id == 2).unwrap().hp < 100);
}

#[test]
fn units_sorted_on_spawn_and_stable_after_cull() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(5, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    let ids: Vec<u32> = b.units().iter().map(|u| u.id).collect();
    assert_eq!(ids, vec![1, 3, 5]);
    // Kill middle id via direct damage then cull path.
    if let Some(i) = b.index_of(3) {
        b.units[i].hp = 0;
    }
    b.cull_dead();
    let ids: Vec<u32> = b.units().iter().map(|u| u.id).collect();
    assert_eq!(ids, vec![1, 5]);
}

#[test]
fn production_hooks_into_tick_and_exposes_stock() {
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 6, 6),
        ],
        open_map(8, 8),
    );
    assert_eq!(b.produce(KIND_INFANTRY), Err("disabled"));
    assert!(!b.stock());
    b.enable_production(true);
    assert!(b.stock());
    assert_eq!(b.credits(), 2000);
    assert!(b.produce(KIND_INFANTRY).is_ok());
    assert_eq!(b.remaining(), 45);
    let n0 = b.units().len();
    for _ in 0..45 {
        b.tick();
    }
    assert!(b.queue().is_empty());
    assert!(b.units().len() > n0);
    assert!(b.units().windows(2).all(|w| w[0].id < w[1].id));
}

#[test]
fn set_campaign_clears_playerless_winner_and_blocks_auto_win() {
    let mut b = Battle::new(
        4,
        1,
        vec![u(1, SIDE_ENEMY, KIND_INFANTRY, 3, 0)],
        open_map(4, 1),
    );
    assert_eq!(b.winner(), Some(SIDE_ENEMY));
    b.set_campaign(true);
    assert_eq!(b.winner(), None);
    // Still no player after many ticks — campaign never auto-declares a winner.
    for _ in 0..40 {
        b.tick();
    }
    assert_eq!(b.winner(), None);
    assert!(b.reinforce(u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0)));
    for _ in 0..200 {
        b.tick();
    }
    assert_eq!(b.winner(), None);
}

#[test]
fn campaign_600_ticks_out_of_range_no_auto_growth() {
    let mut b = Battle::new(
        16,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 15, 0),
        ],
        open_map(16, 1),
    );
    b.set_campaign(true);
    b.enable_production(false);
    let n0 = b.units().len();
    let credits0 = b.credits();
    let p0 = *b.units().iter().find(|u| u.id == 1).unwrap();
    let e0 = *b.units().iter().find(|u| u.id == 2).unwrap();
    for _ in 0..600 {
        b.tick();
    }
    let player = b.units().iter().find(|u| u.id == 1).unwrap();
    let enemy = b.units().iter().find(|u| u.id == 2).unwrap();
    assert_eq!((player.x, player.y), (p0.x, p0.y));
    assert_eq!((enemy.x, enemy.y), (e0.x, e0.y));
    assert_eq!(b.units().len(), n0);
    assert_eq!(b.credits(), credits0);
    let enemy_i = b.index_of(2).unwrap();
    assert!(matches!(b.agents[enemy_i].order, Order::Idle));
}

#[test]
fn configure_unarmed_building_does_not_fire() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(3, 1),
    );
    let hp_before = b.units().iter().find(|u| u.id == 1).unwrap().hp;
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 1000,
            targets: TARGETS_ALL,
            range_256: 0,
            damage: 0,
            rof: 10,
            speed: 0,
            armor: 6, // wood
            verses: [1000; 11],
            secondary: None,
        },
    ));
    // configure must not rewrite current HP
    assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().hp, hp_before);
    b.attack(&[1], 2);
    for _ in 0..20 {
        b.tick();
    }
    assert!(b.shots().is_empty());
    assert_eq!(
        b.units().iter().find(|u| u.id == 2).unwrap().hp,
        default_hp(KIND_INFANTRY)
    );
}

#[test]
fn armor_verses_scale_configured_damage() {
    let mut b = Battle::new(
        2,
        1,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 200,
                kind: KIND_TANK,
            },
        ],
        open_map(2, 1),
    );
    let mut verses = [1000; 11];
    verses[5] = 250; // heavy armor takes 25%
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 40,
            rof: 8,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.configure(
        2,
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_ALL,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 5, // heavy
            verses: [1000; 11],
            secondary: None,
        },
    ));
    b.attack(&[1], 2);
    b.tick();
    // 40 * 250 / 1000 = 10
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, 190);
    assert_eq!(b.shots().len(), 1);
}

#[test]
fn side_ally_cannot_be_attacked_or_ordered_by_player() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ALLY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
        ],
        open_map(3, 1),
    );
    b.set_campaign(true);
    let ally_hp = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    let player_hp = b.units().iter().find(|u| u.id == 1).unwrap().hp;
    // Attack admission rejects non-enemy targets (ally is not a valid order).
    b.attack(&[1], 2);
    assert!(
        !matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Attack { target: 2 }
        ),
        "player must not accept a friendly-fire attack order on ally"
    );
    b.tick();
    assert_eq!(
        b.units().iter().find(|u| u.id == 2).unwrap().hp,
        ally_hp,
        "ally must ignore player attack orders"
    );
    // Campaign: in-range true enemies may shoot player forces; ally is never a target
    // and never fires. Do not require the shot buffer to be empty.
    assert!(
        b.shots().iter().any(|s| s.from == 3 && s.to == 1),
        "in-range enemy in engagement must actively shoot the player"
    );
    assert!(
        b.shots().iter().all(|s| s.to != 2),
        "no shot may be aimed at ally"
    );
    assert!(b.shots().iter().all(|s| s.from != 2), "ally must not fire");
    assert!(
        b.units().iter().find(|u| u.id == 1).unwrap().hp < player_hp,
        "enemy shot should damage the player"
    );
    let ally_x = b.units().iter().find(|u| u.id == 2).unwrap().x;
    b.move_to(&[2], 0, 0);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().x, ally_x);
    b.stop(&[2]);
    // Ally stays passive: no fire even if given an attack agent order.
    if let Some(i) = b.index_of(2) {
        b.agents[i].order = Order::Attack { target: 3 };
    }
    b.tick();
    assert!(b.shots().iter().all(|s| s.from != 2));
    // Forced player→ally attack still deals no damage and emits no ally-targeted shot.
    if let Some(i) = b.index_of(1) {
        b.agents[i].order = Order::Attack { target: 2 };
    }
    let ally_hp_after = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.tick();
    assert_eq!(
        b.units().iter().find(|u| u.id == 2).unwrap().hp,
        ally_hp_after,
        "player cannot damage ally even if an attack order slips through"
    );
    assert!(b.shots().iter().all(|s| s.to != 2));
}

#[test]
fn skirmish_auto_win_unchanged_without_campaign() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 1,
                y: 0,
                hp: 12,
                kind: KIND_INFANTRY,
            },
        ],
        open_map(3, 1),
    );
    b.attack(&[1], 2);
    for _ in 0..30 {
        b.tick();
        if b.winner().is_some() {
            break;
        }
    }
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
}

#[test]
fn land_and_water_mobility_are_mutually_exclusive() {
    let w = 5;
    let h = 1;
    // Cells: land, water, water, land, land.
    let mut water = open_map(w, h);
    water[1] = true;
    water[2] = true;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_TANK, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
        open_map(w, h),
    );
    b.set_surfaces(water, open_map(w, h));
    assert!(b.set_mobility(1, MOBILITY_LAND));
    assert!(b.set_mobility(2, MOBILITY_WATER));
    // Land unit cannot cross water to reach x=3.
    b.move_to(&[1], 3, 0);
    for _ in 0..80 {
        b.tick();
    }
    let land = b.units().iter().find(|u| u.id == 1).unwrap();
    assert_eq!(land.x, 0, "land must stop before water");
    // Water unit can slide along water but cannot step onto land at x=0 or x=3.
    b.move_to(&[2], 3, 0);
    for _ in 0..80 {
        b.tick();
    }
    let ship = b.units().iter().find(|u| u.id == 2).unwrap();
    assert!(
        ship.x == 1 || ship.x == 2,
        "naval unit stays on water, got x={}",
        ship.x
    );
    assert_ne!(ship.x, 3, "naval unit must not enter land");
}

#[test]
fn flight_rejects_void_cells() {
    let w = 3;
    let h = 1;
    let mut voids = open_map(w, h);
    voids[1] = true; // middle cell is map-exterior padding
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
        open_map(w, h),
    );
    b.set_surfaces(open_map(w, h), voids);
    assert!(b.set_mobility(1, MOBILITY_FLY));
    b.move_to(&[1], 2, 0);
    for _ in 0..60 {
        b.tick();
    }
    let flyer = b.units().iter().find(|u| u.id == 1).unwrap();
    assert_ne!(flyer.x, 1, "flight must not enter void");
    assert_eq!(flyer.x, 0, "no path across void leaves flyer in place");
}

#[test]
fn naval_reinforce_places_on_water() {
    let w = 3;
    let h = 3;
    let mut water = open_map(w, h);
    // Water column at x=2; land elsewhere. Base occupies (0,0).
    for y in 0..h {
        water[(y * w + 2) as usize] = true;
    }
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
            u(2, SIDE_ENEMY, KIND_BASE, 0, 2),
        ],
        open_map(w, h),
    );
    b.set_surfaces(water, open_map(w, h));
    // Request near land base; naval mode must spiral onto water.
    assert!(b.reinforce_as(u(3, SIDE_PLAYER, KIND_TANK, 0, 0), MOBILITY_WATER));
    let ship = b.units().iter().find(|u| u.id == 3).unwrap();
    assert_eq!(ship.x, 2, "naval reinforce must land on water");
    assert!(b.agents[b.index_of(3).unwrap()].mobility == MOBILITY_WATER);
    // Ordinary land reinforce still works and avoids water.
    assert!(b.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 1, 1)));
    let land = b.units().iter().find(|u| u.id == 4).unwrap();
    assert_ne!(land.x, 2, "land reinforce must not sit on water");
}

#[test]
fn cull_dead_remaps_occupancy_without_full_repaint() {
    // Kill the middle id so survivors slide; occupancy marks must follow new indices.
    let mut b = Battle::new(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
        ],
        open_map(5, 1),
    );
    let i2 = b.index_of(2).unwrap();
    assert_eq!(b.occ[2], (i2 as u32) + 1);
    b.units[i2].hp = 0;
    b.cull_dead();
    assert!(b.index_of(2).is_none());
    let i1 = b.index_of(1).unwrap();
    let i3 = b.index_of(3).unwrap();
    assert_eq!(b.occ[0], (i1 as u32) + 1);
    assert_eq!(b.occ[2], 0, "dead cell must free");
    assert_eq!(b.occ[4], (i3 as u32) + 1);
    // Reinforce must see the freed cell and keep sorted insert occupancy coherent.
    assert!(b.reinforce(u(4, SIDE_PLAYER, KIND_INFANTRY, 2, 0)));
    let i4 = b.index_of(4).unwrap();
    assert_eq!(b.units[i4].x, 2);
    assert_eq!(b.occ[2], (i4 as u32) + 1);
}

#[test]
fn move_destinations_skip_structure_footprint_via_occupancy() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_BASE, 2, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 5, 3),
        ],
        open_map(6, 4),
    );
    assert!(b.reserve_structure(3, 2, 2));
    // Goal sits inside the reserved 2x2; movers must spiral around it.
    b.move_to(&[1, 2], 2, 1);
    let d0 = b.dests[0];
    let d1 = b.dests[1];
    assert_ne!(d0, d1, "multi-move claims distinct cells");
    for (x, y) in [d0, d1] {
        let inside = (2..4).contains(&x) && (1..3).contains(&y);
        assert!(!inside, "destination ({x},{y}) must not enter footprint");
    }
    // After ticks without per-frame full rebuild, footprint cells stay blocked.
    for _ in 0..40 {
        b.tick();
    }
    for id in [1u32, 2] {
        let u = b.units().iter().find(|u| u.id == id).unwrap();
        let inside = (2..4).contains(&u.x) && (1..3).contains(&u.y);
        assert!(!inside, "unit {id} must not stand on reserved cells");
    }
}

#[test]
fn movement_occupancy_handoff_blocks_same_cell_step() {
    // One step: vacated cell must clear and the new cell must carry the unit mark.
    let mut b = Battle::new(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
        open_map(5, 1),
    );
    b.move_to(&[1], 3, 0);
    if let Some(i) = b.index_of(1) {
        b.agents[i].move_cooldown = 0;
    }
    let from = b.cell_index(1, 0).unwrap();
    let i1 = b.index_of(1).unwrap();
    assert_eq!(b.occ[from], (i1 as u32) + 1);
    b.resolve_movement();
    let stepped = b.units().iter().find(|unit| unit.id == 1).unwrap();
    assert_eq!(
        (stepped.x, stepped.y),
        (2, 0),
        "infantry steps once toward goal"
    );
    assert_eq!(b.occ[from], 0, "vacated cell cleared without full rebuild");
    let to = b.cell_index(2, 0).unwrap();
    assert_eq!(b.occ[to], (b.index_of(1).unwrap() as u32) + 1);
    // Max existing id is 9; reinforce with a fresh id past that.
    assert!(b.reinforce(u(10, SIDE_PLAYER, KIND_INFANTRY, 1, 0)));
    assert_eq!(b.units().iter().find(|unit| unit.id == 10).unwrap().x, 1);
    assert_eq!(b.occ[from], (b.index_of(10).unwrap() as u32) + 1);
}

#[test]
fn end_campaign_sets_winner_once() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    b.end_campaign(SIDE_PLAYER);
    assert_eq!(b.winner(), None, "non-campaign ignores end_campaign");
    b.set_campaign(true);
    assert_eq!(b.winner(), None);
    b.end_campaign(SIDE_PLAYER);
    assert_eq!(b.winner(), Some(SIDE_PLAYER));
    b.end_campaign(SIDE_ENEMY);
    assert_eq!(
        b.winner(),
        Some(SIDE_PLAYER),
        "second call must not overwrite"
    );
}

#[test]
fn unmanaged_finish_skirmish_rejected_managed_defers_auto_win() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    // No seats / not managed → finish is ignored.
    b.finish_skirmish(SIDE_PLAYER);
    assert_eq!(b.winner(), None, "unmanaged finish must not settle");
    b.manage_skirmish_end();
    b.finish_skirmish(SIDE_PLAYER);
    assert_eq!(b.winner(), None, "unconfigured manage is a no-op");

    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    // Configured but not managed: wipe still auto-settles (legacy path).
    let ei = b.index_of(2).unwrap();
    b.units[ei].hp = 0;
    b.refresh_winner();
    assert_eq!(b.winner(), Some(SIDE_PLAYER));

    // Manage at tick 0 clears pre-judgment and stops per-tick auto win.
    b.manage_skirmish_end();
    assert_eq!(b.winner(), None, "manage clears auto pre-judgment");
    b.refresh_winner();
    assert_eq!(b.winner(), None, "managed refresh must not re-judge");
    b.tick();
    assert_eq!(b.winner(), None, "managed tick must not steal settlement");

    // Illegal result / overwrite guards.
    b.finish_skirmish(2);
    assert_eq!(b.winner(), None, "result outside 0/1 rejected");
    b.finish_skirmish(255);
    assert_eq!(b.winner(), None);
    b.finish_skirmish(SIDE_ENEMY);
    assert_eq!(b.winner(), Some(SIDE_ENEMY));
    b.finish_skirmish(SIDE_PLAYER);
    assert_eq!(
        b.winner(),
        Some(SIDE_ENEMY),
        "second finish must not overwrite"
    );
}

#[test]
fn manage_skirmish_end_ignores_campaign_and_late_ticks() {
    let mut late = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    assert!(late.set_skirmish_teams(&[(0, 0), (1, 0)]));
    late.tick();
    late.manage_skirmish_end();
    late.finish_skirmish(SIDE_PLAYER);
    assert_eq!(late.winner(), None, "manage after tick 0 must fail");

    let mut camp = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    camp.set_campaign(true);
    camp.manage_skirmish_end();
    camp.finish_skirmish(SIDE_PLAYER);
    assert_eq!(camp.winner(), None, "campaign ignores manage/finish");
    camp.end_campaign(SIDE_PLAYER);
    assert_eq!(camp.winner(), Some(SIDE_PLAYER));
    camp.finish_skirmish(SIDE_ENEMY);
    assert_eq!(
        camp.winner(),
        Some(SIDE_PLAYER),
        "finish must not touch campaign winner"
    );
}

#[test]
fn script_waypoint_is_shared_while_player_orders_keep_formation() {
    let mut b = Battle::new(
        8,
        5,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 7, 4),
        ],
        open_map(8, 5),
    );
    b.set_campaign(true);
    b.script_move(SIDE_PLAYER, &[2, 1, 2, 3], 5, 2);
    for agent in &b.agents[..2] {
        assert!(matches!(agent.order, Order::Move { x: 5, y: 2 }));
        assert!(agent.path_outside);
    }
    assert!(b.order_idle(3));
    b.move_to(&[1, 2], 5, 2);
    let goals = [0, 1].map(|i| {
        assert!(!b.agents[i].path_outside);
        let Order::Move { x, y } = b.agents[i].order else {
            panic!("expected a move")
        };
        (x, y)
    });
    assert_ne!(goals[0], goals[1]);
}

#[test]
fn script_orders_require_campaign_and_respect_sides() {
    let mut b = Battle::new(
        6,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ALLY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 1),
    );
    assert!(b.order_idle(1));
    // Non-campaign: scripts are ignored; player move_to still works later.
    b.script_move(SIDE_ENEMY, &[3], 4, 0);
    b.script_attack(SIDE_ENEMY, &[3], 1);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap().x, 5);
    assert!(b.order_idle(3));

    b.set_campaign(true);
    b.script_move(SIDE_ENEMY, &[3], 4, 0);
    assert!(!b.order_idle(3));
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap().x, 4);
    assert!(b.order_idle(3));

    // Ally may move/stop, but not attack.
    b.script_move(SIDE_ALLY, &[2], 2, 0);
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().x, 2);
    b.script_attack(SIDE_ALLY, &[2], 3);
    assert!(b.order_idle(2), "ally script_attack must be ignored");
    b.script_move(SIDE_ALLY, &[2], 3, 0);
    b.script_stop(SIDE_ALLY, &[2]);
    assert!(b.order_idle(2));

    // Enemy may only attack the player; player may only attack enemies.
    let ally_hp = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.script_attack(SIDE_ENEMY, &[3], 2);
    assert!(b.order_idle(3), "enemy cannot script-attack ally");
    b.script_attack(SIDE_PLAYER, &[1], 2);
    assert!(b.order_idle(1), "player cannot script-attack ally");
    b.script_attack(SIDE_ENEMY, &[3], 1);
    assert!(matches!(
        b.agents[b.index_of(3).unwrap()].order,
        Order::Attack { target: 1 }
    ));
    b.script_attack(SIDE_PLAYER, &[1], 3);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 3 }
    ));
    b.tick();
    assert_eq!(
        b.units().iter().find(|u| u.id == 2).unwrap().hp,
        ally_hp,
        "ally must not take scripted friendly fire"
    );

    // Player move_to still ignores enemy ids.
    let enemy_x = b.units().iter().find(|u| u.id == 3).unwrap().x;
    b.move_to(&[3], 0, 0);
    b.tick();
    assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap().x, enemy_x);

    // Ended campaign rejects further scripts.
    b.end_campaign(SIDE_PLAYER);
    b.script_stop(SIDE_PLAYER, &[1]);
    assert!(!b.order_idle(1), "ended campaign must not clear orders");
    b.script_move(SIDE_PLAYER, &[1], 0, 0);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 3 }
    ));
}

#[test]
fn script_move_rejects_out_of_bounds_and_extremes() {
    let mut b = Battle::new(
        3,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
        ],
        open_map(3, 3),
    );
    b.set_campaign(true);
    b.script_move(SIDE_PLAYER, &[1], i32::MAX, 1);
    assert!(b.order_idle(1));
    b.script_move(SIDE_PLAYER, &[1], 1, i32::MIN);
    assert!(b.order_idle(1));
    b.script_move(SIDE_PLAYER, &[1], 3, 1);
    assert!(b.order_idle(1), "out-of-bounds dest rejected");
    b.script_move(SIDE_PLAYER, &[1], -1, 1);
    assert!(b.order_idle(1));
    b.script_move(SIDE_PLAYER, &[1], 0, 0);
    assert!(!b.order_idle(1));
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Move { x: 0, y: 0 }
    ));
    // Side filter: enemy id ignored when scripting player.
    b.script_stop(SIDE_PLAYER, &[1, 2]);
    assert!(b.order_idle(1));
    b.script_move(SIDE_ENEMY, &[2], 0, 2);
    assert!(!b.order_idle(2));
    b.script_stop(SIDE_PLAYER, &[2]);
    assert!(!b.order_idle(2), "stop must match side");
    assert!(!b.order_idle(999));
}

#[test]
fn ai_move_skirmish_enemy_only_shares_bounds_with_script() {
    let mut b = Battle::new(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ALLY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(5, 1),
    );
    // Campaign: ai_move ignored (script_move keeps campaign gate).
    b.set_campaign(true);
    b.ai_move(&[3], 3, 0);
    assert!(b.order_idle(3));
    b.set_campaign(false);

    // Non-campaign: player / ally ids ignored; enemy accepts.
    b.ai_move(&[1, 2], 2, 0);
    assert!(b.order_idle(1));
    assert!(b.order_idle(2));
    b.ai_move(&[3], i32::MAX, 0);
    assert!(b.order_idle(3));
    b.ai_move(&[3], 5, 0);
    assert!(b.order_idle(3), "out-of-bounds rejected");
    b.ai_move(&[3], 3, 0);
    assert!(!b.order_idle(3));
    assert!(matches!(
        b.agents[b.index_of(3).unwrap()].order,
        Order::Move { x: 3, y: 0 }
    ));
    for _ in 0..20 {
        b.tick();
    }
    assert_eq!(b.units().iter().find(|u| u.id == 3).unwrap().x, 3);
    assert!(b.order_idle(3));

    // Ended skirmish rejects further ai moves.
    if let Some(i) = b.index_of(1) {
        b.units[i].hp = 0;
    }
    b.tick();
    assert_eq!(b.winner(), Some(SIDE_ENEMY));
    b.ai_move(&[3], 0, 0);
    assert!(b.order_idle(3), "ended battle must not accept ai_move");
}

#[test]
fn set_worker_skips_map_aggro_keeps_player_orders_and_id_safety() {
    // Worker ignores map-wide aggro; clearing the flag restores it.
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
        ],
        open_map(8, 1),
    );
    b.set_worker(2, true);
    b.set_worker(999, true); // missing id: no panic
    for _ in 0..=ENEMY_AGGRO_TICKS {
        b.tick();
    }
    assert!(
        b.order_idle(2),
        "worker must ignore skirmish map-wide auto-attack"
    );
    b.set_worker(2, false);
    b.tick();
    assert!(
        matches!(
            b.agents[b.index_of(2).unwrap()].order,
            Order::Attack { target: 1 }
        ),
        "cleared worker rejoins map-wide aggro"
    );

    // Control: unmarked enemy acquires after the same delay.
    let mut plain = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
        ],
        open_map(8, 1),
    );
    for _ in 0..=ENEMY_AGGRO_TICKS {
        plain.tick();
    }
    assert!(matches!(
        plain.agents[plain.index_of(2).unwrap()].order,
        Order::Attack { target: 1 }
    ));

    // Player worker flag must not block move_to; ai_move still drives enemy workers.
    let mut orders = Battle::new(
        6,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 0),
        ],
        open_map(6, 1),
    );
    orders.set_worker(1, true);
    orders.set_worker(2, true);
    orders.move_to(&[1], 1, 0);
    orders.tick();
    assert_eq!(
        orders.units().iter().find(|u| u.id == 1).unwrap().x,
        1,
        "player commands ignore worker flag"
    );
    orders.ai_move(&[2], 4, 0);
    assert!(matches!(
        orders.agents[orders.index_of(2).unwrap()].order,
        Order::Move { x: 4, y: 0 }
    ));
}

#[test]
fn worker_survives_cull_of_peer_without_id_confusion() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    b.set_worker(3, true);
    // Kill middle enemy; compact must keep worker flag on id 3.
    if let Some(i) = b.index_of(2) {
        b.units[i].hp = 0;
    }
    b.tick();
    assert!(b.index_of(2).is_none());
    assert!(b.index_of(3).is_some());
    assert!(b.agents[b.index_of(3).unwrap()].worker);
    b.set_worker(2, false); // dead / missing id after cull
    assert!(b.agents[b.index_of(3).unwrap()].worker);
}

fn armed_ground(range_cells: i32, damage: i32, rof: u16) -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: range_cells.saturating_mul(256),
        damage,
        rof,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    }
}

fn dual_weapon_aa_secondary() -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 3 * 256,
        damage: 10,
        rof: 8,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(WeaponSpec {
            targets: TARGETS_AIR,
            range_256: 5 * 256,
            damage: 25,
            rof: 14,
            verses: [1000; 11],
        }),
    }
}

#[test]
fn ground_weapon_ignores_flying_target() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(3, 1),
    );
    assert!(b.configure(1, armed_ground(3, 20, 8)));
    assert!(b.set_mobility(2, MOBILITY_FLY));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(!b.in_attack_range(ai, ti, 1));
    assert!(!b.can_engage_target(ai, ti));
    // Invalid attack must not overwrite an active move.
    b.agents[ai].order = Order::Move { x: 2, y: 0 };
    b.attack(&[1], 2);
    assert!(matches!(b.agents[ai].order, Order::Move { x: 2, y: 0 }));
    b.tick();
    assert!(b.shots().is_empty());
    assert_eq!(
        b.units().iter().find(|u| u.id == 2).unwrap().hp,
        default_hp(KIND_INFANTRY)
    );
}

#[test]
fn aa_secondary_damage_and_cooldown() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(3, 1),
    );
    assert!(b.configure(1, dual_weapon_aa_secondary()));
    assert!(b.set_mobility(2, MOBILITY_FLY));
    let hp0 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.attack(&[1], 2);
    b.tick();
    assert_eq!(b.shots().len(), 1);
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, hp0 - 25);
    let ai = b.index_of(1).unwrap();
    assert_eq!(b.agents[ai].cooldown, 14);
    // Still on cooldown: unit 1 must not fire again (enemy may return fire).
    b.tick();
    assert!(b.shots().iter().all(|s| s.from != 1));
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, hp0 - 25);
}

#[test]
fn zero_verses_immunity_skips_shot() {
    let mut b = Battle::new(
        2,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_TANK, 1, 0),
        ],
        open_map(2, 1),
    );
    let mut verses = [1000; 11];
    verses[5] = 0; // immune heavy
    assert!(b.configure(
        1,
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 40,
            rof: 8,
            speed: 4,
            armor: 0,
            verses,
            secondary: None,
        },
    ));
    assert!(b.configure(
        2,
        UnitSpec {
            max_hp: 200,
            targets: TARGETS_ALL,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 5,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    let hp0 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.attack(&[1], 2);
    // Cannot engage → order stays idle (was idle).
    assert!(b.order_idle(1));
    b.tick();
    assert!(b.shots().is_empty());
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, hp0);
}

#[test]
fn base_ai_local_defense_keeps_move_and_skips_chase() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
            u(3, SIDE_ENEMY, KIND_BASE, 7, 0),
        ],
        open_map(8, 1),
    );
    b.set_base_ai(true);
    assert!(b.configure(1, armed_ground(3, 12, 8)));
    assert!(b.configure(2, armed_ground(3, 12, 8)));
    assert!(b.configure(
        3,
        UnitSpec {
            max_hp: 800,
            targets: TARGETS_ALL,
            range_256: 3 * 256,
            damage: 20,
            rof: 12,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        },
    ));
    // In-range idle units auto-acquire as Guard (no chase) without map aggro.
    b.tick();
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Guard { target: 2 }
    ));
    assert!(matches!(
        b.agents[b.index_of(2).unwrap()].order,
        Order::Guard { target: 1 }
    ));
    // Building far from player stays idle (out of its range).
    assert!(b.order_idle(3));

    // Move order is preserved (defense does not clobber it).
    let mut moving = Battle::new(
        6,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(6, 1),
    );
    moving.set_base_ai(true);
    assert!(moving.configure(1, armed_ground(4, 12, 8)));
    moving.move_to(&[1], 5, 0);
    moving.tick();
    assert!(matches!(
        moving.agents[moving.index_of(1).unwrap()].order,
        Order::Move { .. }
    ));

    // Auto Guard clears instead of chasing when target leaves weapon range.
    let mut hold = Battle::new(
        10,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 0),
        ],
        open_map(10, 1),
    );
    hold.set_base_ai(true);
    assert!(hold.configure(1, armed_ground(2, 12, 8)));
    let hold_i = hold.index_of(1).unwrap();
    hold.agents[hold_i].order = Order::Guard { target: 2 };
    // Force target beyond range without relying on movement.
    if let Some(i) = hold.index_of(2) {
        hold.units[i].x = 9;
    }
    hold.tick();
    assert!(
        hold.order_idle(1),
        "auto Guard must not chase out of weapon range"
    );
}

#[test]
fn base_ai_manual_attack_chases_and_move_stops() {
    // MTNK(3,12) player attack NACNST(25,12): with base_ai, manual Attack must chase.
    // Explicit specs: unarmed base (no counterfire), deterministic tank combat stats.
    let tank_spec = UnitSpec {
        max_hp: 240,
        targets: TARGETS_GROUND,
        range_256: 5 * 256,
        damage: 40,
        rof: 50,
        speed: 6,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    let unarmed_base = UnitSpec {
        max_hp: 800,
        targets: TARGETS_ALL,
        range_256: 0,
        damage: 0,
        rof: 0,
        speed: 0,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    let mut b = Battle::new(
        30,
        14,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 3, 12),
            u(2, SIDE_ENEMY, KIND_BASE, 25, 12),
        ],
        open_map(30, 14),
    );
    b.set_base_ai(true);
    assert!(b.configure(1, tank_spec));
    assert!(b.configure(2, unarmed_base));
    let hp0 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    b.attack(&[1], 2);
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Attack { target: 2 }
    ));
    for _ in 0..192 {
        b.tick();
    }
    let tank = b.units().iter().find(|u| u.id == 1).unwrap();
    let base = b.units().iter().find(|u| u.id == 2).unwrap();
    assert!(
        tank.x > 3,
        "manual attack under base_ai must chase toward target"
    );
    assert!(
        tank.x.abs_diff(base.x).max(tank.y.abs_diff(base.y)) <= 5,
        "tank must enter Chebyshev weapon range of base"
    );
    assert!(
        base.hp < hp0,
        "chasing manual attack must deal damage (hp {hp0} -> {})",
        base.hp
    );
    // With speed=6 / range=5, tank should close toward engagement (~20) on open ground.
    assert!(
        tank.x >= 18,
        "expected substantial chase progress, got x={}",
        tank.x
    );
    assert!(
        hp0 - base.hp >= 100,
        "expected substantial damage, got {}",
        hp0 - base.hp
    );
    assert!(base.hp > 0, "target must survive the chase window");

    // Replacing Attack with Move stops chase.
    let mut stop = Battle::new(
        30,
        14,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 3, 12),
            u(2, SIDE_ENEMY, KIND_BASE, 25, 12),
        ],
        open_map(30, 14),
    );
    stop.set_base_ai(true);
    assert!(stop.configure(1, tank_spec));
    assert!(stop.configure(2, unarmed_base));
    stop.attack(&[1], 2);
    for _ in 0..40 {
        stop.tick();
    }
    let x_mid = stop.units().iter().find(|u| u.id == 1).unwrap().x;
    assert!(x_mid > 3, "precondition: chase underway");
    stop.move_to(&[1], 0, 12);
    stop.tick();
    assert!(matches!(
        stop.agents[stop.index_of(1).unwrap()].order,
        Order::Move { .. }
    ));
    for _ in 0..80 {
        stop.tick();
    }
    let x_after = stop.units().iter().find(|u| u.id == 1).unwrap().x;
    assert!(
        x_after < x_mid,
        "move order must stop chase and pull unit away (mid {x_mid} -> {x_after})"
    );
}

#[test]
fn planned_seats_do_not_receive_unrequested_global_chase_orders() {
    let mut b = Battle::new(
        80,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_TANK, 72, 0),
        ],
        open_map(80, 1),
    );
    assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
    b.set_base_ai(true);
    b.tick = BASE_AI_AGGRO_TICKS.saturating_sub(1);
    for _ in 0..4 {
        b.tick();
        assert!(b.order_idle(2));
    }
    assert_eq!(b.ai_attack_move_for(SIDE_ENEMY, &[2], 1, 0), 1);
    b.tick();
    assert!(!b.order_idle(2));
}

#[test]
fn base_ai_map_aggro_delayed_mobile_only() {
    let mut b = Battle::new(
        12,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 11, 0),
            u(3, SIDE_ENEMY, KIND_BASE, 10, 0),
        ],
        open_map(12, 1),
    );
    b.set_base_ai(true);
    // Jump near the delay boundary (full 15×150 loop is needless here).
    b.tick = BASE_AI_AGGRO_TICKS.saturating_sub(1);
    b.tick(); // tick == BASE_AI_AGGRO_TICKS → still protected
    assert!(
        b.order_idle(2),
        "mobile enemy waits while tick <= BASE_AI_AGGRO_TICKS"
    );
    assert!(b.order_idle(3), "building never map-chases");
    b.tick(); // tick == BASE_AI_AGGRO_TICKS + 1 → map chase opens
    assert!(matches!(
        b.agents[b.index_of(2).unwrap()].order,
        Order::Attack { target: 1 }
    ));
    assert!(
        b.order_idle(3),
        "building remains local-only after map aggro opens"
    );

    // Without base_ai, classic short delay still applies.
    let mut plain = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 7, 0),
        ],
        open_map(8, 1),
    );
    for _ in 0..=ENEMY_AGGRO_TICKS {
        plain.tick();
    }
    assert!(matches!(
        plain.agents[plain.index_of(2).unwrap()].order,
        Order::Attack { target: 1 }
    ));
}

#[test]
fn select_weapon_prefers_primary_then_secondary() {
    let mut verses_immune = [1000; 11];
    verses_immune[0] = 0;
    let spec = UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 2 * 256,
        damage: 10,
        rof: 5,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: Some(WeaponSpec {
            targets: TARGETS_AIR,
            range_256: 4 * 256,
            damage: 30,
            rof: 9,
            verses: [1000; 11],
        }),
    };
    let ground = select_weapon(&spec, false, 0).unwrap();
    assert_eq!(ground.damage, 10);
    assert_eq!(ground.rof, 5);
    let air = select_weapon(&spec, true, 0).unwrap();
    assert_eq!(air.damage, 30);
    assert_eq!(air.rof, 9);
    let immune_primary = UnitSpec {
        verses: verses_immune,
        secondary: Some(WeaponSpec {
            targets: TARGETS_GROUND,
            range_256: 2 * 256,
            damage: 7,
            rof: 3,
            verses: [1000; 11],
        }),
        ..spec
    };
    let fallback = select_weapon(&immune_primary, false, 0).unwrap();
    assert_eq!(fallback.damage, 7);
    assert!(select_weapon(&spec, true, 0).is_some());
    let no_aa = UnitSpec {
        secondary: None,
        ..spec
    };
    assert!(select_weapon(&no_aa, true, 0).is_none());
}

#[test]
fn assign_mixed_mobility_resumes_independent_ring_cursors() {
    let w = 5;
    let h = 3;
    // Middle row is water; land elsewhere.
    let mut water = open_map(w, h);
    for x in 0..w {
        water[(w + x) as usize] = true;
    }
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_TANK, 0, 2),
            u(4, SIDE_PLAYER, KIND_TANK, 1, 2),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
        open_map(w, h),
    );
    b.set_surfaces(water, open_map(w, h));
    assert!(b.set_mobility(1, MOBILITY_LAND));
    assert!(b.set_mobility(2, MOBILITY_LAND));
    assert!(b.set_mobility(3, MOBILITY_WATER));
    assert!(b.set_mobility(4, MOBILITY_WATER));
    // Click a water cell: land cursors skip water; water cursors take it.
    b.move_to(&[1, 2, 3, 4], 2, 1);
    let d1 = b.dests[0];
    let d2 = b.dests[1];
    let d3 = b.dests[2];
    let d4 = b.dests[3];
    let mut all = [d1, d2, d3, d4];
    all.sort();
    assert!(
        all.windows(2).all(|w| w[0] != w[1]),
        "mixed-mobility claims must stay distinct: {all:?}"
    );
    for (x, y) in [d1, d2] {
        assert_ne!(y, 1, "land dest ({x},{y}) must leave water");
    }
    for (x, y) in [d3, d4] {
        assert_eq!(y, 1, "water dest ({x},{y}) must stay on water");
    }
}

#[test]
fn assign_skips_non_mover_occupancy_and_reuses_mover_cell() {
    let mut b = Battle::new(
        5,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 2),
        ],
        open_map(5, 3),
    );
    // Unit 3 is not ordered and sits beside the goal — must not be claimed.
    // Unit 1 is ordered and already on the goal — its cell may be reused.
    b.move_to(&[1, 2], 2, 1);
    assert_eq!(
        b.dests[0],
        (2, 1),
        "leading mover may keep its vacated cell"
    );
    assert_ne!(b.dests[1], (2, 1), "second mover needs a distinct cell");
    assert_ne!(b.dests[1], (3, 1), "non-mover occupancy must block");
    assert_ne!(b.dests[0], b.dests[1]);
}

#[test]
fn assign_stamp_wrap_clears_seen_without_breaking_path_bfs() {
    let mut b = Battle::new(
        5,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 4, 0),
        ],
        open_map(5, 1),
    );
    b.bfs_stamp = u32::MAX;
    for mark in b.bfs_seen.iter_mut() {
        *mark = 42;
    }
    b.move_to(&[1, 2], 3, 0);
    assert_eq!(b.bfs_stamp, 1, "wrap must clear then restart at 1");
    assert_ne!(b.dests[0], b.dests[1]);
    let c0 = b.cell_index(b.dests[0].0, b.dests[0].1).unwrap();
    let c1 = b.cell_index(b.dests[1].0, b.dests[1].1).unwrap();
    assert_eq!(b.bfs_seen[c0], 1);
    assert_eq!(b.bfs_seen[c1], 1);
    let stale = (0..b.bfs_seen.len()).find(|&i| i != c0 && i != c1).unwrap();
    assert_eq!(b.bfs_seen[stale], 0, "wrap clear must wipe prior marks");
    // Next path BFS bumps stamp again and must still step the lead unit.
    if let Some(i) = b.index_of(1) {
        b.agents[i].move_cooldown = 0;
    }
    let before = b.units().iter().find(|u| u.id == 1).unwrap().x;
    b.resolve_movement();
    let after = b.units().iter().find(|u| u.id == 1).unwrap().x;
    assert!(
        after > before,
        "path BFS after assign wrap must still move, {before} -> {after}"
    );
}

#[test]
fn sealed_near_move_settles_without_lateral_sway() {
    // Full wall at x=1 seals (2,1). Old greedy picked equal-chebyshev N/S and swayed.
    let w = 3;
    let h = 3;
    let mut blocked = open_map(w, h);
    blocked[1] = true;
    blocked[w as usize + 1] = true;
    blocked[2 * w as usize + 1] = true;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 2),
        ],
        blocked,
    );
    let i = b.index_of(1).unwrap();
    b.agents[i].order = Order::Move { x: 2, y: 1 };
    b.agents[i].maneuver = maneuvers::Maneuver::Hold;

    let mut seen: Vec<(i32, i32)> = Vec::new();
    for _ in 0..30 {
        let i = b.index_of(1).unwrap();
        b.agents[i].move_cooldown = 0;
        b.resolve_movement();
        let unit = b.units().iter().find(|unit| unit.id == 1).unwrap();
        let p = (unit.x, unit.y);
        if seen.last() != Some(&p) {
            seen.push(p);
        }
    }

    let i = b.index_of(1).unwrap();
    assert!(
        matches!(b.agents[i].order, Order::Idle),
        "near unreachable Move must settle in place"
    );
    assert_eq!(b.agents[i].maneuver, maneuvers::Maneuver::None);
    assert!(
        seen.len() <= 1,
        "must not sway across equal-distance cells, path={seen:?}"
    );
    let unit = b.units().iter().find(|unit| unit.id == 1).unwrap();
    assert_eq!((unit.x, unit.y), (0, 1));

    // Occupied original goal + nearest open is self → complete nearby Move.
    let mut b2 = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 2, 0),
        ],
        open_map(3, 1),
    );
    let i = b2.index_of(1).unwrap();
    b2.agents[i].order = Order::Move { x: 1, y: 0 };
    b2.agents[i].maneuver = maneuvers::Maneuver::Advance { x: 1, y: 0 };
    b2.resolve_movement();
    let i = b2.index_of(1).unwrap();
    assert!(matches!(b2.agents[i].order, Order::Idle));
    assert_eq!(b2.agents[i].maneuver, maneuvers::Maneuver::None);
    assert_eq!(
        (b2.units[i].x, b2.units[i].y),
        (0, 0),
        "must complete without leaving the open cell"
    );

    // Attack must not be cancelled; far sealed Move keeps retrying.
    // Wall at x=3; start already at the wall so greedy cannot close within 4 of x=10.
    let mut blocked = open_map(11, 3);
    for y in 0..3 {
        blocked[y * 11 + 3] = true;
    }
    let mut b3 = Battle::new(
        11,
        3,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 1),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 10, 1),
        ],
        blocked,
    );
    let ai = b3.index_of(1).unwrap();
    b3.agents[ai].order = Order::Attack { target: 9 };
    let mi = b3.index_of(2).unwrap();
    b3.agents[mi].order = Order::Move { x: 10, y: 1 };
    for _ in 0..20 {
        let ai = b3.index_of(1).unwrap();
        let mi = b3.index_of(2).unwrap();
        b3.agents[ai].move_cooldown = 0;
        b3.agents[mi].move_cooldown = 0;
        b3.resolve_movement();
    }
    let ai = b3.index_of(1).unwrap();
    let mi = b3.index_of(2).unwrap();
    assert!(
        matches!(b3.agents[ai].order, Order::Attack { target: 9 }),
        "Attack must keep retrying when sealed"
    );
    assert!(
        matches!(b3.agents[mi].order, Order::Move { x: 10, y: 1 }),
        "far unreachable Move must retain order for retry"
    );
    let mover = b3.units().iter().find(|u| u.id == 2).unwrap();
    assert!(
        chebyshev(mover.x, mover.y, 10, 1) > 4,
        "far mover must stay beyond settle radius"
    );
}

#[test]
fn sealed_goal_medium_map_early_exits_before_full_bfs() {
    // 64×64 = 4096 cells: reverse sealed probe must run (gate was 65536) and
    // skip the full BFS. Stationary units seal a one-cell goal pocket.
    let w = 64;
    let h = 64;
    let mut b = Battle::new(
        w,
        h,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 32),
            u(10, SIDE_ENEMY, KIND_INFANTRY, 62, 32),
            u(11, SIDE_ENEMY, KIND_INFANTRY, 63, 31),
            u(12, SIDE_ENEMY, KIND_INFANTRY, 63, 33),
        ],
        open_map(w, h),
    );
    assert!(b.cell_count() >= 4096);
    let _ = b.next_step_ungated(0, 32, 63, 32, 1);
    let stamp = b.bfs_stamp;
    let covered = b.bfs_seen.iter().filter(|&&m| m == stamp).count();
    assert!(
        covered <= 64,
        "sealed reverse probe must early-exit without flooding the map, covered={covered}"
    );
    assert!(covered >= 1, "goal pocket must keep a stamp mark");
}

fn min_range_ballistics(minimum_cells: u32) -> Ballistics {
    Ballistics {
        arm: 0,
        turn: 0,
        gravity: 0,
        instant: Default::default(),
        mount: Default::default(),
        laser_id: 0,
        impact_id: 0,
        style: 0,
        speed_256: 0,
        spread_256: 0,
        edge_1000: 1000,
        affects_allies: false,
        anim: *b"MINRNG\0\0\0\0\0\0\0\0\0\0",
        burst: 1,
        burst_delays: [0; 7],
        minimum_256: minimum_cells.saturating_mul(256),
        launch_ticks: 0,
        acceleration_q8: 0,
        beam: None,
        ..Default::default()
    }
}

fn arc_min_ballistics(minimum_cells: u32, burst: u8) -> Ballistics {
    Ballistics {
        arm: 0,
        turn: 0,
        gravity: 0,
        instant: Default::default(),
        mount: Default::default(),
        laser_id: 0,
        impact_id: 0,
        style: 1,
        speed_256: 256,
        spread_256: 0,
        edge_1000: 1000,
        affects_allies: false,
        anim: *b"ARCMIN\0\0\0\0\0\0\0\0\0\0",
        burst,
        burst_delays: [2, 2, 2, 0, 0, 0, 0],
        minimum_256: minimum_cells.saturating_mul(256),
        launch_ticks: 0,
        acceleration_q8: 0,
        beam: None,
        ..Default::default()
    }
}

#[test]
fn minimum_range_blocks_too_close_equal_ok_manual_and_auto() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(8, 1),
    );
    assert!(b.configure(1, armed_ground(6, 15, 8)));
    assert!(b.configure(2, armed_ground(0, 0, 0)));
    assert!(b.configure(3, armed_ground(0, 0, 0)));
    assert!(b.configure_ballistics(1, min_range_ballistics(3), Ballistics::default()));
    let ai = b.index_of(1).unwrap();
    let near = b.index_of(2).unwrap();
    let far = b.index_of(3).unwrap();
    assert!(!b.in_attack_range(ai, near, 1));
    // A cell-search hint must never override the physical weapon distance.
    assert!(!b.in_attack_range(ai, near, 3));
    b.units[near].x = 2;
    assert!(!b.in_attack_range(ai, near, 2));
    b.units[near].x = 3;
    assert!(b.in_attack_range(ai, near, 3), "equal to minimum may fire");
    b.units[near].x = 1;
    assert!(b.in_attack_range(ai, far, 4));

    // Manual attack on too-close target: no shot, no approach.
    let x0 = b.units[ai].x;
    b.attack(&[1], 2);
    b.tick();
    assert!(b.shots().is_empty());
    assert_eq!(b.units[ai].x, x0);

    // Near enemy must not block auto-aim at the in-band foe.
    b.agents[ai].order = Order::Idle;
    b.agents[ai].cooldown = 0;
    b.set_base_ai(true);
    b.tick();
    assert!(matches!(
        b.agents[ai].order,
        Order::Guard { target: 3 } | Order::Attack { target: 3 }
    ));
    assert!(
        b.shots().iter().any(|s| s.from == 1 && s.to == 3),
        "same-tick acquire must fire the in-band target"
    );
}

#[test]
fn minimum_range_attack_keeps_chase_outside_max_only() {
    let mut b = Battle::new(
        10,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 8, 0),
        ],
        open_map(10, 1),
    );
    assert!(b.configure(1, armed_ground(4, 10, 8)));
    assert!(b.configure(2, armed_ground(0, 0, 0)));
    assert!(b.configure_ballistics(1, min_range_ballistics(2), Ballistics::default()));
    b.attack(&[1], 2);
    let x0 = b.units[b.index_of(1).unwrap()].x;
    b.tick();
    let x1 = b.units[b.index_of(1).unwrap()].x;
    assert!(x1 > x0, "beyond max range must still chase");

    // Place already inside minimum: must not step closer.
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    b.units[ai].x = 7;
    b.units[ti].x = 8;
    b.agents[ai].order = Order::Attack { target: 2 };
    b.agents[ai].move_cooldown = 0;
    let hold = b.units[ai].x;
    b.tick();
    assert_eq!(b.units[ai].x, hold, "too close must stop advancing");
    assert!(b.shots().is_empty());
}

#[test]
fn minimum_range_guard_burst_and_retaliate() {
    let mut b = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(8, 1),
    );
    assert!(b.configure(1, armed_ground(6, 10, 20)));
    assert!(b.configure(2, armed_ground(0, 0, 0)));
    assert!(b.configure(3, armed_ground(0, 0, 0)));
    assert!(b.configure_ballistics(1, arc_min_ballistics(3, 3), Ballistics::default()));

    // Guard on in-band target fires delayed arc; too-close foe ignored.
    let gi = b.index_of(1).unwrap();
    b.agents[gi].order = Order::Guard { target: 3 };
    b.tick();
    assert_eq!(b.shots().len(), 1);
    assert_eq!(b.shots()[0].to, 3);
    assert_eq!(b.shots()[0].style, 1);
    assert!(b.bursting(gi));

    // Retaliate prefers in-band enemy over nearer out-of-minimum.
    let mut r = Battle::new(
        8,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 4, 0),
        ],
        open_map(8, 1),
    );
    assert!(r.configure(1, armed_ground(6, 10, 8)));
    assert!(r.configure(2, armed_ground(0, 0, 0)));
    assert!(r.configure(3, armed_ground(0, 0, 0)));
    assert!(r.configure_ballistics(1, min_range_ballistics(3), Ballistics::default()));
    let pi = r.index_of(1).unwrap();
    r.agents[pi].retaliate = true;
    r.agents[pi].order = Order::Idle;
    r.tick();
    assert!(matches!(
        r.agents[pi].order,
        Order::Attack { target: 3 } | Order::Guard { target: 3 }
    ));
}

#[test]
fn secondary_ballistics_minimum_applies_when_selected() {
    let mut b = Battle::new(
        6,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
        ],
        open_map(6, 1),
    );
    assert!(b.configure(1, dual_weapon_aa_secondary()));
    assert!(b.set_mobility(2, MOBILITY_FLY));
    // Primary ground min unused; AA secondary min=3 cells.
    assert!(b.configure_ballistics(
        1,
        min_range_ballistics(1),
        Ballistics {
            arm: 0,
            turn: 0,
            gravity: 0,
            instant: Default::default(),
            mount: Default::default(),
            laser_id: 0,
            impact_id: 0,
            style: 0,
            speed_256: 0,
            spread_256: 0,
            edge_1000: 1000,
            affects_allies: false,
            anim: *b"AAMIN\0\0\0\0\0\0\0\0\0\0\0",
            burst: 1,
            burst_delays: [0; 7],
            minimum_256: 3 * 256,
            launch_ticks: 0,
            acceleration_q8: 0,
            beam: None,
            ..Default::default()
        },
    ));
    let ai = b.index_of(1).unwrap();
    let ti = b.index_of(2).unwrap();
    assert!(!b.in_attack_range(ai, ti, 1));
    assert!(!b.in_attack_range(ai, ti, 3));
    b.units[ti].x = 3;
    assert!(b.in_attack_range(ai, ti, 3));
    b.attack(&[1], 2);
    b.tick();
    assert_eq!(b.shots().len(), 1);
    assert_eq!(b.shots()[0].to, 2);
}

#[test]
fn player_order_target_scattered_move_attack_stop_and_gates() {
    let mut b = Battle::new(
        6,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 1),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 2),
            u(9, SIDE_ENEMY, KIND_INFANTRY, 5, 3),
        ],
        open_map(6, 4),
    );
    assert_eq!(b.player_order_target(1), None);
    assert_eq!(b.player_order_target(9), None);

    b.move_to(&[1, 2], 3, 1);
    let m1 = b.player_order_target(1);
    let m2 = b.player_order_target(2);
    assert!(matches!(m1, Some(OrderTarget::Move { .. })));
    assert!(matches!(m2, Some(OrderTarget::Move { .. })));
    assert_ne!(m1, m2, "scattered destinations must differ");
    let Some(OrderTarget::Move { x: dx1, y: dy1 }) = m1 else {
        panic!("expected move");
    };
    let Some(OrderTarget::Move { x: dx2, y: dy2 }) = m2 else {
        panic!("expected move");
    };
    assert_eq!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Move { x: dx1, y: dy1 }
    );
    assert_eq!(
        b.agents[b.index_of(2).unwrap()].order,
        Order::Move { x: dx2, y: dy2 }
    );

    // Mid-move: destination stays while the unit is still en route.
    if let Some(i) = b.index_of(1) {
        b.agents[i].move_cooldown = 0;
    }
    b.resolve_movement();
    let mid = b.units().iter().find(|u| u.id == 1).unwrap();
    assert_ne!((mid.x, mid.y), (dx1, dy1));
    assert_eq!(
        b.player_order_target(1),
        Some(OrderTarget::Move { x: dx1, y: dy1 })
    );

    b.stop(&[1]);
    assert_eq!(b.player_order_target(1), None);

    // Arrival clears the Move order.
    b.move_to(&[3], 1, 2);
    let Some(OrderTarget::Move { x: ax, y: ay }) = b.player_order_target(3) else {
        panic!("expected arrival move");
    };
    for _ in 0..8 {
        b.tick();
    }
    let arrived = b.units().iter().find(|u| u.id == 3).unwrap();
    assert_eq!((arrived.x, arrived.y), (ax, ay));
    assert_eq!(b.player_order_target(3), None);

    b.attack(&[2], 9);
    assert_eq!(
        b.player_order_target(2),
        Some(OrderTarget::Attack { target: 9 })
    );

    // Guard auto / dead target / dead issuer / ended / missing → None.
    let gi = b.index_of(2).unwrap();
    b.agents[gi].order = Order::Guard { target: 9 };
    assert_eq!(b.player_order_target(2), None);

    b.agents[gi].order = Order::Attack { target: 404 };
    assert_eq!(b.player_order_target(2), None);

    b.agents[gi].order = Order::Attack { target: 9 };
    let ei = b.index_of(9).unwrap();
    b.units[ei].hp = 0;
    assert_eq!(b.player_order_target(2), None);

    b.units[ei].hp = default_hp(KIND_INFANTRY);
    b.agents[gi].order = Order::Attack { target: 9 };
    let dead_hp = b.units[gi].hp;
    b.units[gi].hp = 0;
    assert_eq!(b.player_order_target(2), None);
    b.units[gi].hp = dead_hp;

    b.set_campaign(true);
    b.end_campaign(SIDE_PLAYER);
    assert!(b.winner().is_some());
    assert_eq!(b.player_order_target(2), None);
    assert_eq!(b.player_order_target(99), None);
}

fn rules_mobile_spec(speed: u16) -> UnitSpec {
    UnitSpec {
        max_hp: 100,
        targets: TARGETS_ALL,
        range_256: 3 * 256,
        damage: 12,
        rof: 8,
        speed,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    }
}

/// Drain move cooldown without forcing helper calls; returns after `limit` ticks
/// or when the unit cell changes / order clears.
fn tick_until_cell_change(b: &mut Battle, id: u32, from: (i32, i32), limit: u32) -> (i32, i32) {
    for _ in 0..limit {
        b.tick();
        let u = b.units().iter().find(|x| x.id == id).unwrap();
        if (u.x, u.y) != from {
            return (u.x, u.y);
        }
    }
    let u = b.units().iter().find(|x| x.id == id).unwrap();
    (u.x, u.y)
}

#[test]
fn set_ground_levels_requires_exact_cell_count() {
    let mut b = Battle::new(
        3,
        2,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 1),
        ],
        open_map(3, 2),
    );
    assert!(!b.set_ground_levels(vec![0; 5]));
    assert!(b.ground_levels.is_empty());
    assert!(!b.set_ground_levels(vec![0; 7]));
    assert!(b.ground_levels.is_empty());
    assert!(b.set_ground_levels(vec![1, 2, 3, 4, 5, 6]));
    assert_eq!(b.ground_levels, vec![1, 2, 3, 4, 5, 6]);
    // Wrong length after a successful bind must not clobber.
    assert!(!b.set_ground_levels(vec![9; 3]));
    assert_eq!(b.ground_levels, vec![1, 2, 3, 4, 5, 6]);
}

#[test]
fn rules_infantry_single_select_takes_continuous_diagonal() {
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(9, SIDE_ENEMY, KIND_BASE, 7, 7),
        ],
        open_map(8, 8),
    );
    assert!(b.configure(1, rules_mobile_spec(12)));
    assert!(b.configure_motion(1, 100));
    b.move_to(&[1], 5, 5);

    let mut pos = (1, 1);
    let mut steps = 0u32;
    for _ in 0..8 {
        let next = tick_until_cell_change(&mut b, 1, pos, 40);
        assert_ne!(next, pos, "expected a cell step");
        let dx = next.0 - pos.0;
        let dy = next.1 - pos.1;
        assert!(dx.abs() <= 1 && dy.abs() <= 1);
        assert_eq!(dx.abs(), 1, "diagonal step must change x");
        assert_eq!(dy.abs(), 1, "diagonal step must change y");
        assert!(b.stride_ticks(1) > 0, "scaled stride must arm after a step");
        // Occupancy: only this living infantry on the new cell.
        let ci = b.cell_index(next.0, next.1).unwrap();
        let mark = b.layer_mark(ci, MOBILITY_LAND);
        assert_eq!(mark, (b.index_of(1).unwrap() as u32).saturating_add(1));
        pos = next;
        steps += 1;
        if pos == (5, 5) {
            break;
        }
    }
    assert_eq!(pos, (5, 5));
    assert_eq!(steps, 4);
    assert_eq!(b.player_order_target(1), None);
}

#[test]
fn rules_tank_single_select_takes_continuous_diagonal() {
    let mut b = Battle::new(
        8,
        8,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 0, 2),
            u(9, SIDE_ENEMY, KIND_BASE, 7, 7),
        ],
        open_map(8, 8),
    );
    assert!(b.configure(1, rules_mobile_spec(6)));
    assert!(b.configure_motion(1, 65));
    b.move_to(&[1], 4, 6);

    let mut pos = (0, 2);
    let mut steps = 0u32;
    for _ in 0..8 {
        let next = tick_until_cell_change(&mut b, 1, pos, 80);
        assert_ne!(next, pos);
        assert_eq!((next.0 - pos.0).abs(), 1);
        assert_eq!((next.1 - pos.1).abs(), 1);
        assert!(b.stride_ticks(1) > 0);
        pos = next;
        steps += 1;
        if pos == (4, 6) {
            break;
        }
    }
    assert_eq!(pos, (4, 6));
    assert_eq!(steps, 4);
}

#[test]
fn rules_diagonal_multi_select_keeps_distinct_cells_and_diagonal_strides() {
    // Two parallel pure diagonals on 12x12: infantry sum 12, tank sum 10.
    let start1 = (2, 10);
    let start2 = (9, 1);
    let mut b = Battle::new(
        12,
        12,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, start1.0, start1.1),
            u(2, SIDE_PLAYER, KIND_TANK, start2.0, start2.1),
            u(9, SIDE_ENEMY, KIND_BASE, 11, 11),
        ],
        open_map(12, 12),
    );
    assert!(b.configure(1, rules_mobile_spec(12)));
    assert!(b.configure(2, rules_mobile_spec(6)));
    assert!(b.configure_motion(1, 100));
    assert!(b.configure_motion(2, 65));
    b.move_to(&[1, 2], 6, 6);

    let d1 = b.player_order_target(1);
    let d2 = b.player_order_target(2);
    assert!(matches!(d1, Some(OrderTarget::Move { .. })));
    assert!(matches!(d2, Some(OrderTarget::Move { .. })));
    assert_ne!(d1, d2, "multi-select destinations must differ");

    let Some(OrderTarget::Move { x: gx1, y: gy1 }) = d1 else {
        panic!("infantry destination");
    };
    let Some(OrderTarget::Move { x: gx2, y: gy2 }) = d2 else {
        panic!("tank destination");
    };
    assert_eq!((gx1, gy1), (6, 6), "infantry assigned goal");
    assert_eq!((gx2, gy2), (5, 5), "tank assigned goal");

    // Pure diagonals: every step with both axes remaining is diagonal,
    // including after the first cell.
    let mut p1 = start1;
    let mut p2 = start2;
    let mut saw_second_diag = [false, false];
    for _ in 0..120 {
        b.tick();
        let u1 = b.units().iter().find(|x| x.id == 1).unwrap();
        let u2 = b.units().iter().find(|x| x.id == 2).unwrap();
        if (u1.x, u1.y) != p1 {
            let dx = u1.x - p1.0;
            let dy = u1.y - p1.1;
            if (gx1 - p1.0).abs() > 0 && (gy1 - p1.1).abs() > 0 {
                assert_eq!(dx.abs(), 1);
                assert_eq!(dy.abs(), 1);
                if p1 != start1 {
                    saw_second_diag[0] = true;
                }
            }
            assert!(b.stride_ticks(1) > 0);
            p1 = (u1.x, u1.y);
        }
        if (u2.x, u2.y) != p2 {
            let dx = u2.x - p2.0;
            let dy = u2.y - p2.1;
            if (gx2 - p2.0).abs() > 0 && (gy2 - p2.1).abs() > 0 {
                assert_eq!(dx.abs(), 1);
                assert_eq!(dy.abs(), 1);
                if p2 != start2 {
                    saw_second_diag[1] = true;
                }
            }
            assert!(b.stride_ticks(2) > 0);
            p2 = (u2.x, u2.y);
        }
        if p1 == (gx1, gy1) && p2 == (gx2, gy2) {
            break;
        }
    }
    assert_eq!(p1, (gx1, gy1));
    assert_eq!(p2, (gx2, gy2));
    assert_ne!(p1, p2, "final occupancy must stay distinct");
    assert!(
        saw_second_diag[0],
        "infantry must keep diagonal after first cell"
    );
    assert!(
        saw_second_diag[1],
        "tank must keep diagonal after first cell"
    );
}

#[test]
fn unconfigured_scale_keeps_legacy_four_neighbor_first_step() {
    let mut b = Battle::new(
        6,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(9, SIDE_ENEMY, KIND_BASE, 5, 5),
        ],
        open_map(6, 6),
    );
    // No configure_motion: scale stays 0 → legacy 4-neighbor branch.
    b.move_to(&[1], 3, 3);
    b.tick();
    let u = b.units().iter().find(|x| x.id == 1).unwrap();
    let manhattan = u.x.abs() + u.y.abs();
    assert_eq!(manhattan, 1, "legacy first step is NESW only");
    assert_eq!(b.stride_ticks(1), 0);
    for _ in 0..80 {
        b.tick();
    }
    let arrived = b.units().iter().find(|x| x.id == 1).unwrap();
    assert_eq!((arrived.x, arrived.y), (3, 3));
}

#[test]
fn campaign_bound_player_tank_local_guard_aims_and_respects_passive_move() {
    // Campaign idle MTNK with bound primary auto-Guards in-range enemy HARV,
    // turns turret from reverse facing, then fires. no_passive / Move stay out.
    const STEP_ROT8: u16 = 8 * 45;
    let tank_spec = UnitSpec {
        max_hp: 240,
        targets: TARGETS_GROUND,
        range_256: 4 * 256,
        damage: 40,
        rof: 20,
        speed: 6,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    let harv_spec = UnitSpec {
        max_hp: 240,
        targets: TARGETS_GROUND,
        range_256: 0,
        damage: 0,
        rof: 0,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };

    let mut b = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 5),
        ],
        open_map(8, 6),
    );
    b.set_campaign(true);
    assert!(b.configure(1, tank_spec));
    assert!(b.configure(2, harv_spec));
    b.set_worker(2, true);
    assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
    // Face north; foe is four cells south → need a 180° reverse turn.
    assert!(b.seed_turret(1, 0));
    let hp0 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    assert!(b.order_idle(1));

    b.tick();
    assert!(matches!(
        b.agents[b.index_of(1).unwrap()].order,
        Order::Guard { target: 2 }
    ));
    assert!(b.shots().is_empty(), "facing still reverse on first tick");
    assert_eq!(b.turret_yaw32(1), Some(360));

    for _ in 0..15 {
        b.tick();
        assert!(b.shots().is_empty());
    }
    b.tick();
    assert_eq!(b.shots().len(), 1, "ordinary reverse aim fires on T17");
    assert_eq!(b.shots()[0].from, 1);
    assert_eq!(b.shots()[0].to, 2);
    assert!(b.units().iter().find(|u| u.id == 2).unwrap().hp < hp0);
    let tank = b.units().iter().find(|u| u.id == 1).unwrap();
    assert_eq!((tank.x, tank.y), (2, 1), "auto Guard must not chase");

    // Explicit Attack still engages the same in-range harvester.
    let mut manual = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 5),
        ],
        open_map(8, 6),
    );
    manual.set_campaign(true);
    assert!(manual.configure(1, tank_spec));
    assert!(manual.configure(2, harv_spec));
    assert!(manual.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
    assert!(manual.seed_turret(1, 0));
    let hp_m0 = manual.units().iter().find(|u| u.id == 2).unwrap().hp;
    manual.attack(&[1], 2);
    for _ in 0..17 {
        manual.tick();
    }
    assert!(!manual.shots().is_empty());
    assert!(manual.units().iter().find(|u| u.id == 2).unwrap().hp < hp_m0);

    // no_passive: idle 80 ticks, no acquire / no fire.
    let mut hold = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 5),
        ],
        open_map(8, 6),
    );
    hold.set_campaign(true);
    assert!(hold.configure(1, tank_spec));
    assert!(hold.configure(2, harv_spec));
    assert!(hold.configure_guard(1, 0, true));
    for _ in 0..80 {
        hold.tick();
    }
    assert!(hold.order_idle(1));
    assert!(hold.shots().is_empty());
    assert_eq!(
        hold.units().iter().find(|u| u.id == 2).unwrap().hp,
        default_hp(KIND_TANK)
    );

    // Move must not be replaced by local Guard.
    let mut moving = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 5),
        ],
        open_map(8, 6),
    );
    moving.set_campaign(true);
    assert!(moving.configure(1, tank_spec));
    assert!(moving.configure(2, harv_spec));
    moving.move_to(&[1], 6, 1);
    moving.tick();
    assert!(matches!(
        moving.agents[moving.index_of(1).unwrap()].order,
        Order::Move { .. }
    ));

    // Unbound tank keeps synthetic weapon out of campaign local Guard.
    let mut unbound = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_TANK, 2, 5),
        ],
        open_map(8, 6),
    );
    unbound.set_campaign(true);
    assert!(unbound.configure(2, harv_spec));
    for _ in 0..80 {
        unbound.tick();
    }
    assert!(unbound.order_idle(1));
    assert!(unbound.shots().is_empty());
}

#[test]
fn bare_sim_bound_turret_tank_stays_idle_without_campaign_or_base_ai() {
    // Non-campaign, base_ai off: bound turret MTNK must not auto-Guard / fire.
    const STEP_ROT8: u16 = 8 * 45;
    let tank_spec = UnitSpec {
        max_hp: 240,
        targets: TARGETS_GROUND,
        range_256: 4 * 256,
        damage: 40,
        rof: 20,
        speed: 6,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    let foe_spec = UnitSpec {
        max_hp: 100,
        targets: TARGETS_GROUND,
        range_256: 0,
        damage: 0,
        rof: 0,
        speed: 4,
        armor: 0,
        verses: [1000; 11],
        secondary: None,
    };
    let mut b = Battle::new(
        8,
        6,
        vec![
            u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 5),
        ],
        open_map(8, 6),
    );
    assert!(!b.campaign);
    assert!(b.configure(1, tank_spec));
    assert!(b.configure(2, foe_spec));
    assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
    assert!(b.seed_turret(1, 0));
    assert!(b.order_idle(1));
    let hp0 = b.units().iter().find(|u| u.id == 2).unwrap().hp;
    for _ in 0..80 {
        b.tick();
    }
    assert!(b.order_idle(1), "bare sim must not auto re-lock Guard");
    assert!(b.shots().is_empty());
    assert_eq!(b.units().iter().find(|u| u.id == 2).unwrap().hp, hp0);
}

#[test]
fn campaign_events_new_clear_mode_switch_and_manual_order() {
    let mut b = Battle::new(
        4,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ],
        open_map(4, 1),
    );
    assert!(
        b.campaign_events().is_empty(),
        "new battle starts with no campaign events"
    );
    b.record_campaign_event(CampaignEvent::Sold { id: 9 });
    assert!(
        b.campaign_events().is_empty(),
        "non-campaign must not grow the buffer"
    );

    b.set_campaign(true);
    assert!(b.campaign_events().is_empty());
    b.record_campaign_event(CampaignEvent::Sold { id: 2 });
    b.record_campaign_event(CampaignEvent::Destroyed { id: 2, attacker: 1 });
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Sold { id: 2 },
            CampaignEvent::Destroyed { id: 2, attacker: 1 },
        ]
    );
    b.clear_campaign_events();
    assert!(b.campaign_events().is_empty());
    // Capacity reuse: more records after clear keep order.
    b.record_campaign_event(CampaignEvent::Deleted { id: 2 });
    assert_eq!(b.campaign_events(), &[CampaignEvent::Deleted { id: 2 }]);

    b.set_campaign(false);
    assert!(
        b.campaign_events().is_empty(),
        "disabling campaign clears the observe buffer"
    );
    b.record_campaign_event(CampaignEvent::Deleted { id: 1 });
    assert!(b.campaign_events().is_empty());
    b.set_campaign(true);
    assert!(
        b.campaign_events().is_empty(),
        "enabling campaign also clears"
    );
}

#[test]
fn campaign_events_capture_then_script_delete_chain() {
    let mut b = Battle::new(
        8,
        4,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1),
            u(2, SIDE_ENEMY, KIND_BASE, 2, 1),
            u(3, SIDE_ENEMY, KIND_INFANTRY, 6, 1),
        ],
        open_map(8, 4),
    );
    assert!(b.configure_special(
        1,
        Special {
            engineer: true,
            ..Special::default()
        }
    ));
    assert!(b.configure_special(
        2,
        Special {
            capturable: true,
            ..Special::default()
        }
    ));
    b.set_campaign(true);
    assert!(b.capture(1, 2));
    // Production path: capture resolves on the engineer tick inside `tick`.
    b.tick();
    b.script_delete(SIDE_ENEMY, &[3]);
    assert_eq!(
        b.campaign_events(),
        &[
            CampaignEvent::Enter {
                target: 2,
                actor: 1
            },
            CampaignEvent::Consumed { id: 1 },
            CampaignEvent::OwnerChanged { id: 2 },
            CampaignEvent::Deleted { id: 3 },
        ]
    );
    b.clear_campaign_events();
    assert!(b.campaign_events().is_empty());
    // Fresh battle has an independent empty buffer.
    let fresh = Battle::new(
        2,
        1,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
        open_map(2, 1),
    );
    assert!(fresh.campaign_events().is_empty());
}

#[test]
fn planned_spots_precede_unassigned_ids_and_do_not_consume_their_draws() {
    let create = |plan: &[(u32, u8)]| {
        Battle::new_with_infantry_plan(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(4, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
                u(5, SIDE_ENEMY, KIND_BASE, 11, 0),
            ],
            open_map(12, 1),
            Some(3),
            plan,
        )
    };
    let first_draw = create(&[]).unit_sub_cell(1);
    let mut b = create(&[(3, 2), (2, 4), (1, 3)]);
    assert_eq!(b.unit_sub_cell(4), first_draw);
    b.reseed_infantry_subs();
    for (id, spot) in [(1, 3), (2, 4), (3, 2)] {
        assert_eq!(b.unit_sub_cell(id), Some(spot));
        assert_eq!(b.occ_subs.sub_slots(0, 0).unwrap().get(spot), Some(id));
    }
    let partial = create(&[(3, 2), (2, 4)]);
    assert_eq!(partial.unit_sub_cell(1), Some(3));
    assert_eq!(partial.unit_sub_cell(2), Some(4));
    assert_eq!(partial.unit_sub_cell(3), Some(2));
}

#[test]
fn opening_spots_are_seeded_and_release_only_the_departing_soldier() {
    let create = |seed| {
        Battle::new_with_infantry_seed(
            12,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(3, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(4, SIDE_ENEMY, KIND_BASE, 11, 0),
            ],
            open_map(12, 1),
            Some(seed),
        )
    };
    let spots = |battle: &Battle| [1, 2, 3].map(|id| battle.unit_sub_cell(id).unwrap());
    let mut battle = create(2);
    let initial = spots(&battle);
    assert_eq!(initial, spots(&create(2)));
    assert_ne!(initial, spots(&create(3)));
    let mut sorted = initial;
    sorted.sort_unstable();
    assert_eq!(sorted, [2, 3, 4]);
    battle.move_to(&[1], 2, 0);
    battle.tick();
    assert_eq!(battle.units()[0].x, 1);
    let stayers = battle.occ_subs.sub_slots(0, 0).unwrap();
    assert!(stayers.is_free(initial[0]));
    assert_eq!(stayers.get(initial[1]), Some(2));
    assert_eq!(stayers.get(initial[2]), Some(3));
    let next = battle.unit_sub_cell(1).unwrap();
    assert_eq!(battle.occ_subs.sub_slots(1, 0).unwrap().get(next), Some(1));
}

#[test]
fn multi_infantry_sub_cells_birth_and_death_preserve_stayers() {
    let mut b = Battle::new(
        3,
        1,
        vec![
            u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        ],
        open_map(3, 1),
    );
    // Stack on one tile via claim (birth path).
    for u in &mut b.units {
        u.x = 0;
        u.y = 0;
    }
    b.occ_dirty = true;
    b.ensure_occupancy();
    let slots = b.occ_subs.sub_slots(0, 0).unwrap();
    assert_eq!(slots.occupied_count(), 3);
    let held: alloc::vec::Vec<u32> = slots
        .slots()
        .iter()
        .copied()
        .filter(|&id| id != 0)
        .collect();
    assert!(held.contains(&1) && held.contains(&2) && held.contains(&3));
    // Death of the unit that owns the layer mark must promote a stayer.
    let ci = b.cell_index(0, 0).unwrap();
    let owner_mark = b.layer_mark(ci, MOBILITY_LAND);
    let owner_ui = owner_mark.saturating_sub(1) as usize;
    let owner_id = b.units[owner_ui].id;
    b.units[owner_ui].hp = 0;
    b.occ_clear_unit_cells(owner_ui);
    let slots = b.occ_subs.sub_slots(0, 0).unwrap();
    assert!(
        !slots.slots().contains(&owner_id),
        "dead unit must release sub-cell"
    );
    assert_eq!(slots.occupied_count(), 2, "both stayers remain");
    let mark = b.layer_mark(ci, MOBILITY_LAND);
    assert!(
        mark != 0 && b.mark_is_living_infantry(mark),
        "vacate must promote a stayer, not leave a hole under co-located infantry"
    );
}

#[test]
fn infantry_claim_refuses_to_overwrite_stayer_slot() {
    let mut b = Battle::new(
        2,
        1,
        vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
        open_map(2, 1),
    );
    assert_eq!(b.infantry_claim_at(1, 0, 0, Some(2)), Some(2));
    // Direct occupy of the held slot by another id must fail.
    assert!(!b.occ_subs.sub_slots_mut(0, 0).unwrap().occupy(2, 9));
    assert_eq!(b.occ_subs.sub_slots(0, 0).unwrap().get(2), Some(1));
    // Newcomer gets a different free sub-cell.
    assert_eq!(b.infantry_claim_at(2, 0, 0, Some(2)), Some(4));
}

#[test]
fn multiple_holes_remap_stacked_predecessors_like_repainting() {
    let mut b = Battle::new(
        10,
        3,
        vec![
            u(1, SIDE_ENEMY, KIND_TANK, 1, 0),
            u(2, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            u(4, SIDE_ENEMY, KIND_TANK, 3, 0),
            u(5, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            u(6, SIDE_PLAYER, KIND_INFANTRY, 4, 0),
            u(7, SIDE_ENEMY, KIND_TANK, 5, 0),
        ],
        open_map(10, 3),
    );
    b.rebuild_occupancy();
    assert_eq!(b.occ_covered.len(), 2);
    for removed in [[1, 4], [3, 6]] {
        for id in removed {
            let i = b.index_of(id).unwrap();
            b.units[i].hp = 0;
        }
        b.cull_dead();
        let (marks, covered) = (b.occ.clone(), b.occ_covered.clone());
        b.rebuild_occupancy();
        assert_eq!(marks, b.occ);
        assert_eq!(covered, b.occ_covered);
    }
}
