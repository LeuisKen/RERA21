use super::{Battle, MoverFacts, Point};
use alloc::vec::Vec;

/// The short-range pass examines a prefix of directions. It never limits
/// the length of the retained route or discards cells past that prefix.
const SHORTCUT_LOOKAHEAD: usize = 20;

impl Battle {
    /// Input and output are destination-first. Keep both ends of the
    /// processed section fixed, including the joint with the untouched tail.
    pub(super) fn shortcut_ground_route(
        &self,
        route: &mut Vec<u32>,
        mover: &MoverFacts,
        lane_assist: bool,
    ) {
        if route.len() < 3 {
            return;
        }
        let count = (route.len() - 1).min(SHORTCUT_LOOKAHEAD);
        let joint = route.len() - 1 - count;
        let prefix = &route[joint..];
        let cells = self.cell_count();
        if prefix.iter().any(|&i| i as usize >= cells) {
            return;
        }
        let origin = route[route.len() - 1] as usize;
        let start = self.cell_xy(origin);
        let Some(floor) = self.route_floor(start, origin, mover) else {
            return;
        };
        let mut scratch = [(0, 0); SHORTCUT_LOOKAHEAD];
        let steps = &mut scratch[..count];
        let mut prev = start;
        for (step, &index) in steps.iter_mut().zip(prefix.iter().rev().skip(1)) {
            let at = self.cell_xy(index as usize);
            *step = (at.0 - prev.0, at.1 - prev.1);
            // A cell index alone cannot identify the original deck.
            if shortcut_distance(*step) != 1
                || self.route_floor(at, index as usize, mover) != Some(floor)
            {
                return;
            }
            prev = at;
        }
        let open = |from: Point, to: Point| {
            let (Some(a), Some(b)) = (self.cell_index(from.0, from.1), self.cell_index(to.0, to.1))
            else {
                return false;
            };
            self.route_floor(to, b, mover) == Some(floor)
                && self.ground_edge_arrive(a, b, false, mover) == Some(false)
        };
        let mut changed = shortcut_turns(steps, start, open);
        if lane_assist {
            changed |= straighten_miner(steps, start, open);
        }
        if !changed {
            return;
        }
        // Rebuild toward the origin in place. All original cells and
        // replacement edges have been validated, including the joint.
        let mut write = joint + 1;
        for &(dx, dy) in steps.iter().rev() {
            if (dx, dy) != (0, 0) {
                prev = (prev.0 - dx, prev.1 - dy);
                route[write] = (prev.1 as usize * self.width as usize + prev.0 as usize) as u32;
                write += 1;
            }
        }
        debug_assert_eq!(prev, start);
        route.truncate(write);
    }
}

fn shortcut_distance((x, y): Point) -> i32 {
    x.abs().max(y.abs())
}

/// The sector path can sidestep and return to the same lane, or alternate
/// two headings on a clear road. Only reorder equal-length stretches
/// with fewer turns and check every replacement edge with the normal gate.
fn straighten_miner(
    steps: &mut [Point],
    mut at: Point,
    open: impl Fn(Point, Point) -> bool,
) -> bool {
    let mut len = 0;
    for i in 0..steps.len() {
        if steps[i] != (0, 0) {
            steps[len] = steps[i];
            len += 1;
        }
    }
    steps[len..].fill((0, 0));
    if len < 3 || steps[..len].windows(2).all(|pair| pair[0] == pair[1]) {
        return false;
    }
    let mut changed = false;
    let mut i = 0;
    while i + 2 < len {
        // Count steering at both joins as well as inside the replacement.
        // A sharp turn costs more than a pair of gentle turns.
        let cost = |a, b| i32::from(crate::battle::motion::loco::step_turn_degrees(a, b)).pow(2);
        let mut end = at;
        let mut before = 0;
        let mut best = None;
        let mut saving = 0;
        for j in i..len {
            end = (end.0 + steps[j].0, end.1 + steps[j].1);
            if j > 0 {
                before += cost(steps[j - 1], steps[j]);
            }
            if j < i + 2 {
                continue;
            }
            let old = before
                + if j + 1 < len {
                    cost(steps[j], steps[j + 1])
                } else {
                    0
                };
            if old <= saving {
                continue;
            }
            let [diag, axis] = direct_runs((end.0 - at.0, end.1 - at.1));
            for [(a, n), (b, m)] in [[diag, axis], [axis, diag]] {
                if n == 0 || n + m != j + 1 - i {
                    continue;
                }
                let last = if m == 0 { a } else { b };
                // At the window ends preserve the original approach unless
                // eliminating other turns pays for changing that heading.
                let incoming = steps[i.saturating_sub(1)];
                let outgoing = steps[(j + 1).min(len - 1)];
                let after = cost(incoming, a) + cost(a, last) + cost(last, outgoing);
                if old - after <= saving {
                    continue;
                }
                if runs_open(at, [(a, n), (b, m)], &open) {
                    saving = old - after;
                    best = Some((j, a, n, b, m));
                }
            }
        }
        if let Some((j, a, n, b, m)) = best {
            steps[i..i + n].fill(a);
            steps[i + n..i + n + m].fill(b);
            debug_assert_eq!(i + n + m, j + 1);
            changed = true;
        }
        at = (at.0 + steps[i].0, at.1 + steps[i].1);
        i += 1;
    }
    changed
}

/// Detect turns in the unmodified path. Keep deleted steps as zeroes
/// while scanning so a later turn can extend a previous shortcut.
fn shortcut_turns(steps: &mut [Point], start: Point, open: impl Fn(Point, Point) -> bool) -> bool {
    let mut at = start;
    let mut run: Point = (0, 0);
    let mut span: Point = (0, 0);
    let mut radius = 0;
    let mut base = 0;
    let mut turn: Option<(usize, Point)> = None;
    let mut changed = false;
    for i in 0..steps.len() {
        let (dx, dy) = steps[i];
        let next = (run.0 + dx, run.1 + dy);
        if next.0.abs() < run.0.abs() || next.1.abs() < run.1.abs() {
            if let Some((j, before)) = turn {
                base = j;
                // The next turn starts with the reverse displacement
                // back to the previous turn, not the forward leg.
                span = (before.0 - at.0, before.1 - at.1);
                radius = shortcut_distance(span);
            }
            turn = Some((i, at));
            run = (dx, dy);
        } else {
            run = next;
        }
        at = (at.0 + dx, at.1 + dy);
        span = (span.0 + dx, span.1 + dy);
        let distance = shortcut_distance(span);
        if distance > radius {
            radius = distance;
        } else {
            changed |= shortcut_span(&mut steps[base..=i], at, &open);
        }
    }
    if let Some((j, before)) = turn {
        let distance = shortcut_distance((at.0 - before.0, at.1 - before.1));
        if steps.len() - j > distance as usize + 1 {
            changed |= shortcut_span(&mut steps[j..], at, &open);
        }
    }
    changed
}

fn shortcut_span(steps: &mut [Point], end: Point, open: &impl Fn(Point, Point) -> bool) -> bool {
    // Walk back past the first plateau in the distance from the end,
    // then stop before taking the first step that increases it again.
    let mut first = 0;
    let mut delta = (0, 0);
    let mut peak = 0;
    let mut plateau = false;
    for (i, &(dx, dy)) in steps.iter().enumerate().rev() {
        if (dx, dy) == (0, 0) {
            continue;
        }
        let next = (delta.0 + dx, delta.1 + dy);
        let distance = shortcut_distance(next);
        if distance <= peak {
            plateau = true;
        } else if plateau {
            first = i + 1;
            break;
        } else {
            peak = distance;
        }
        delta = next;
    }
    let [diagonal, axis] = direct_runs(delta);
    let slice = &mut steps[first..];
    for [(a, n), (b, m)] in [[diagonal, axis], [axis, diagonal]] {
        if n == 0 {
            continue;
        }
        let at = (end.0 - delta.0, end.1 - delta.1);
        if runs_open(at, [(a, n), (b, m)], open) {
            slice[..n].fill(a);
            slice[n..n + m].fill(b);
            slice[n + m..].fill((0, 0));
            return true;
        }
    }
    false
}

fn direct_runs((x, y): Point) -> [(Point, usize); 2] {
    let across = x.abs().min(y.abs()) as usize;
    let straight = x.abs().abs_diff(y.abs()) as usize;
    let diagonal = ((x.signum(), y.signum()), across);
    let axis = if x.abs() > y.abs() {
        ((x.signum(), 0), straight)
    } else {
        ((0, y.signum()), straight)
    };
    [diagonal, axis]
}

fn runs_open(
    mut at: Point,
    runs: [(Point, usize); 2],
    open: &impl Fn(Point, Point) -> bool,
) -> bool {
    for ((dx, dy), count) in runs {
        for _ in 0..count {
            let next = (at.0 + dx, at.1 + dy);
            if !open(at, next) {
                return false;
            }
            at = next;
        }
    }
    true
}

#[cfg(test)]
mod shortcut_tests {
    use super::{Battle, Point};
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, LocomotorKind, MOBILITY_LAND, NavalProfile, Order, SIDE_ENEMY,
        SIDE_PLAYER, ShipRules, Unit, UnitSpec,
    };
    use crate::map::terrain::{BridgeDeck, Grid};
    use alloc::vec;
    use alloc::vec::Vec;

    fn field() -> Battle {
        let unit = Unit {
            id: 1,
            x: 5,
            y: 5,
            side: SIDE_PLAYER,
            hp: 100,
            kind: KIND_INFANTRY,
        };
        Battle::new(40, 40, vec![unit], vec![false; 1600])
    }

    fn route(b: &Battle, steps: &str) -> Vec<u32> {
        let (mut x, mut y): Point = (5, 5);
        let mut out = vec![b.cell_index(x, y).unwrap() as u32];
        for d in steps.bytes() {
            let (dx, dy) = match d {
                b'S' => (0, 1),
                b'D' => (1, 1),
                b'L' => (-1, 1),
                b'E' => (1, 0),
                _ => panic!("invalid direction"),
            };
            x += dx;
            y += dy;
            out.push(b.cell_index(x, y).unwrap() as u32);
        }
        out.reverse();
        out
    }

    fn check(b: &Battle, input: &str, expected: &str) {
        let mut actual = route(b, input);
        let mover = b.ground_mover_facts(1, MOBILITY_LAND);
        b.shortcut_ground_route(&mut actual, &mover, b.uses_miner_lane_assist(&mover));
        assert_eq!(actual, route(b, expected), "input {input}");
    }

    fn truck(side: u8) -> Battle {
        let unit = Unit {
            id: 1,
            x: 5,
            y: 5,
            side,
            hp: 100,
            kind: KIND_TANK,
        };
        let mut b = Battle::new(40, 40, vec![unit], vec![false; 1600]);
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        b.manage_skirmish_end();
        b.set_worker(1, true);
        assert!(b.configure(
            1,
            UnitSpec {
                max_hp: 100,
                targets: 0,
                range_256: 0,
                damage: 0,
                rof: 0,
                speed: 4,
                armor: 0,
                verses: [1000; 11],
                secondary: None,
            }
        ));
        assert!(b.configure_naval(
            1,
            NavalProfile {
                ship: Some(ShipRules::new(true, 30_000, 2_000, 500)),
                ..NavalProfile::default()
            }
        ));
        assert!(b.configure_locomotor(1, LocomotorKind::Drive));
        assert!(b.configure_motion(1, 65));
        b
    }

    #[test]
    fn miner_lane_assist_is_opt_in_for_both_move_issuers() {
        for side in [SIDE_PLAYER, SIDE_ENEMY] {
            for enabled in [false, true] {
                let mut b = truck(side);
                assert!(!b.miner_lane_assist());
                b.set_miner_lane_assist(enabled);
                if side == SIDE_PLAYER {
                    b.move_to(&[1], 8, 10);
                } else {
                    b.ai_move_for(side, &[1], 8, 10);
                }
                assert_eq!(b.agents[0].order, Order::Move { x: 8, y: 10 });
                check(&b, "SDDSD", if enabled { "SSDDD" } else { "SDDSD" });
                // Exercise the real search as well as the controlled prefix.
                assert!(b.ground_step((5, 5), (8, 10), 1).is_some());
                assert_eq!(b.ground_path.routes[&1].lane_assist, enabled);
            }
        }
    }

    #[test]
    fn miner_lane_assist_does_not_rewrite_scripted_or_other_drives() {
        let mut b = truck(SIDE_PLAYER);
        b.set_miner_lane_assist(true);
        b.set_worker(1, false);
        b.move_to(&[1], 5, 10);
        check(&b, "DSSLS", "DSSLS");
        b.set_worker(1, true);
        b.set_campaign(true);
        b.script_move(SIDE_PLAYER, &[1], 5, 10);
        assert_eq!(b.agents[0].order, Order::Move { x: 5, y: 10 });
        check(&b, "DSSLS", "DSSLS");
        b.move_to(&[1], 5, 10);
        check(&b, "DSSLS", "DSSLS");
    }

    #[test]
    fn miner_route_cache_does_not_leak_into_an_attack_move_to_the_same_cell() {
        let mut b = truck(SIDE_PLAYER);
        b.set_miner_lane_assist(true);
        b.move_to(&[1], 8, 10);
        let mover = b.ground_mover_facts(1, MOBILITY_LAND);
        // Supply the same A* parent links to both route-finishing passes.
        let cells = route(&b, "SDDSD");
        for pair in cells.windows(2) {
            b.bfs_parent[pair[0] as usize] = pair[1] as i32;
        }
        let start = *cells.last().unwrap() as usize;
        let end = cells[0] as usize;
        assert!(b.retain_ground_route(start, end, false, &mover).is_some());
        assert_eq!(b.ground_path.routes[&1].cells, route(&b, "SSDDD"));
        b.attack_move(&[1], 8, 10);
        assert_eq!(b.agents[0].order, Order::Move { x: 8, y: 10 });
        assert_eq!(b.retained_ground_step((5, 5), (8, 10), &mover), None);
        assert!(b.retain_ground_route(start, end, false, &mover).is_some());
        assert_eq!(b.ground_path.routes[&1].cells, cells);
    }

    #[test]
    fn miner_lane_assist_preserves_the_suffix_and_rechecks_replacement_edges() {
        let mut b = truck(SIDE_PLAYER);
        b.set_miner_lane_assist(true);
        b.move_to(&[1], 5, 10);
        check(&b, "DSSLS", "SSSSS");
        let tail = "DSSLS";
        let pad = "S".repeat(super::SHORTCUT_LOOKAHEAD - tail.len());
        let input = alloc::format!("{tail}{pad}{tail}");
        check(&b, &input, &("S".repeat(super::SHORTCUT_LOOKAHEAD) + tail));
        let mut levels = vec![0; 1600];
        levels[7 * 40 + 5] = 1;
        assert!(b.set_ground_levels(levels));
        check(&b, "DSSLS", "DSSLS");
        let mut grid = Grid::default();
        grid.resize(40, 40);
        assert!(grid.set_bridge(5, 7, BridgeDeck::High, 4, None));
        assert!(b.bind_terrain(grid));
        check(&b, "DSSLS", "DSSLS");
    }

    #[test]
    fn straight_and_diagonal_turns_keep_their_approach() {
        let b = field();
        for (input, expected) in [
            ("SSSSSSSSSDDDDEEEE", "SSSSSDDDDDDDD"),
            ("DDDSLLSSSSSDDEEEEE", "DDDSSSSSSSDDDEE"),
            ("SSSSSSSSSSSDDEEEEEE", "SSSSSDDDDDDDD"),
            ("SSSSSDDDDDDDD", "SSSSSDDDDDDDD"),
            ("DDSLSSSDDDDEEDS", "DDSDDSSSSSDEDD"),
            ("SSSDDDDDDSSDD", "SSSDDDDDDSSDD"),
        ] {
            check(&b, input, expected);
        }
    }

    #[test]
    fn blocked_shortcut_retries_axis_first_without_partial_edits() {
        let mut b = field();
        check(&b, "EDL", "DS");
        let mut levels = vec![0; 1600];
        levels[6 * 40 + 6] = 1;
        assert!(b.set_ground_levels(levels));
        check(&b, "EDL", "SD");
        let mut mask = vec![true; 1600];
        mask[6 * 40 + 5] = false;
        assert!(b.set_playable(mask));
        b.with_path_playable_gate(true, |b| check(b, "EDL", "EDL"));
        check(&b, "EDL", "SD");
    }

    #[test]
    fn no_rewrite_across_an_unknown_deck_or_invalid_cell() {
        for (x, y) in [(6, 5), (6, 7)] {
            let mut b = field();
            let mut grid = Grid::default();
            grid.resize(40, 40);
            assert!(grid.set_bridge(x, y, BridgeDeck::High, 4, None));
            assert!(b.bind_terrain(grid));
            check(&b, "EDL", "EDL");
        }
        let b = field();
        let mut invalid = route(&b, "EDL");
        invalid[2] = u32::MAX;
        let saved = invalid.clone();
        let mover = b.ground_mover_facts(1, MOBILITY_LAND);
        b.shortcut_ground_route(&mut invalid, &mover, false);
        assert_eq!(invalid, saved);
    }

    #[test]
    fn a_shortcut_keeps_the_suffix_and_its_starting_cell() {
        let b = field();
        check(&b, "SSSSSSSSSSSSSSSSSSSESESE", "SSSSSSSSSSSSSSSSSSDSESE");
    }
}
