//! Base-defense force ratios, site ranking helpers, and RespondToBaseAttack troop picks.
use rera21_sim::battle::map_bearing as facing_word;

/// Air / armor / infantry force or coverage totals.
pub(super) type DefenseValues = [i32; 3];

const AIR: usize = 0;
const ARMOR: usize = 1;
const INFANTRY: usize = 2;

/// Fallback category walk when the preferred gap has no candidates: armor, infantry, air.
const STRONGEST_EMPTY_FALLBACK: [usize; 3] = [ARMOR, INFANTRY, AIR];

/// Retained six-slot responder list, best first. Ties keep roster order.
pub(super) struct DefenseSelection {
    budget: i32,
    slots: [(u32, i32); 6],
    len: u8,
}

impl DefenseSelection {
    pub(super) fn new(budget: i32) -> Self {
        Self {
            budget,
            slots: [(0, 0); 6],
            len: 0,
        }
    }

    pub(super) fn budget(&self) -> i32 {
        self.budget
    }

    /// Score ≤ 0: already-engaged attackers refund budget; others ignored.
    /// `self_anchor` multiplies infantry ×100 / others ×10 (yard self-defense).
    pub(super) fn consider(
        &mut self,
        member: u32,
        mut score: i32,
        infantry: bool,
        self_anchor: bool,
    ) {
        if score == 0 {
            return;
        }
        if self_anchor {
            if infantry {
                score = score.saturating_mul(100);
            } else if score > 0 {
                score = score.saturating_mul(10);
            }
        }
        if score < 0 {
            self.budget = self.budget.saturating_add(score);
            return;
        }
        let len = usize::from(self.len);
        let at = self.slots[..len].partition_point(|&(_, prior)| prior >= score);
        if at == self.slots.len() {
            return;
        }
        // Evict just the last member, even when all six have the same score.
        let end = (len + 1).min(self.slots.len());
        self.slots.copy_within(at..end - 1, at + 1);
        self.slots[at] = (member, score);
        self.len = end as u8;
    }

    pub(super) fn ranked(&self) -> [(u32, i32); 6] {
        self.slots
    }

    pub(super) fn len(&self) -> u8 {
        self.len
    }
}

/// All distances, ranges and travel speeds use 1/256 of a cell.
pub(super) fn defense_score(distance: i32, range: i32, speed: i32, threat: i32) -> i32 {
    if threat <= 0 {
        return 0;
    }
    let remaining = distance.saturating_sub(range);
    let score = threat.wrapping_shl(10);
    if remaining <= 0 {
        return score;
    }
    let travel = (remaining / speed.max(1)).max(1);
    (score / travel).max(1)
}

/// Category for a living mobile: 0 air, 1 armor (vehicle), 2 infantry.
pub(super) fn force_category(kind: u8, considered_aircraft: bool) -> usize {
    if considered_aircraft {
        AIR
    } else if kind == 0 {
        INFANTRY
    } else {
        ARMOR
    }
}

/// Accumulate enemy mobile costs into air/armor/infantry buckets.
pub(super) fn accumulate_force(force: &mut DefenseValues, category: usize, cost: u32) {
    if category > 2 {
        return;
    }
    force[category] = force[category].saturating_add(i32::try_from(cost).unwrap_or(i32::MAX));
}

/// Compare shares by cross multiplication so narrow differences survive
/// and equal weights use the same tie order on all peers.
fn threat_weights(
    force: Option<DefenseValues>,
    fudge: i32,
    draw: &mut dyn FnMut(i32, i32) -> i32,
) -> [i64; 3] {
    let Some(force) = force else {
        return [1; 3];
    };
    let values = force.map(|amount| {
        let base = amount.saturating_add(3000);
        let range = (i64::from(fudge) * i64::from(base) / 100).clamp(0, i64::from(i32::MAX)) as i32;
        i64::from(base) + i64::from(draw(-range, range))
    });
    if values.iter().sum::<i64>() <= 0 {
        [1; 3]
    } else {
        values
    }
}

/// Defense building already on the map (cell + anti-air/armor/infantry values).
#[derive(Clone, Copy)]
pub(super) struct DefenseBuilding {
    pub cell: (i32, i32),
    pub values: DefenseValues,
}

impl DefenseBuilding {
    pub(super) fn new(cell: (i32, i32), values: DefenseValues) -> Option<Self> {
        (values.map(i64::from).iter().sum::<i64>() > 0).then_some(Self { cell, values })
    }
}

/// One plannable defense type.
#[derive(Clone, Copy)]
pub(super) struct DefenseType {
    pub index: u16,
    pub values: DefenseValues,
}

/// Choice from [`choose_defense`]: type index, weak quadrant, site-weight closure data.
#[derive(Clone, Copy)]
pub(super) struct DefenseChoice {
    pub index: u16,
    pub quadrant: i32,
    pub category: usize,
}

/// Pick the next base-defense type for the weakest quadrant vs enemy force ratios.
pub(super) fn choose_defense(
    center: (i32, i32),
    buildings: &[DefenseBuilding],
    candidates: &[DefenseType],
    enemy: Option<DefenseValues>,
    fudge: i32,
    draw: &mut dyn FnMut(i32, i32) -> i32,
) -> Option<DefenseChoice> {
    let mut coverage: [DefenseValues; 4] = [[0; 3]; 4];
    for b in buildings {
        if b.cell == center {
            continue;
        }
        let sum = b.values[0]
            .saturating_add(b.values[1])
            .saturating_add(b.values[2]);
        if sum <= 0 {
            continue;
        }
        let q = defense_quadrant(b.cell.0 - center.0, b.cell.1 - center.1);
        for (value, &extra) in coverage[q].iter_mut().zip(&b.values) {
            *value = value.saturating_add(extra);
        }
    }

    let mut least = 999_999i32;
    let mut quadrant: i32 = -1;
    for (index, group) in coverage.iter().enumerate() {
        let total = group[0].saturating_add(group[1]).saturating_add(group[2]);
        if total < least {
            least = total;
            quadrant = index as i32;
        }
    }

    let weights = threat_weights(enemy, fudge, draw);
    let total = i128::from(weights.iter().sum::<i64>());
    let gap: [i128; 3] = core::array::from_fn(|c| {
        if least > 0 && quadrant >= 0 {
            i128::from(weights[c]) * i128::from(least)
                - i128::from(coverage[quadrant as usize][c]) * total
        } else {
            i128::from(weights[c])
        }
    });
    let preferred = if gap[AIR] > gap[ARMOR] && gap[AIR] > gap[INFANTRY] {
        AIR
    } else if gap[ARMOR] > gap[INFANTRY] {
        ARMOR
    } else {
        INFANTRY
    };

    let mut order = [preferred, 0, 0];
    let mut o = 1usize;
    for &fb in &STRONGEST_EMPTY_FALLBACK {
        if fb != preferred && o < 3 {
            order[o] = fb;
            o += 1;
        }
    }

    for &category in &order {
        // Candidates with positive value in this category, reverse registration order.
        let mut picks = candidates.iter().rev().filter(|p| p.values[category] > 0);
        let Some(mut picked) = picks.next() else {
            continue;
        };
        let total = picks.fold(picked.values[category], |n, p| {
            n.saturating_add(p.values[category])
        });
        if total > picked.values[category] {
            let mut remaining = draw(1, total);
            for p in candidates.iter().rev().filter(|p| p.values[category] > 0) {
                remaining -= p.values[category];
                if remaining <= 0 {
                    picked = p;
                    break;
                }
            }
        }
        return Some(DefenseChoice {
            index: picked.index,
            quadrant,
            category,
        });
    }
    None
}

/// Sum of one defense category's coverage influence at `cell` from existing buildings.
pub(super) fn coverage_influence(
    buildings: &[DefenseBuilding],
    cell: (i32, i32),
    category: usize,
) -> i32 {
    let mut total = 0i32;
    for b in buildings {
        if category > 2 {
            break;
        }
        total = total.saturating_add(coverage_at(b.cell, cell, b.values[category]));
    }
    total
}

fn coverage_at(building: (i32, i32), cell: (i32, i32), value: i32) -> i32 {
    let dx = cell.0 - building.0;
    let dy = cell.1 - building.1;
    let squared = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
    if squared >= 36 {
        return 0;
    }
    // Keep the fractional cell distance until the final truncation.
    let distance = (i64::from(squared.max(1)) << 32).isqrt();
    (((i64::from(value.max(1)) * 10) << 16) / ((9 << 16) + distance)) as i32
}

/// Site weight: coverage<<7 plus facing turn toward the weak quadrant.
pub(super) fn site_weight(
    cell: (i32, i32),
    center: (i32, i32),
    coverage: i32,
    quadrant: i32,
) -> i32 {
    if quadrant == -1 {
        return coverage.saturating_mul(128);
    }
    let facing = facing_word(cell.0 - center.0, cell.1 - center.1);
    let direction = ((((facing as i32) >> 7) + 1) >> 1) & 255;
    let turn = (quadrant * 2 * 32 - direction).abs();
    let fold = if turn >= 128 { 255 - turn } else { turn };
    coverage.saturating_mul(128).saturating_add(fold)
}

fn defense_quadrant(dx: i32, dy: i32) -> usize {
    ((((facing_word(dx, dy) as i32) >> 13) + 1) >> 1) as usize & 3
}

/// Budget for a base-defense response: posed_threat × over-response factor.
pub(super) fn response_budget(posed_threat: i32, factor: i32) -> i32 {
    posed_threat.saturating_mul(factor.max(0))
}

/// Live combat range in lepton-ish units from a weapon `range_256` (cells×256).
pub(super) fn combat_range_lepton(range_256: i32) -> i32 {
    range_256.max(0)
}

/// Live ground speed in lepton-ish units: trunc(Speed × 256 / 100).
pub(super) fn combat_speed_lepton(speed: u16) -> i32 {
    (i32::from(speed).saturating_mul(256) / 100).max(0)
}

/// Posed threat for AI targeting / response budgets.
///
/// Prefer an explicit rules ThreatPosed when the binder supplies one. Otherwise
/// armed technos use trunc(cost/100) (retail default scale); harvesters and
/// unarmed / auto-ignored mobiles pose zero.
pub(super) fn posed_threat(
    explicit: Option<i32>,
    cost: u32,
    armed: bool,
    harvester: bool,
    ignore_auto: bool,
) -> i32 {
    if let Some(v) = explicit {
        return v.max(0);
    }
    if harvester || ignore_auto || !armed {
        return 0;
    }
    (cost / 100).max(1) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defenders_use_weapon_reach_and_time_to_contact() {
        assert_eq!(defense_score(256, 256, 64, 0), 0);
        assert_eq!(defense_score(256, 256, 64, 5), 5120);
        assert_eq!(defense_score(768, 256, 64, 5), 640);
        assert_eq!(defense_score(768, 256, 128, 5), 1280);
    }

    #[test]
    fn defending_fire_reduces_the_uncommitted_budget() {
        let mut selection = DefenseSelection::new(13);
        selection.consider(2, -7, false, false);
        assert_eq!(selection.budget(), 6);
        assert_eq!(selection.len(), 0);
    }

    #[test]
    fn selection_keeps_six_best_and_ranks() {
        let mut sel = DefenseSelection::new(100);
        for id in 1..=8 {
            sel.consider(id, id as i32 * 10, false, false);
        }
        assert_eq!(sel.len(), 6);
        let ranked = sel.ranked();
        assert_eq!(ranked.map(|(id, _)| id), [8, 7, 6, 5, 4, 3]);
    }

    #[test]
    fn a_better_responder_displaces_only_one_member_of_a_tie() {
        let mut sel = DefenseSelection::new(100);
        for id in 1..=7 {
            sel.consider(id, 20, false, false);
        }
        sel.consider(8, 80, false, false);
        sel.consider(9, 40, false, false);
        assert_eq!(sel.ranked().map(|(id, _)| id), [8, 9, 1, 2, 3, 4]);
    }

    #[test]
    fn prediction_uses_one_ordered_draw_per_force_only_for_a_known_enemy() {
        assert_eq!(threat_weights(None, 10, &mut |_, _| unreachable!()), [1; 3]);
        let mut limits = Vec::new();
        let weights = threat_weights(Some([0, 1000, 2000]), 25, &mut |lo, hi| {
            limits.push((lo, hi));
            hi
        });
        assert_eq!(limits, [(-750, 750), (-1000, 1000), (-1250, 1250)]);
        assert_eq!(weights, [3750, 5000, 6250]);
    }

    #[test]
    fn choose_defense_prefers_gap_category() {
        let center = (10, 10);
        let buildings = [DefenseBuilding {
            cell: (12, 10),
            values: [50, 0, 0],
        }];
        let candidates = [
            DefenseType {
                index: 1,
                values: [10, 0, 0],
            },
            DefenseType {
                index: 2,
                values: [0, 20, 0],
            },
            DefenseType {
                index: 3,
                values: [0, 0, 30],
            },
        ];
        // Enemy is armor-heavy → prefer anti-armor candidate.
        let enemy = Some([0, 9000, 0]);
        let mut draw = |_lo: i32, hi: i32| hi;
        let choice = choose_defense(center, &buildings, &candidates, enemy, 0, &mut draw).unwrap();
        assert_eq!(choice.index, 2);
        assert_eq!(choice.category, ARMOR);
    }

    #[test]
    fn equal_shares_pick_air_after_covering_each_quadrant_on_the_ground() {
        let guns = [
            DefenseType {
                index: 1,
                values: [0, 19, 60],
            },
            DefenseType {
                index: 2,
                values: [60, 0, 0],
            },
        ];
        let sites = [(0, -6), (6, 0), (0, 6), (-6, 0)].map(|cell| DefenseBuilding {
            cell,
            values: guns[0].values,
        });
        for n in 0..=sites.len() {
            let choice = choose_defense((0, 0), &sites[..n], &guns, None, 0, &mut |_, _| {
                panic!("a single eligible gun needs no draw")
            })
            .unwrap();
            assert_eq!(choice.index, if n == sites.len() { 2 } else { 1 });
        }
    }

    #[test]
    fn response_budget_scales_threat() {
        assert_eq!(response_budget(4, 3), 12);
        assert_eq!(response_budget(4, 0), 0);
    }

    #[test]
    fn combat_range_speed_and_posed_threat() {
        assert_eq!(combat_range_lepton(5 * 256), 1280);
        assert_eq!(combat_speed_lepton(4), 10);
        assert_eq!(posed_threat(Some(7), 1000, true, false, false), 7);
        assert_eq!(posed_threat(None, 500, true, false, false), 5);
        assert_eq!(posed_threat(None, 500, false, true, false), 0);
    }

    #[test]
    fn coverage_uses_map_bearings_and_fractional_distance() {
        for (q, (x, y)) in [(0, -6), (6, 0), (0, 6), (-6, 0)].into_iter().enumerate() {
            assert_eq!(defense_quadrant(x, y), q);
            assert_eq!(site_weight((x, y), (0, 0), 0, q as i32), 0);
        }
        assert_eq!(coverage_at((5, 5), (6, 6), 25), 24);
        assert_eq!(coverage_at((5, 5), (5, 11), 25), 0);
    }

    #[test]
    fn site_weight_and_coverage_are_stable() {
        let buildings = [DefenseBuilding {
            cell: (10, 10),
            values: [0, 40, 0],
        }];
        let influence = coverage_influence(&buildings, (11, 10), ARMOR);
        assert!(influence > 0);
        let w = site_weight((14, 10), (10, 10), influence, 0);
        assert!(w >= influence.wrapping_shl(7));
    }
}
