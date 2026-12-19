//! Base-defense force ratios, site ranking helpers, and RespondToBaseAttack troop picks.
//! Integer-only stand-in for NativeSkirmishDefense / NativeBaseDefenseResponse.

/// Air / armor / infantry force or coverage totals.
pub(super) type DefenseValues = [i32; 3];

const AIR: usize = 0;
const ARMOR: usize = 1;
const INFANTRY: usize = 2;

/// Fallback category walk when the preferred gap has no candidates: armor, infantry, air.
const STRONGEST_EMPTY_FALLBACK: [usize; 3] = [ARMOR, INFANTRY, AIR];

/// Default `AI.ComputerBaseDefenseResponse` over-response factor.
pub(super) const DEFAULT_RESPONSE_FACTOR: i32 = 3;

/// Chebyshev cells from the seat base centre that count as "on the yard" for
/// RespondToBaseAttack proximity stand-in. Hostiles farther out wait for a
/// selected rival before wave moves (see `issue_attack` tests).
pub(super) const YARD_RESPONSE_RADIUS: i32 = 4;

/// Retained six-slot responder list (retail starts with minimum 0).
pub(super) struct DefenseSelection {
    minimum: i32,
    budget: i32,
    slots: [(u32, i32); 6],
    len: u8,
}

impl DefenseSelection {
    pub(super) fn new(budget: i32) -> Self {
        Self {
            minimum: 0,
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
    pub(super) fn consider(&mut self, member: u32, mut score: i32, infantry: bool, self_anchor: bool) {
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
        let len = self.len as usize;
        if len < 6 {
            self.slots[len] = (member, score);
            self.len = self.len.saturating_add(1);
            return;
        }
        if score <= self.minimum {
            return;
        }
        let previous_minimum = self.minimum;
        self.minimum = score;
        for slot in self.slots.iter_mut() {
            if slot.1 == previous_minimum {
                *slot = (member, score);
            } else if slot.1 < self.minimum {
                self.minimum = slot.1;
            }
        }
    }

    /// Highest score first (stable bubble, fixed six).
    pub(super) fn ranked(&self) -> [(u32, i32); 6] {
        let mut ranked = self.slots;
        let n = self.len as usize;
        for i in 0..n {
            for later in (i + 1)..n {
                if ranked[i].1 < ranked[later].1 {
                    ranked.swap(i, later);
                }
            }
        }
        ranked
    }

    pub(super) fn len(&self) -> u8 {
        self.len
    }
}

/// Score for one idle combatant answering a base attacker.
///
/// `range` / `speed` are lepton-ish integers (range_256, speed×256/100).
/// `threat` is the member's posed threat (≥1 when eligible).
pub(super) fn defense_score(
    attacker: Option<(i32, i32)>,
    current: (i32, i32),
    range: i32,
    speed: i32,
    threat: i32,
    targeting_attacker: bool,
    busy_other_armed: bool,
    harvest: bool,
) -> i32 {
    let Some((ax, ay)) = attacker else {
        return 0;
    };
    if targeting_attacker {
        return (-threat) | 0;
    }
    if busy_other_armed || harvest || threat == 0 {
        return 0;
    }
    let dist = chebyshev_lepton(current, (ax, ay));
    let remaining = dist.saturating_sub(range);
    let score = threat.wrapping_shl(10);
    if remaining <= 0 {
        return score;
    }
    let travel = if speed <= 1 {
        remaining
    } else if speed > 0 {
        (remaining / speed).max(1)
    } else {
        1
    };
    (score / travel).max(1)
}

fn chebyshev_lepton(a: (i32, i32), b: (i32, i32)) -> i32 {
    // Cell coords treated as already-scaled when callers pass cells×256;
    // for cell-space callers, range/speed should match the same unit.
    (a.0 - b.0).abs().max((a.1 - b.1).abs())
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
    force[category] = force[category].saturating_add(cost as i32);
}

/// Integer threat ratios in parts-per-1000 (sum ≈ 1000). No enemy → equal thirds.
pub(super) fn threat_ratios(
    force: Option<DefenseValues>,
    fudge: i32,
    draw: &mut dyn FnMut(i32, i32) -> i32,
) -> DefenseValues {
    const THIRD: i32 = 333;
    let Some(force) = force else {
        return [THIRD, THIRD, 334];
    };
    let mut values = [0i32; 3];
    for i in 0..3 {
        let floored = force[i].saturating_add(3000);
        let range = ((i64::from(fudge) * i64::from(floored)) / 100) as i32;
        let delta = draw(-range, range);
        values[i] = floored.saturating_add(delta);
    }
    let total = values[0].saturating_add(values[1]).saturating_add(values[2]);
    if total <= 0 {
        return [THIRD, THIRD, 334];
    }
    [
        (values[0] * 1000) / total,
        (values[1] * 1000) / total,
        (values[2] * 1000) / total,
    ]
}

/// Defense building already on the map (cell + anti-air/armor/infantry values).
#[derive(Clone, Copy)]
pub(super) struct DefenseBuilding {
    pub cell: (i32, i32),
    pub values: DefenseValues,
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
        let sum = b.values[0].saturating_add(b.values[1]).saturating_add(b.values[2]);
        if sum <= 0 {
            continue;
        }
        let q = defense_quadrant(b.cell.0 - center.0, b.cell.1 - center.1);
        for c in 0..3 {
            coverage[q][c] = coverage[q][c].saturating_add(b.values[c]);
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

    let ratios = threat_ratios(enemy, fudge, draw);
    let mut gap = [0i32; 3];
    for c in 0..3 {
        let covered = if least > 0 && quadrant >= 0 {
            (coverage[quadrant as usize][c] * 1000) / least
        } else {
            0
        };
        gap[c] = ratios[c].saturating_sub(covered);
    }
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
        let mut picks: [DefenseType; 16] = [DefenseType {
            index: 0,
            values: [0; 3],
        }; 16];
        let mut pick_len = 0usize;
        for &cand in candidates.iter().rev() {
            if cand.values[category] > 0 && pick_len < picks.len() {
                picks[pick_len] = cand;
                pick_len += 1;
            }
        }
        if pick_len == 0 {
            continue;
        }
        let mut picked = picks[0];
        if pick_len > 1 {
            let mut total = 0i32;
            for p in picks[..pick_len].iter() {
                total = total.saturating_add(p.values[category]);
            }
            let mut remaining = draw(1, total);
            for p in picks[..pick_len].iter() {
                remaining -= p.values[category];
                if remaining <= 0 {
                    picked = *p;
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
    // Integer stand-in for Sqrt_Approx coverage falloff.
    let distance = int_sqrt(squared.max(1));
    let denom = (distance - 1).saturating_mul(1).saturating_add(10); // (d-1)*0.1+1 → ×10
    let numer = value.max(1).saturating_mul(10);
    numer / denom.max(1)
}

fn int_sqrt(n: i32) -> i32 {
    if n <= 1 {
        return n;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Site weight: coverage<<7 plus facing turn toward the weak quadrant.
pub(super) fn site_weight(
    cell: (i32, i32),
    center: (i32, i32),
    coverage: i32,
    quadrant: i32,
) -> i32 {
    if quadrant == -1 {
        return coverage.wrapping_shl(7);
    }
    let facing = facing_word(cell.0 - center.0, cell.1 - center.1);
    let direction = ((((facing as i32) >> 7) + 1) >> 1) & 255;
    let turn = (quadrant * 2 * 32 - direction).abs();
    let fold = if turn >= 128 { 255 - turn } else { turn };
    coverage.wrapping_shl(7).saturating_add(fold)
}

fn defense_quadrant(dx: i32, dy: i32) -> usize {
    ((((facing_word(dx, dy) as i32) >> 13) + 1) >> 1) as usize & 3
}

/// Compact facing word (0..65535) from cell delta — integer atan stand-in.
fn facing_word(dx: i32, dy: i32) -> u16 {
    // Deterministic octant approximation; enough for quadrant / site ranking.
    let ax = dx.unsigned_abs();
    let ay = dy.unsigned_abs();
    let oct = if ax == 0 && ay == 0 {
        0u16
    } else if ay * 2 <= ax {
        if dx >= 0 {
            0
        } else {
            4
        }
    } else if ax * 2 <= ay {
        if dy >= 0 {
            2
        } else {
            6
        }
    } else if dx >= 0 && dy >= 0 {
        1
    } else if dx < 0 && dy >= 0 {
        3
    } else if dx < 0 && dy < 0 {
        5
    } else {
        7
    };
    oct.wrapping_mul(8192)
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

/// Legacy cost/strength floor — kept for call sites that lack weapon flags.
pub(super) fn posed_threat_proxy(cost: u32, strength: i32) -> i32 {
    let from_cost = (cost / 100).max(1) as i32;
    if strength > 0 {
        from_cost.max(strength / 100).max(1)
    } else {
        from_cost
    }
}

/// Anti-air / armor / infantry coverage from live weapon targets + base-defense flag.
///
/// `targets`: 0 none, 1 ground, 2 air, 3 both. Missing Anti*Value INI fields are
/// approximated from weapon damage (and cost when only IsBaseDefense is set).
pub(super) fn defense_weapon_values(
    cost: u32,
    is_base_defense: bool,
    primary: Option<(u8, i32)>,
    secondary: Option<(u8, i32)>,
) -> DefenseValues {
    let mut values = [0i32; 3];
    let apply = |values: &mut DefenseValues, targets: u8, damage: i32| {
        let d = damage.max(0);
        if d == 0 {
            return;
        }
        match targets {
            2 => values[AIR] = values[AIR].saturating_add(d),
            1 => {
                values[ARMOR] = values[ARMOR].saturating_add(d);
                values[INFANTRY] = values[INFANTRY].saturating_add(d / 2);
            }
            3 => {
                values[AIR] = values[AIR].saturating_add(d);
                values[ARMOR] = values[ARMOR].saturating_add(d);
                values[INFANTRY] = values[INFANTRY].saturating_add(d / 2);
            }
            _ => {}
        }
    };
    if let Some((t, d)) = primary {
        apply(&mut values, t, d);
    }
    if let Some((t, d)) = secondary {
        apply(&mut values, t, d);
    }
    let sum = values[0].saturating_add(values[1]).saturating_add(values[2]);
    if sum == 0 && is_base_defense {
        let c = cost as i32;
        return [c / 4, c / 2, c / 3];
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defense_score_zero_without_attacker_or_threat() {
        assert_eq!(defense_score(None, (0, 0), 256, 64, 5, false, false, false), 0);
        assert_eq!(
            defense_score(Some((4, 0)), (0, 0), 256, 64, 0, false, false, false),
            0
        );
        assert_eq!(
            defense_score(Some((4, 0)), (0, 0), 256, 64, 5, false, true, false),
            0
        );
    }

    #[test]
    fn defense_score_refunds_when_already_on_attacker() {
        assert_eq!(
            defense_score(Some((4, 0)), (0, 0), 256, 64, 7, true, false, false),
            -7
        );
    }

    #[test]
    fn selection_keeps_six_best_and_ranks() {
        let mut sel = DefenseSelection::new(100);
        for id in 1..=8 {
            sel.consider(id, id as i32 * 10, false, false);
        }
        assert_eq!(sel.len(), 6);
        let ranked = sel.ranked();
        assert_eq!(ranked[0].0, 8);
        assert!(ranked[0].1 >= ranked[1].1);
    }

    #[test]
    fn threat_ratios_equal_without_force() {
        let mut draw = |lo: i32, hi: i32| {
            let _ = (lo, hi);
            0
        };
        let r = threat_ratios(None, 10, &mut draw);
        assert_eq!(r[0] + r[1] + r[2], 1000);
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
    fn response_budget_scales_threat() {
        assert_eq!(response_budget(4, DEFAULT_RESPONSE_FACTOR), 12);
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
    fn defense_weapon_values_split_air_and_ground() {
        let aa = defense_weapon_values(1000, false, Some((2, 40)), None);
        assert_eq!(aa[AIR], 40);
        assert_eq!(aa[ARMOR], 0);
        let dual = defense_weapon_values(1000, false, Some((3, 20)), Some((2, 50)));
        assert_eq!(dual[AIR], 70);
        assert!(dual[ARMOR] > 0);
        let bare = defense_weapon_values(1200, true, None, None);
        assert_eq!(bare, [300, 600, 400]);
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
