//! Script building / follow / scout target selection for TeamType actions
//! 1/10/46/47/48/53/54/58/59.
//! Preference and BuildingTypes ordinal are packed in `param` for typed picks;
//! gather/scout/waypoint lines ignore type preference and use nearest / footprint cover.
//! FollowFriendlies / Scout are invoked per-member by the team interpreter so each
//! unit receives its own destination; gather / move-building stay team-anchored.

use std::collections::HashMap;

use rera21_sim::battle::{Battle, KIND_BASE, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER};

use super::Action;

const ACT_ATTACK_WAYPOINT: u32 = 1;
const ACT_FOLLOW_FRIENDLIES: u32 = 10;
const ACT_ATTACK_ENEMY_BUILDING: u32 = 46;
const ACT_MOVE_TO_ENEMY_BUILDING: u32 = 47;
const ACT_SCOUT: u32 = 48;
const ACT_GATHER_AT_ENEMY: u32 = 53;
const ACT_GATHER_AT_BASE: u32 = 54;
const ACT_MOVE_TO_OWN_BUILDING: u32 = 58;
const ACT_ATTACK_BUILDING_AT_WAYPOINT: u32 = 59;

const PREF_LEAST_THREAT: u32 = 0;
const PREF_GREATEST_THREAT: u32 = 1;
const PREF_NEAREST: u32 = 2;
const PREF_FARTHEST: u32 = 3;
const PREF_STRIDE: u32 = 65_536;

#[derive(Clone, Copy)]
enum Pool {
    Enemy,
    Own,
}

/// Pick a script building / follow / scout objective: `(id, x, y)` or `None` when nothing matches.
/// `owners` maps unit id → house pop index for FollowFriendlies same-House picks; empty → side only.
pub(super) fn choose(
    battle: &Battle,
    side: u8,
    members: &[u32],
    action: Action,
    waypoints: &HashMap<u32, (i32, i32)>,
    ordinals: &HashMap<u32, usize>,
) -> Option<(u32, i32, i32)> {
    choose_with_owners(battle, side, members, action, waypoints, ordinals, None)
}

/// Same as [`choose`], with optional house ownership for FollowFriendlies (10).
pub(super) fn choose_with_owners(
    battle: &Battle,
    side: u8,
    members: &[u32],
    action: Action,
    waypoints: &HashMap<u32, (i32, i32)>,
    ordinals: &HashMap<u32, usize>,
    owners: Option<&HashMap<u32, usize>>,
) -> Option<(u32, i32, i32)> {
    let param = action.param;
    match action.kind {
        ACT_FOLLOW_FRIENDLIES => pick_follow_friendly(battle, side, members, owners),
        ACT_ATTACK_ENEMY_BUILDING | ACT_MOVE_TO_ENEMY_BUILDING => {
            pick_typed(battle, side, members, param, ordinals, Pool::Enemy)
        }
        ACT_MOVE_TO_OWN_BUILDING => pick_typed(battle, side, members, param, ordinals, Pool::Own),
        // Scout (48) and GatherAtEnemy (53) share nearest enemy building when
        // the native threat rally path is not wired.
        ACT_SCOUT | ACT_GATHER_AT_ENEMY => pick_nearest_any(battle, side, members, Pool::Enemy),
        ACT_GATHER_AT_BASE => pick_nearest_any(battle, side, members, Pool::Own),
        ACT_ATTACK_WAYPOINT | ACT_ATTACK_BUILDING_AT_WAYPOINT => {
            pick_waypoint_cover(battle, param, waypoints)
        }
        _ => None,
    }
}

/// FollowFriendlies (10): first living same-House (else same-side) peer not in `members`.
/// Stable lowest id. Buildings count (native `getOwnedObjects` includes them).
/// No peer → `None` (caller advances without inventing a cell).
fn pick_follow_friendly(
    battle: &Battle,
    side: u8,
    members: &[u32],
    owners: Option<&HashMap<u32, usize>>,
) -> Option<(u32, i32, i32)> {
    // Prefer the house of the lowest-id bound member when a table is present.
    let house = owners.and_then(|map| {
        let mut best: Option<u32> = None;
        for &id in members {
            if map.contains_key(&id) {
                best = Some(match best {
                    Some(b) if id < b => id,
                    Some(b) => b,
                    None => id,
                });
            }
        }
        best.and_then(|id| map.get(&id).copied())
    });
    let mut best: Option<(u32, i32, i32)> = None;
    for u in battle.units() {
        if u.hp <= 0 || u.side != side {
            continue;
        }
        if members.iter().any(|&m| m == u.id) {
            continue;
        }
        if let (Some(want), Some(map)) = (house, owners) {
            if map.get(&u.id).copied() != Some(want) {
                continue;
            }
        }
        match best {
            None => best = Some((u.id, u.x, u.y)),
            Some((bid, _, _)) if u.id < bid => best = Some((u.id, u.x, u.y)),
            _ => {}
        }
    }
    best
}

fn pick_typed(
    battle: &Battle,
    side: u8,
    members: &[u32],
    param: i32,
    ordinals: &HashMap<u32, usize>,
    pool: Pool,
) -> Option<(u32, i32, i32)> {
    // High word = preference (0..=3); low word = BuildingTypes registration ordinal.
    // Negative operands never decode a type index.
    if param < 0 {
        return None;
    }
    let packed = param as u32;
    let preference = packed / PREF_STRIDE;
    let want = (packed % PREF_STRIDE) as usize;
    if preference > PREF_FARTHEST {
        return None;
    }
    let (leader, ox, oy) = super::team_leader(battle, members)?;
    let mut best: Option<Candidate> = None;
    for u in battle.units() {
        if u.hp <= 0 || u.kind != KIND_BASE || ordinals.get(&u.id) != Some(&want) {
            continue;
        }
        // Naming a type also reaches civilian owners. The nearest-of-any-type
        // picks below only look for the opposing side.
        let open = match pool {
            Pool::Own => in_pool(side, u.side, pool),
            Pool::Enemy => battle.script_structure_open(leader, u.id),
        };
        if !open {
            continue;
        }
        let cand = Candidate {
            id: u.id,
            x: u.x,
            y: u.y,
            dist2: dist2(ox, oy, u.x, u.y),
            threat: battle.script_threat(u.id),
        };
        if is_better(preference, cand, best) {
            best = Some(cand);
        }
    }
    best.map(|c| (c.id, c.x, c.y))
}

fn pick_nearest_any(
    battle: &Battle,
    side: u8,
    members: &[u32],
    pool: Pool,
) -> Option<(u32, i32, i32)> {
    let (ox, oy) = super::team_anchor(battle, members);
    let mut best: Option<Candidate> = None;
    for u in battle.units() {
        if u.hp <= 0 || u.kind != KIND_BASE || !in_pool(side, u.side, pool) {
            continue;
        }
        let cand = Candidate {
            id: u.id,
            x: u.x,
            y: u.y,
            dist2: dist2(ox, oy, u.x, u.y),
            threat: 0,
        };
        if is_better(PREF_NEAREST, cand, best) {
            best = Some(cand);
        }
    }
    best.map(|c| (c.id, c.x, c.y))
}

fn pick_waypoint_cover(
    battle: &Battle,
    param: i32,
    waypoints: &HashMap<u32, (i32, i32)>,
) -> Option<(u32, i32, i32)> {
    if param < 0 {
        return None;
    }
    let &(wx, wy) = waypoints.get(&(param as u32))?;
    let mut best: Option<(u32, i32, i32)> = None;
    for u in battle.units() {
        if u.hp <= 0 || u.kind != KIND_BASE {
            continue;
        }
        if !battle.building_covers(u.id, wx, wy) {
            continue;
        }
        match best {
            None => best = Some((u.id, u.x, u.y)),
            Some((bid, _, _)) if u.id < bid => best = Some((u.id, u.x, u.y)),
            _ => {}
        }
    }
    best
}

fn in_pool(team_side: u8, building_side: u8, pool: Pool) -> bool {
    match pool {
        Pool::Own => building_side == team_side,
        Pool::Enemy => match team_side {
            // Neutrals and passive allies are never enemy quarries.
            SIDE_PLAYER => building_side == SIDE_ENEMY,
            SIDE_ENEMY => building_side == SIDE_PLAYER,
            SIDE_ALLY | SIDE_NEUTRAL => false,
            _ => false,
        },
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    id: u32,
    x: i32,
    y: i32,
    dist2: i64,
    threat: u32,
}

fn dist2(ox: i32, oy: i32, x: i32, y: i32) -> i64 {
    let dx = i64::from(x) - i64::from(ox);
    let dy = i64::from(y) - i64::from(oy);
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

fn is_better(preference: u32, cand: Candidate, best: Option<Candidate>) -> bool {
    let Some(best) = best else {
        return true;
    };
    match preference {
        PREF_LEAST_THREAT => {
            cand.threat < best.threat
                || (cand.threat == best.threat
                    && (cand.dist2 < best.dist2 || (cand.dist2 == best.dist2 && cand.id < best.id)))
        }
        PREF_GREATEST_THREAT => {
            cand.threat > best.threat
                || (cand.threat == best.threat
                    && (cand.dist2 < best.dist2 || (cand.dist2 == best.dist2 && cand.id < best.id)))
        }
        PREF_FARTHEST => cand.dist2 > best.dist2 || (cand.dist2 == best.dist2 && cand.id < best.id),
        // PREF_NEAREST and any unexpected mode: nearest + stable id.
        _ => cand.dist2 < best.dist2 || (cand.dist2 == best.dist2 && cand.id < best.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{KIND_INFANTRY, Unit, UnitSpec, default_hp};

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn battle(units: Vec<Unit>) -> Battle {
        let mut b = Battle::new(40, 40, units, vec![false; 40 * 40]);
        b.set_campaign(true);
        b
    }

    fn armed(damage: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: 1,
            range_256: 5 * 256,
            damage,
            rof: 15,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn sparse_ordinal_and_negative_param_yield_no_target() {
        let b = battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(10, SIDE_PLAYER, KIND_BASE, 5, 0),
            unit(11, SIDE_PLAYER, KIND_BASE, 8, 0),
        ]);
        // Sparse registration: only ordinals 0 and 2 exist; index 1 is a hole.
        let mut ordinals = HashMap::new();
        ordinals.insert(10, 0);
        ordinals.insert(11, 2);
        let waypoints = HashMap::new();
        assert_eq!(
            choose(
                &b,
                SIDE_ENEMY,
                &[1],
                Action {
                    kind: ACT_ATTACK_ENEMY_BUILDING,
                    param: 1
                },
                &waypoints,
                &ordinals
            ),
            None
        );
        assert_eq!(
            choose(
                &b,
                SIDE_ENEMY,
                &[1],
                Action {
                    kind: ACT_MOVE_TO_ENEMY_BUILDING,
                    param: -1
                },
                &waypoints,
                &ordinals
            ),
            None
        );
        assert_eq!(
            choose(
                &b,
                SIDE_ENEMY,
                &[1],
                Action {
                    kind: ACT_MOVE_TO_OWN_BUILDING,
                    param: -65_536
                },
                &waypoints,
                &ordinals
            ),
            None
        );
    }

    #[test]
    fn only_a_named_type_reaches_neutral_buildings() {
        let b = battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_NEUTRAL, KIND_BASE, 1, 0),
            unit(3, SIDE_ALLY, KIND_BASE, 2, 0),
            unit(4, SIDE_PLAYER, KIND_INFANTRY, 3, 0),
        ]);
        let mut ordinals = HashMap::new();
        ordinals.insert(2, 0);
        ordinals.insert(3, 0);
        let waypoints = HashMap::new();
        let named = |side, member, param| {
            choose(
                &b,
                side,
                &[member],
                Action {
                    kind: ACT_ATTACK_ENEMY_BUILDING,
                    param,
                },
                &waypoints,
                &ordinals,
            )
            .map(|t| t.0)
        };
        let nearest = (PREF_NEAREST * PREF_STRIDE) as i32;
        assert_eq!(named(SIDE_ENEMY, 1, nearest), Some(2));
        // The player's side is allied to building 3 but not to the neutral one.
        assert_eq!(named(SIDE_PLAYER, 4, nearest), Some(2));
        assert_eq!(named(SIDE_ENEMY, 1, nearest + 1), None);
        assert_eq!(
            choose(
                &b,
                SIDE_ENEMY,
                &[1],
                Action {
                    kind: ACT_GATHER_AT_ENEMY,
                    param: 0
                },
                &waypoints,
                &ordinals
            ),
            None
        );
    }

    #[test]
    fn preference_nearest_farthest_and_threat_with_stable_id() {
        let mut b = battle(vec![
            unit(1, SIDE_ENEMY, KIND_INFANTRY, 0, 0),
            unit(10, SIDE_PLAYER, KIND_BASE, 3, 0),
            unit(11, SIDE_PLAYER, KIND_BASE, 9, 0),
            unit(12, SIDE_PLAYER, KIND_BASE, 3, 0), // same cell as 10 — id breaks ties
        ]);
        assert!(b.configure(10, armed(5)));
        assert!(b.configure(11, armed(50)));
        assert!(b.configure(12, armed(5)));
        let mut ordinals = HashMap::new();
        // Insert in non-id order so selection must not follow HashMap iteration.
        ordinals.insert(11, 0);
        ordinals.insert(12, 0);
        ordinals.insert(10, 0);
        let waypoints = HashMap::new();

        let nearest = choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_ATTACK_ENEMY_BUILDING,
                param: (PREF_NEAREST * PREF_STRIDE) as i32,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(nearest.map(|t| t.0), Some(10));

        let farthest = choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_MOVE_TO_ENEMY_BUILDING,
                param: (PREF_FARTHEST * PREF_STRIDE) as i32,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(farthest.map(|t| t.0), Some(11));

        let t10 = b.script_threat(10);
        let t11 = b.script_threat(11);
        assert_ne!(t10, t11, "configured damages must diverge script_threat");
        let least = choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_ATTACK_ENEMY_BUILDING,
                param: (PREF_LEAST_THREAT * PREF_STRIDE) as i32,
            },
            &waypoints,
            &ordinals,
        );
        let greatest = choose(
            &b,
            SIDE_ENEMY,
            &[1],
            Action {
                kind: ACT_ATTACK_ENEMY_BUILDING,
                param: (PREF_GREATEST_THREAT * PREF_STRIDE) as i32,
            },
            &waypoints,
            &ordinals,
        );
        if t10 < t11 {
            assert_eq!(least.map(|t| t.0), Some(10));
            assert_eq!(greatest.map(|t| t.0), Some(11));
        } else {
            assert_eq!(least.map(|t| t.0), Some(11));
            assert_eq!(greatest.map(|t| t.0), Some(10));
        }
    }

    #[test]
    fn own_building_gather_and_waypoint_footprint_cover() {
        let mut b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(20, SIDE_PLAYER, KIND_BASE, 2, 2),
            unit(21, SIDE_PLAYER, KIND_BASE, 8, 8),
            unit(30, SIDE_ENEMY, KIND_BASE, 5, 5),
        ]);
        assert!(b.reserve_structure(20, 3, 3)); // covers (2..4, 2..4)
        let mut ordinals = HashMap::new();
        ordinals.insert(20, 7);
        ordinals.insert(21, 7);
        ordinals.insert(30, 7);
        let mut waypoints = HashMap::new();
        waypoints.insert(3, (4, 3)); // inside 20's footprint, not the anchor
        waypoints.insert(4, (9, 9)); // uncovered

        let own = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_MOVE_TO_OWN_BUILDING,
                param: (PREF_NEAREST * PREF_STRIDE + 7) as i32,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(own, Some((20, 2, 2)));

        let gather_own = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_GATHER_AT_BASE,
                param: 0,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(gather_own.map(|t| t.0), Some(20));

        let gather_enemy = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_GATHER_AT_ENEMY,
                param: 0,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(gather_enemy, Some((30, 5, 5)));

        let covered = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
                param: 3,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(covered.map(|t| t.0), Some(20));
        assert_eq!(
            choose(
                &b,
                SIDE_PLAYER,
                &[1],
                Action {
                    kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
                    param: 4
                },
                &waypoints,
                &ordinals
            ),
            None
        );
        assert_eq!(
            choose(
                &b,
                SIDE_PLAYER,
                &[1],
                Action {
                    kind: ACT_ATTACK_BUILDING_AT_WAYPOINT,
                    param: -2
                },
                &waypoints,
                &ordinals
            ),
            None
        );
    }

    #[test]
    fn follow_friendly_side_house_and_no_peer() {
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 3, 1),
            unit(3, SIDE_PLAYER, KIND_BASE, 5, 5),
            unit(4, SIDE_ALLY, KIND_INFANTRY, 1, 1), // other side — never follow
            unit(5, SIDE_PLAYER, KIND_INFANTRY, 8, 0),
        ]);
        let waypoints = HashMap::new();
        let ordinals = HashMap::new();
        // Side-only: lowest id peer outside the team (building 3 beats infantry 5).
        assert_eq!(
            choose(
                &b,
                SIDE_PLAYER,
                &[1, 2],
                Action {
                    kind: ACT_FOLLOW_FRIENDLIES,
                    param: 0
                },
                &waypoints,
                &ordinals
            ),
            Some((3, 5, 5))
        );
        // House table: only house-1 peers; id 5 shares house with member 1.
        let mut owners = HashMap::new();
        owners.insert(1, 1);
        owners.insert(2, 0);
        owners.insert(3, 0);
        owners.insert(5, 1);
        assert_eq!(
            choose_with_owners(
                &b,
                SIDE_PLAYER,
                &[1],
                Action {
                    kind: ACT_FOLLOW_FRIENDLIES,
                    param: 0
                },
                &waypoints,
                &ordinals,
                Some(&owners)
            ),
            Some((5, 8, 0))
        );
        // Lone team — no peer.
        assert_eq!(
            choose(
                &b,
                SIDE_ALLY,
                &[4],
                Action {
                    kind: ACT_FOLLOW_FRIENDLIES,
                    param: 0
                },
                &waypoints,
                &ordinals
            ),
            None
        );
    }

    #[test]
    fn scout_matches_gather_enemy_building_and_misses() {
        let b = battle(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(10, SIDE_ENEMY, KIND_BASE, 4, 0),
            unit(11, SIDE_ENEMY, KIND_INFANTRY, 2, 0), // not a building
            unit(12, SIDE_ALLY, KIND_BASE, 1, 0),
        ]);
        let waypoints = HashMap::new();
        let ordinals = HashMap::new();
        let scout = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_SCOUT,
                param: 0,
            },
            &waypoints,
            &ordinals,
        );
        let gather = choose(
            &b,
            SIDE_PLAYER,
            &[1],
            Action {
                kind: ACT_GATHER_AT_ENEMY,
                param: 0,
            },
            &waypoints,
            &ordinals,
        );
        assert_eq!(scout, Some((10, 4, 0)));
        assert_eq!(scout, gather);
        // Ally team has no enemy building pool.
        assert_eq!(
            choose(
                &b,
                SIDE_ALLY,
                &[1],
                Action {
                    kind: ACT_SCOUT,
                    param: 0
                },
                &waypoints,
                &ordinals
            ),
            None
        );
    }
}
