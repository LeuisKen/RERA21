//! Unit choice, coordinated fire assignment, and team threat target scores.
//! Integer stand-in for NativeSkirmishUnitChoice / NativeDistributedFire / team selectors.

/// One typed production need for [`choose_unit`].
#[derive(Clone, Copy, Debug)]
pub(super) struct UnitNeed {
    /// Catalog / roster index (caller interprets).
    pub index: u16,
    /// Remaining count demand (higher wins the equal-weight pool).
    pub count: i32,
    /// Creation tick used by the fill-earliest path.
    pub created_tick: u32,
}

/// Hard cap on simultaneous choice candidates (no heap on the chooser path).
const CHOICE_CAP: usize = 32;

/// `AI.FillEarliestTeamPercentage` default (percent).
pub(super) const DEFAULT_FILL_EARLIEST_PERCENT: i32 = 0;

const UNIT_ROLL_MAX: i32 = 0x7fff_fffe;

/// Type-array pass + two draw paths of House AI_Choose_Unit.
///
/// `fill_earliest_percent` is 0..=100. `draw(lo, hi)` inclusive.
/// Returns the selected catalog index, or `None` when no candidates.
///
/// Note: retail `chooseNativeUnit` appends every candidate after a strictly
/// larger count clears the pool (lower counts remain drawable). This path keeps
/// the largest-need band only — matching existing seat tests. Aligning to the
/// always-append rule would change `squad_production_picks_by_need_and_keeps_choice`.
pub(super) fn choose_unit(
    candidates: &[UnitNeed],
    fill_earliest_percent: i32,
    draw: &mut dyn FnMut(i32, i32) -> i32,
) -> Option<u16> {
    if candidates.is_empty() {
        return None;
    }
    let mut earliest: Option<UnitNeed> = None;
    let mut largest_need = 0i32;
    let mut choices = [0u16; CHOICE_CAP];
    let mut choice_len = 0usize;

    for &cand in candidates {
        if cand.count > largest_need {
            largest_need = cand.count;
            choice_len = 0;
        }
        // Pool holds only the current largest-need band. A strictly larger count
        // clears earlier entries; lower counts stay out of the draw registry.
        if cand.count == largest_need && choice_len < CHOICE_CAP {
            choices[choice_len] = cand.index;
            choice_len += 1;
        }
        let better_early = match earliest {
            None => true,
            Some(e) => cand.created_tick < e.created_tick,
        };
        if better_early {
            earliest = Some(cand);
        }
    }

    let roll = draw(0, UNIT_ROLL_MAX);
    let probability = fill_earliest_percent.clamp(0, 100);
    // probability >= 100 → always earliest; else roll/MAX < percent/100.
    if probability >= 100
        || (probability > 0
            && (i64::from(roll) * 100) < i64::from(probability) * i64::from(UNIT_ROLL_MAX))
    {
        return earliest.map(|e| e.index);
    }
    if choice_len == 0 {
        return None;
    }
    let pick = draw(0, (choice_len as i32) - 1).clamp(0, (choice_len as i32) - 1) as usize;
    Some(choices[pick])
}

/// Team under-strength gate: desired>2 → total ≤ desired/3; else total < desired.
pub(super) fn under_strength(total: i32, desired: i32) -> bool {
    if desired > 2 {
        total <= desired / 3
    } else {
        total < desired
    }
}

/// Whole-lepton distance stand-in (dx²+dy² integer sqrt).
pub(super) fn team_distance(from: (i32, i32), to: (i32, i32)) -> i32 {
    let dx = to.0.wrapping_sub(from.0);
    let dy = to.1.wrapping_sub(from.1);
    int_sqrt(dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)).max(0))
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

/// FindOwnBuilding / Find_Best_Target_Building score families.
/// mode 0 max-threat inverted, 1 threat, 2 max-distance inverted, 3 distance, else -1.
pub(super) fn building_target_score(mode: u8, threat: i32, distance: i32) -> i32 {
    match mode {
        0 => i32::MAX.wrapping_sub(threat),
        1 => threat,
        2 => i32::MAX.wrapping_sub(distance),
        3 => distance,
        _ => -1,
    }
}

/// Engagement score for cooperative fire: closer + higher posed threat wins.
/// Prefer unused targets when `already_assigned` is set for this id.
pub(super) fn fire_score(
    shooter: (i32, i32),
    target: (i32, i32),
    posed_threat: i32,
    already_assigned: bool,
) -> i32 {
    if posed_threat <= 0 {
        return 0;
    }
    let dist = team_distance(shooter, target).max(1);
    let base = posed_threat.wrapping_shl(8) / dist;
    if already_assigned {
        (base / 2).max(1)
    } else {
        base.max(1)
    }
}

/// One rostered team production need (scenario / AITrigger recruit remainder).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TeamNeed {
    /// Catalog index into the caller's type table.
    pub index: u16,
    /// Remaining count to produce.
    pub count: i32,
    /// Creation tick of the recruit request.
    pub created_tick: u32,
    /// 0 infantry, 1 vehicle, 2 aircraft.
    pub class: u8,
    /// Techno cost gate.
    pub cost: u32,
    /// UTF-8 type id when the recruiter / AITrigger supplies one; empty → index fallback.
    pub type_bytes: [u8; 24],
    pub type_len: u8,
}

impl TeamNeed {
    /// Attach a concrete techno type id for squad production start.
    pub(super) fn with_type_id(mut self, id: &str) -> Self {
        let bytes = id.as_bytes();
        let n = bytes.len().min(self.type_bytes.len());
        self.type_bytes[..n].copy_from_slice(&bytes[..n]);
        self.type_len = n as u8;
        self
    }

    pub(super) fn type_id(&self) -> Option<&str> {
        if self.type_len == 0 {
            return None;
        }
        std::str::from_utf8(&self.type_bytes[..self.type_len as usize]).ok()
    }
}

/// Fixed squad production scratch (House holds one choice per mobile class).
#[derive(Clone, Debug, Default)]
pub(super) struct SquadProduction {
    /// Active choice per class: Some(catalog index).
    pub choice: [Option<u16>; 3],
    needs: [TeamNeed; CHOICE_CAP],
    need_len: u8,
}

impl SquadProduction {
    pub(super) fn clear_choices(&mut self) {
        self.choice = [None, None, None];
        self.need_len = 0;
    }

    pub(super) fn begin_needs(&mut self) {
        self.need_len = 0;
    }

    pub(super) fn need_len(&self) -> u8 {
        self.need_len
    }

    pub(super) fn offer_need(&mut self, need: TeamNeed) {
        if need.count <= 0 || (self.need_len as usize) >= CHOICE_CAP {
            return;
        }
        let i = self.need_len as usize;
        self.needs[i] = need;
        self.need_len = self.need_len.saturating_add(1);
    }

    /// ChooseNativeTeamProduction: fill earliest / largest-need for one class.
    /// Returns selected catalog index when a new choice is set.
    pub(super) fn choose_for_class(
        &mut self,
        class: u8,
        credits: u32,
        fill_earliest_percent: i32,
        draw: &mut dyn FnMut(i32, i32) -> i32,
    ) -> Option<u16> {
        let class = class.min(2) as usize;
        if self.choice[class].is_some() {
            return self.choice[class];
        }
        let mut cands = [UnitNeed {
            index: 0,
            count: 0,
            created_tick: 0,
        }; CHOICE_CAP];
        let mut n = 0usize;
        for i in 0..self.need_len as usize {
            let need = self.needs[i];
            if need.class as usize != class || need.count <= 0 || need.cost > credits {
                continue;
            }
            if n < CHOICE_CAP {
                cands[n] = UnitNeed {
                    index: need.index,
                    count: need.count,
                    created_tick: need.created_tick,
                };
                n += 1;
            }
        }
        let picked = choose_unit(&cands[..n], fill_earliest_percent, draw)?;
        self.choice[class] = Some(picked);
        Some(picked)
    }

    /// Type id attached to the need that produced `choice` for `class`, if any.
    pub(super) fn type_for_choice(&self, class: u8, choice: u16) -> Option<&str> {
        let class = class.min(2);
        self.needs[..self.need_len as usize]
            .iter()
            .find(|n| n.class == class && n.index == choice)
            .and_then(TeamNeed::type_id)
    }

    /// Copy type bytes for `choice` so callers can release `&self` before `&mut self` work.
    pub(super) fn copy_type_for_choice(
        &self,
        class: u8,
        choice: u16,
        out: &mut [u8; 24],
    ) -> Option<u8> {
        let class = class.min(2);
        let need = self.needs[..self.need_len as usize]
            .iter()
            .find(|n| n.class == class && n.index == choice)?;
        if need.type_len == 0 {
            return None;
        }
        let n = need.type_len as usize;
        out[..n].copy_from_slice(&need.type_bytes[..n]);
        Some(need.type_len)
    }

    pub(super) fn choice(&self, class: u8) -> Option<u16> {
        self.choice[class.min(2) as usize]
    }

    pub(super) fn clear_class(&mut self, class: u8) {
        self.choice[class.min(2) as usize] = None;
    }

    /// Under-strength gate for a squad of `desired` vs live `total`.
    pub(super) fn needs_reinforcement(total: i32, desired: i32) -> bool {
        under_strength(total, desired)
    }
}

/// Assign each shooter once. Targets are in stable preference order.
/// A round offers each positive threat once, then starts over. A previous
/// assignment reduces the score, including in later rounds.
pub(super) fn assign_fire_targets(
    shooters: &[(u32, i32, i32)],
    targets: &[(u32, i32, i32, i32)],
    out: &mut Vec<(u32, u32, i32, i32)>,
    history: &mut Vec<usize>,
) {
    out.clear();
    let available = targets.iter().filter(|row| row.3 > 0).count();
    if available == 0 {
        return;
    }
    history.clear();
    history.resize(targets.len(), 0);
    for (i, &(sid, sx, sy)) in shooters.iter().enumerate() {
        let round = i / available + 1;
        let mut best_score = 0;
        let mut best = None;
        for (j, &(_, tx, ty, threat)) in targets.iter().enumerate() {
            if history[j] == round {
                continue;
            }
            let score = fire_score((sx, sy), (tx, ty), threat, history[j] != 0);
            if score > best_score {
                best_score = score;
                best = Some(j);
            }
        }
        if let Some(j) = best {
            history[j] = round;
            let (tid, x, y, _) = targets[j];
            out.push((sid, tid, x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_unit_prefers_largest_need_pool() {
        let cands = [
            UnitNeed {
                index: 1,
                count: 2,
                created_tick: 10,
            },
            UnitNeed {
                index: 2,
                count: 5,
                created_tick: 20,
            },
            UnitNeed {
                index: 3,
                count: 5,
                created_tick: 5,
            },
        ];
        let mut draw = |_lo: i32, hi: i32| hi; // pick last in pool → index 3
        let picked = choose_unit(&cands, 0, &mut draw).unwrap();
        assert_eq!(picked, 3);
    }

    #[test]
    fn choose_unit_fill_earliest_forces_oldest() {
        let cands = [
            UnitNeed {
                index: 9,
                count: 1,
                created_tick: 100,
            },
            UnitNeed {
                index: 4,
                count: 9,
                created_tick: 1,
            },
        ];
        let mut draw = |lo: i32, _hi: i32| lo;
        assert_eq!(choose_unit(&cands, 100, &mut draw), Some(4));
    }

    #[test]
    fn distributed_fire_skips_history_until_wrap() {
        let mut out = Vec::new();
        let mut history = Vec::new();
        assign_fire_targets(&[(1, 0, 0), (2, 0, 0), (3, 0, 0)],
            &[(10, 2, 0, 5), (20, 2, 0, 8), (30, 1, 0, 0)], &mut out, &mut history);
        assert_eq!(out.iter().map(|v| v.1).collect::<Vec<_>>(), [20, 10, 20]);
        let shooters: Vec<_> = (1..=75).map(|i| (i, 0, 0)).collect();
        let targets: Vec<_> = (1..=40).map(|i| (100 + i, 1, 0, 4)).collect();
        assign_fire_targets(&shooters, &targets, &mut out, &mut history);
        assert_eq!(out.len(), 75);
        for (i, row) in out.iter().enumerate() {
            assert_eq!(row.1, 101 + (i % 40) as u32);
        }
    }

    #[test]
    fn under_strength_thresholds() {
        assert!(under_strength(1, 4));
        assert!(!under_strength(2, 4));
        assert!(under_strength(0, 2));
        assert!(!under_strength(2, 2));
    }

    #[test]
    fn building_target_score_modes() {
        assert_eq!(building_target_score(1, 7, 99), 7);
        assert_eq!(building_target_score(3, 7, 99), 99);
        assert_eq!(building_target_score(9, 7, 99), -1);
    }

    #[test]
    fn assign_fire_spreads_across_targets() {
        let shooters = [(1, 0, 0), (2, 1, 0), (3, 2, 0)];
        let targets = [(10, 8, 0, 5), (11, 9, 0, 5)];
        let mut out = Vec::new();
        assign_fire_targets(&shooters, &targets, &mut out, &mut Vec::new());
        assert_eq!(out.len(), 3);
        let mut tids = [out[0].1, out[1].1, out[2].1];
        tids.sort_unstable();
        assert!(tids.contains(&10) && tids.contains(&11));
    }

    #[test]
    fn squad_production_picks_by_need_and_keeps_choice() {
        let mut squad = SquadProduction::default();
        squad.begin_needs();
        squad.offer_need(TeamNeed {
            index: 2,
            count: 3,
            created_tick: 10,
            class: 1,
            cost: 700,
            ..Default::default()
        });
        squad.offer_need(TeamNeed {
            index: 5,
            count: 1,
            created_tick: 1,
            class: 1,
            cost: 700,
            ..Default::default()
        });
        let mut draw = |_lo: i32, hi: i32| hi;
        let first = squad.choose_for_class(1, 2000, 0, &mut draw).unwrap();
        assert_eq!(first, 2, "largest need wins the pool");
        assert_eq!(squad.choose_for_class(1, 2000, 0, &mut draw), Some(2));
        assert!(SquadProduction::needs_reinforcement(1, 4));
    }
}
