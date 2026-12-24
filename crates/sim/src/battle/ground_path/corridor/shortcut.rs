use super::{Battle, MoverFacts, Point};
use alloc::vec::Vec;

/// The short-range pass examines a prefix of directions. It never limits
/// the length of the retained route or discards cells past that prefix.
const SHORTCUT_LOOKAHEAD: usize = 20;

impl Battle {
    /// Input and output are destination-first. Keep both ends of the
    /// processed section fixed, including the joint with the untouched tail.
    pub(super) fn shortcut_ground_route(&self, route: &mut Vec<u32>, mover: &MoverFacts) {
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
        if !mover.infantry
            && self
                .index_of(mover.id)
                .is_some_and(|i| self.agents[i].worker && self.is_ground_drive(i))
        {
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
    use crate::battle::{KIND_INFANTRY, MOBILITY_LAND, SIDE_PLAYER, Unit};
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
        b.shortcut_ground_route(&mut actual, &b.ground_mover_facts(1, MOBILITY_LAND));
        assert_eq!(actual, route(b, expected), "input {input}");
    }

    #[test]
    fn miners_keep_one_lane_and_leave_obstacles_in_place() {
        let mut b = field();
        b.units[0].kind = crate::battle::KIND_TANK;
        b.set_worker(1, true);
        assert!(b.configure_motion(1, 65));
        assert!(b.configure_locomotor(1, crate::battle::LocomotorKind::Drive));
        // Diagonal sidestep, straight run, opposite diagonal back to lane.
        check(&b, "DSSLS", "SSSSS");
        check(&b, "SDDSD", "SSDDD");
        let mut levels = vec![0; 1600];
        levels[7 * 40 + 5] = 1;
        assert!(b.set_ground_levels(levels));
        check(&b, "DSSL", "DSSL");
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
        b.shortcut_ground_route(&mut invalid, &b.ground_mover_facts(1, MOBILITY_LAND));
        assert_eq!(invalid, saved);
    }

    #[test]
    fn a_shortcut_keeps_the_suffix_and_its_starting_cell() {
        let b = field();
        check(&b, "SSSSSSSSSSSSSSSSSSSESESE", "SSSSSSSSSSSSSSSSSSDSESE");
    }
}
