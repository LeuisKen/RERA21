//! Skirmish house threat memory: anger nodes, strategy clock, selected rival.
//!
//! dense side slots (0..=162 → 160 computer seats), count-sort hit
//! buckets, and a reusable unit roster so >16 factions / >64 wounds are not
//! dropped and production/strategy frames share one index per tick.

use super::Battle;
use super::strategy::{AiRuleKit, DEFAULT_HATE_DELAYS};

/// Highest skirmish owner side (computer seat 160 → side 162).
pub(super) const SIDE_MAX: u8 = 162;
/// Dense side table length (`0..=SIDE_MAX`).
pub(super) const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;

#[inline]
fn side_ok(side: u8) -> bool {
    (side as usize) < SIDE_SLOTS
}

/// One side's cached base cell (NativeSkirmishThreat baseProjections stand-in).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BaseSlot {
    side: u8,
    /// Primary cell when a living techno exists for this side.
    cell: Option<(i32, i32)>,
}

impl BaseSlot {
    pub(super) fn cell(&self) -> Option<(i32, i32)> {
        self.cell
    }
}

/// Dense base index: one slot per side, rebuilt in a single unit pass.
#[derive(Clone, Debug)]
pub(super) struct BaseIndex {
    slots: [BaseSlot; SIDE_SLOTS],
    /// Battle tick of the last full rebuild.
    tick: Option<u32>,
}

impl Default for BaseIndex {
    fn default() -> Self {
        Self {
            slots: [BaseSlot::default(); SIDE_SLOTS],
            tick: None,
        }
    }
}

impl BaseIndex {
    pub(super) fn tick(&self) -> Option<u32> {
        self.tick
    }

    pub(super) fn cell(&self, side: u8) -> Option<(i32, i32)> {
        self.slot(side).and_then(|s| s.cell)
    }

    pub(super) fn slot(&self, side: u8) -> Option<&BaseSlot> {
        if !side_ok(side) {
            return None;
        }
        // Dense table: every valid side has a slot; empty seats keep a default cell.
        Some(&self.slots[side as usize])
    }

    /// One pass over living units: yard → lowest building → lowest any.
    pub(super) fn rebuild(&mut self, b: &Battle, tick: u32) {
        self.slots = [BaseSlot::default(); SIDE_SLOTS];
        self.tick = Some(tick);
        let mut yard = [None::<(u32, i32, i32)>; SIDE_SLOTS];
        let mut building = [None::<(u32, i32, i32)>; SIDE_SLOTS];
        let mut any = [None::<(u32, i32, i32)>; SIDE_SLOTS];
        let mut seen = [false; SIDE_SLOTS];
        for u in b.units() {
            if u.hp <= 0 || !side_ok(u.side) {
                continue;
            }
            let si = u.side as usize;
            seen[si] = true;
            let key = (u.id, u.x, u.y);
            if u.kind == 2 {
                let better_b = match building[si] {
                    None => true,
                    Some((id, _, _)) => u.id < id,
                };
                if better_b {
                    building[si] = Some(key);
                }
                let better_y = match yard[si] {
                    None => true,
                    Some((id, _, _)) => u.id < id,
                };
                if better_y {
                    yard[si] = Some(key);
                }
            }
            let better_a = match any[si] {
                None => true,
                Some((id, _, _)) => u.id < id,
            };
            if better_a {
                any[si] = Some(key);
            }
        }
        for si in 0..SIDE_SLOTS {
            if !seen[si] {
                continue;
            }
            let picked = yard[si].or(building[si]).or(any[si]);
            self.slots[si] = BaseSlot {
                side: si as u8,
                cell: picked.map(|(_, x, y)| (x, y)),
            };
        }
    }

    /// Refresh one side only (ownership / spawn path).
    pub(super) fn rebuild_side(&mut self, b: &Battle, side: u8, tick: u32) {
        if !side_ok(side) {
            debug_assert!(false, "base rebuild_side side out of range: {side}");
            return;
        }
        let mut yard = None::<(u32, i32, i32)>;
        let mut building = None::<(u32, i32, i32)>;
        let mut any = None::<(u32, i32, i32)>;
        for u in b.units() {
            if u.side != side || u.hp <= 0 {
                continue;
            }
            let key = (u.id, u.x, u.y);
            if u.kind == 2 {
                let better_b = match building {
                    None => true,
                    Some((id, _, _)) => u.id < id,
                };
                if better_b {
                    building = Some(key);
                }
                let better_y = match yard {
                    None => true,
                    Some((id, _, _)) => u.id < id,
                };
                if better_y {
                    yard = Some(key);
                }
            }
            let better_a = match any {
                None => true,
                Some((id, _, _)) => u.id < id,
            };
            if better_a {
                any = Some(key);
            }
        }
        let picked = yard.or(building).or(any);
        let si = side as usize;
        self.slots[si] = BaseSlot {
            side,
            cell: picked.map(|(_, x, y)| (x, y)),
        };
        // Always stamp the side so dense lookups stay keyed even when empty.
        debug_assert_eq!(self.slots[si].side, side);
        self.tick = Some(tick);
    }
}

/// One combat wound folded for anger / building-attack (victim-side bucket).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HitPacket {
    pub victim_id: u32,
    pub victim_kind: u8,
    pub firer_id: u32,
    pub firer_side: u8,
    pub damage: i32,
}

/// Frame hit list bucketed by victim side — dense offsets, reusable packet buffer.
/// Count-sort (same family as `sim::spatial`) so every effective wound is kept
/// and every faction with damage gets a range; seats read only their slice.
#[derive(Clone, Debug)]
pub(super) struct FactionHits {
    packets: Vec<HitPacket>,
    /// Exclusive prefix ends: packets for side `s` are `offsets[s]..offsets[s+1]`.
    offsets: [u32; SIDE_SLOTS + 1],
    tick: Option<u32>,
}

impl Default for FactionHits {
    fn default() -> Self {
        Self {
            packets: Vec::new(),
            offsets: [0u32; SIDE_SLOTS + 1],
            tick: None,
        }
    }
}

impl FactionHits {
    pub(super) fn tick(&self) -> Option<u32> {
        self.tick
    }

    /// Packets for `side` in stable wound order within the faction.
    pub(super) fn for_side(&self, side: u8) -> &[HitPacket] {
        if !side_ok(side) {
            return &[];
        }
        let s = side as usize;
        let start = self.offsets[s] as usize;
        let end = self.offsets[s + 1] as usize;
        let end = end.min(self.packets.len());
        let start = start.min(end);
        &self.packets[start..end]
    }

    /// Bucket settled damage by victim side. Preserves relative order inside
    /// each faction. Empty input clears the table for this tick. Never drops a
    /// faction range or an effective (damage > 0) packet for a valid side.
    pub(super) fn rebuild(&mut self, wounds: &[(u32, u8, u8, u32, u8, i32)], tick: u32) {
        self.packets.clear();
        self.offsets = [0; SIDE_SLOTS + 1];
        self.tick = Some(tick);
        if wounds.is_empty() {
            return;
        }
        // Pass 1: counts per victim side (skip non-positive damage / bad side).
        let mut counts = [0u32; SIDE_SLOTS];
        let mut total = 0u32;
        for &(_, victim_side, _, _, _, damage) in wounds {
            if damage <= 0 || !side_ok(victim_side) {
                continue;
            }
            counts[victim_side as usize] = counts[victim_side as usize].saturating_add(1);
            total = total.saturating_add(1);
        }
        if total == 0 {
            return;
        }
        // Inclusive prefix → exclusive ends in offsets[1..=SIDE_SLOTS].
        let mut end = 0u32;
        for (offset, &count) in self.offsets[1..].iter_mut().zip(&counts) {
            end = end.saturating_add(count);
            *offset = end;
        }
        debug_assert_eq!(self.offsets[SIDE_SLOTS], total);
        self.packets.resize(total as usize, HitPacket::default());
        // Cursor table starts at each bucket start (= previous end).
        let mut cursor = [0u32; SIDE_SLOTS];
        cursor.copy_from_slice(&self.offsets[..SIDE_SLOTS]);
        // Pass 2: place in wound order so relative order inside a side is stable.
        for &(victim_id, victim_side, victim_kind, firer_id, firer_side, damage) in wounds {
            if damage <= 0 || !side_ok(victim_side) {
                continue;
            }
            let si = victim_side as usize;
            let at = cursor[si] as usize;
            debug_assert!(at < self.packets.len());
            self.packets[at] = HitPacket {
                victim_id,
                victim_kind,
                firer_id,
                firer_side,
                damage,
            };
            cursor[si] = cursor[si].saturating_add(1);
        }
        debug_assert!(
            (0..SIDE_SLOTS).all(|i| cursor[i] == self.offsets[i + 1]),
            "faction hit bucket cursors must fill every counted slot"
        );
    }
}

/// Living unit roster bucketed by side — one unit pass, shared across seats.
#[derive(Clone, Debug)]
pub(super) struct SideRoster {
    /// Contiguous snaps in side-major order (count-sort).
    entries: Vec<RosterEntry>,
    /// Exclusive prefix ends: side `s` occupies `offsets[s]..offsets[s+1]`.
    offsets: [u32; SIDE_SLOTS + 1],
    tick: Option<u32>,
}

impl Default for SideRoster {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            offsets: [0u32; SIDE_SLOTS + 1],
            tick: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RosterEntry {
    pub id: u32,
    pub kind: u8,
    pub x: i32,
    pub y: i32,
}

impl SideRoster {
    pub(super) fn tick(&self) -> Option<u32> {
        self.tick
    }

    pub(super) fn for_side(&self, side: u8) -> &[RosterEntry] {
        if !side_ok(side) {
            return &[];
        }
        let s = side as usize;
        let start = self.offsets[s] as usize;
        let end = self.offsets[s + 1] as usize;
        let end = end.min(self.entries.len());
        let start = start.min(end);
        &self.entries[start..end]
    }

    /// One living-unit pass: count-sort into reusable `entries` buffer.
    pub(super) fn rebuild(&mut self, b: &Battle, tick: u32) {
        self.entries.clear();
        self.offsets = [0; SIDE_SLOTS + 1];
        self.tick = Some(tick);
        let mut counts = [0u32; SIDE_SLOTS];
        let mut total = 0u32;
        for u in b.units() {
            if u.hp <= 0 || !side_ok(u.side) {
                continue;
            }
            counts[u.side as usize] = counts[u.side as usize].saturating_add(1);
            total = total.saturating_add(1);
        }
        if total == 0 {
            return;
        }
        let mut end = 0u32;
        for (offset, &count) in self.offsets[1..].iter_mut().zip(&counts) {
            end = end.saturating_add(count);
            *offset = end;
        }
        self.entries.resize(total as usize, RosterEntry::default());
        let mut cursor = [0u32; SIDE_SLOTS];
        cursor.copy_from_slice(&self.offsets[..SIDE_SLOTS]);
        // Stable: fill in unit-list order within each side.
        for u in b.units() {
            if u.hp <= 0 || !side_ok(u.side) {
                continue;
            }
            let si = u.side as usize;
            let at = cursor[si] as usize;
            self.entries[at] = RosterEntry {
                id: u.id,
                kind: u.kind,
                x: u.x,
                y: u.y,
            };
            cursor[si] = cursor[si].saturating_add(1);
        }
    }
}

/// Shared frame scratch: one unit pass for bases + roster, one wound pass for hits.
/// Session owns one instance per match; call [`StrategyShare::ensure`] (via
/// [`super::Opponent::prepare_strategy_share`]) at most once per logic tick,
/// then [`super::Opponent::tick_with_share`] per seat. Seat-local `tick` still
/// ensures for single-seat / test paths (no-op when the stamp matches).
/// Visible through `battle::opponent` so [`crate::battle`] can own one per session.
#[derive(Clone, Debug, Default)]
pub(in crate::battle) struct StrategyShare {
    pub(super) houses: Vec<super::recruitment::HouseSample>,
    pub(super) bases: BaseIndex,
    pub(super) hits: FactionHits,
    pub(super) roster: SideRoster,
}

impl StrategyShare {
    /// Rebuild when `tick` differs from the cached stamp.
    pub(super) fn ensure(&mut self, b: &Battle, tick: u32) {
        if self.bases.tick() != Some(tick) {
            self.bases.rebuild(b, tick);
        }
        if self.roster.tick() != Some(tick) {
            self.roster.rebuild(b, tick);
        }
        if self.hits.tick() != Some(tick) {
            self.hits.rebuild(b.settled_wounds(), tick);
        }
    }

    pub(super) fn ready_for(&self, tick: u32) -> bool {
        self.bases.tick() == Some(tick)
            && self.hits.tick() == Some(tick)
            && self.roster.tick() == Some(tick)
    }
}

/// Per-AI anger / enemy selection state. No heap growth on the strategy path.
#[derive(Clone, Debug)]
pub(super) struct ThreatState {
    /// Dense anger scores indexed by peer side (`0` = none).
    anger: [i32; SIDE_SLOTS],
    enemy: Option<u8>,
    /// Last tick the strategy branch ran (`None` until the first run).
    last_strategy_tick: Option<u32>,
    next_strategy_tick: u32,
    /// `General.AINearestEnemy`.
    prefers_nearest: bool,
    /// Hard / medium / easy hate delays (from [`AiRuleKit`]).
    hate_delays: [u32; 3],
    /// Buildings this house lost to capture / transfer (id, current owner, x, y).
    lost: Vec<(u32, u8, i32, i32)>,
    /// Seat-local base cell cache (filled from [`StrategyShare`] or a side rebuild).
    base: BaseSlot,
}

impl Default for ThreatState {
    fn default() -> Self {
        Self {
            anger: [0; SIDE_SLOTS],
            enemy: None,
            last_strategy_tick: None,
            next_strategy_tick: 0,
            prefers_nearest: false,
            hate_delays: DEFAULT_HATE_DELAYS,
            lost: Vec::new(),
            base: BaseSlot::default(),
        }
    }
}

impl ThreatState {
    pub(super) fn apply_rules(&mut self, kit: &AiRuleKit) {
        self.prefers_nearest = kit.prefers_nearest;
        self.hate_delays = kit.hate_delays;
    }

    pub(super) fn enemy(&self) -> Option<u8> {
        self.enemy
    }

    #[cfg(test)]
    pub(super) fn next_strategy_tick(&self) -> u32 {
        self.next_strategy_tick
    }

    #[cfg(test)]
    pub(super) fn set_next_strategy_tick(&mut self, tick: u32) {
        self.next_strategy_tick = tick;
    }

    #[cfg(test)]
    pub(super) fn is_strategy_tick(&self, tick: u32) -> bool {
        self.last_strategy_tick == Some(tick)
    }

    /// Strategy clock still closed for `tick` (no evaluation / no gap roll).
    pub(super) fn strategy_pending(&self, tick: u32) -> bool {
        tick < self.next_strategy_tick
    }

    pub(super) fn anger_of(&self, side: u8) -> i32 {
        if !side_ok(side) {
            return 0;
        }
        self.anger[side as usize]
    }

    pub(super) fn base_cell(&self) -> Option<(i32, i32)> {
        self.base.cell()
    }

    pub(super) fn has_base(&self) -> bool {
        self.base.cell().is_some()
    }

    /// Pull this seat's base cell from a shared index (no unit walk).
    pub(super) fn sync_base_from(&mut self, index: &BaseIndex, side: u8) {
        if let Some(slot) = index.slot(side) {
            self.base = *slot;
            self.base.side = side;
        } else {
            self.base = BaseSlot {
                side,
                ..BaseSlot::default()
            };
        }
    }

    /// Rebuild only this seat's base cell into the local cache.
    pub(super) fn rebuild_base(&mut self, b: &Battle, side: u8) {
        let mut index = BaseIndex::default();
        index.rebuild_side(b, side, b.tick_count());
        self.sync_base_from(&index, side);
    }

    /// Damage packet → anger: trunc((damage / strength) * cost).
    pub(super) fn record_damage(&mut self, peer: u8, damage: i32, strength: i32, cost: u32) {
        if strength <= 0 || damage <= 0 || cost == 0 {
            return;
        }
        let delta = ((i64::from(damage) * i64::from(cost)) / i64::from(strength)) as i32;
        if delta != 0 {
            self.add_anger(peer, delta);
        }
    }

    pub(super) fn add_anger(&mut self, peer: u8, delta: i32) {
        if delta == 0 || !side_ok(peer) {
            return;
        }
        let i = peer as usize;
        let next = self.anger[i].saturating_add(delta);
        self.anger[i] = next;
        self.rescan_local();
    }

    pub(super) fn clear_anger(&mut self, peer: u8) {
        if side_ok(peer) {
            self.anger[peer as usize] = 0;
        }
        self.rescan_local();
    }

    /// Record a building this house lost (capture / transfer).
    pub(super) fn note_lost_building(&mut self, id: u32, new_owner: u8, x: i32, y: i32) {
        if id == 0 {
            return;
        }
        if let Some(slot) = self.lost.iter_mut().find(|s| s.0 == id) {
            *slot = (id, new_owner, x, y);
        } else {
            self.lost.push((id, new_owner, x, y));
        }
    }

    pub(super) fn refresh_lost_buildings(&mut self, battle: &Battle, side: u8) {
        self.lost.retain_mut(|entry| {
            let Some(unit) = super::super::unit_by_sorted_id(battle.units(), entry.0) else {
                return false;
            };
            *entry = (unit.id, unit.side, unit.x, unit.y);
            unit.hp > 0 && unit.side != side
        });
    }

    /// Clear a lost entry when the building dies or returns.
    pub(super) fn clear_lost_building(&mut self, id: u32) {
        self.lost.retain(|entry| entry.0 != id);
    }

    /// First living lost building still owned by a hostile (for engineer reclaim).
    pub(super) fn lost_building(&self) -> Option<(u32, u8, i32, i32)> {
        self.lost.first().copied()
    }

    /// Age anger nodes (House Update before the independent strategy check).
    pub(super) fn age_anger(&mut self, tick: u32) {
        if !tick.is_multiple_of(100) {
            return;
        }
        for score in self.anger.iter_mut() {
            if *score > 1 {
                *score -= 1;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn advance(
        &mut self,
        b: &Battle,
        owner: u8,
        level: u8,
        tick: u32,
        roll_gap: u32,
        has_base: bool,
    ) {
        if self.begin_strategy(b, owner, level, tick, has_base, None) {
            self.schedule(tick, roll_gap);
        }
    }

    pub(super) fn begin_strategy(
        &mut self,
        b: &Battle,
        owner: u8,
        level: u8,
        tick: u32,
        has_base: bool,
        bases: Option<&BaseIndex>,
    ) -> bool {
        self.age_anger(tick);
        if tick < self.next_strategy_tick {
            return false;
        }
        self.last_strategy_tick = Some(tick);

        // Hate-search arms once at start; does not restart when an enemy is found.
        if self.enemy.is_none()
            && has_base
            && tick >= self.hate_delay(level)
            && let Some(peer) = self.pick_seed_peer_indexed(b, owner, bases)
        {
            self.add_anger(peer, 1);
        }

        if let Some(enemy) = self.enemy
            && (b.skirmish_eliminated(enemy) || !side_still_present(b, enemy))
        {
            self.clear_anger(enemy);
            self.enemy = None;
        }
        self.rescan_indexed(b, owner, bases);
        true
    }

    pub(super) fn schedule(&mut self, tick: u32, roll_gap: u32) {
        let gap = 105u32.saturating_add(roll_gap.clamp(1, 7));
        self.next_strategy_tick = tick.saturating_add(gap);
    }

    pub(super) fn rescan_indexed(&mut self, b: &Battle, owner: u8, bases: Option<&BaseIndex>) {
        let mut score = 0i32;
        let mut distance = i32::MAX;
        let mut enemy = None;
        for side in 0..=SIDE_MAX {
            if side == owner || !b.is_combatant(side) {
                continue;
            }
            if b.skirmish_eliminated(side) || b.allied(owner, side) {
                continue;
            }
            let anger = self.anger_of(side);
            if anger <= 0 || anger < score {
                continue;
            }
            let candidate_distance = if self.prefers_nearest {
                base_distance_sq_indexed(b, owner, side, bases, self.base.cell())
            } else {
                0
            };
            if anger == score && (!self.prefers_nearest || candidate_distance >= distance) {
                continue;
            }
            score = anger;
            distance = candidate_distance;
            enemy = Some(side);
        }
        self.enemy = enemy;
    }

    fn rescan_local(&mut self) {
        // Without a battle borrow (damage / clear path), keep the first strict
        // positive maximum in side order among stored anger scores.
        let mut score = 0i32;
        let mut enemy = None;
        for side in 0..=SIDE_MAX {
            let a = self.anger[side as usize];
            if a <= 0 || a < score {
                continue;
            }
            if a == score {
                continue;
            }
            score = a;
            enemy = Some(side);
        }
        self.enemy = enemy;
    }

    fn pick_seed_peer_indexed(
        &self,
        b: &Battle,
        owner: u8,
        bases: Option<&BaseIndex>,
    ) -> Option<u8> {
        let mut first = None;
        let mut nearest = None;
        let mut best_d = i32::MAX;
        for side in 0..=SIDE_MAX {
            if side == owner || !b.is_combatant(side) {
                continue;
            }
            if b.skirmish_eliminated(side) {
                continue;
            }
            // Neutral / observer seats are not combatants; passive allies skipped by hostile.
            if !b.hostile(owner, side) && b.allied(owner, side) {
                continue;
            }
            // Retail walk still nominates the first registered peer (even ally);
            // rescan then excludes allies. Prefer hostile peers for the seed.
            if !b.hostile(owner, side) {
                continue;
            }
            if first.is_none() {
                first = Some(side);
            }
            if self.prefers_nearest {
                let d = base_distance_sq_indexed(b, owner, side, bases, self.base.cell());
                if d < best_d {
                    best_d = d;
                    nearest = Some(side);
                }
            }
        }
        if self.prefers_nearest {
            nearest.or(first)
        } else {
            first
        }
    }

    fn hate_delay(&self, level: u8) -> u32 {
        self.hate_delays[AiRuleKit::row(level)]
    }
}

/// Living construction yard, else lowest-id building, else lowest-id unit.
/// Prefer [`BaseIndex::rebuild`] / seat cache on the hot path.
pub(super) fn base_center(b: &Battle, side: u8) -> Option<(i32, i32)> {
    let mut index = BaseIndex::default();
    index.rebuild_side(b, side, b.tick_count());
    index.cell(side)
}

fn base_distance_sq_indexed(
    b: &Battle,
    a: u8,
    peer: u8,
    bases: Option<&BaseIndex>,
    local_a: Option<(i32, i32)>,
) -> i32 {
    let ac = bases
        .and_then(|idx| idx.cell(a))
        .or(local_a)
        .or_else(|| base_center(b, a));
    let Some((ax, ay)) = ac else {
        return 0;
    };
    let bc = bases
        .and_then(|idx| idx.cell(peer))
        .or_else(|| base_center(b, peer));
    let Some((bx, by)) = bc else {
        return i32::MAX;
    };
    let dx = ax.saturating_sub(bx);
    let dy = ay.saturating_sub(by);
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

fn side_still_present(b: &Battle, side: u8) -> bool {
    b.units().iter().any(|u| u.side == side && u.hp > 0)
}

#[cfg(test)]
mod tests;
