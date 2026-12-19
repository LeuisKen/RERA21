//! Skirmish house threat memory: anger nodes, strategy clock, selected rival.
//! Owns spatial threat + air tracker handles shared with the seat Opponent.
//!
//! dense side slots (0..=162 → 160 computer seats), count-sort hit
//! buckets, and a reusable unit roster so >16 factions / >64 wounds are not
//! dropped and production/strategy frames share one index per tick.
//! Spatial field contributions are registered once per tick into
//! [`StrategyShare`] so seats rebuild only their viewer grid (no per-seat
//! full-army republish).

use std::cell::RefCell;

use super::spatial::{AirTracker, FieldContribution, SpatialThreat};
use super::strategy::{AiRuleKit, DEFAULT_HATE_DELAYS};
use super::Battle;

/// Highest skirmish owner side (computer seat 160 → side 162).
pub(super) const SIDE_MAX: u8 = 162;
/// Dense side table length (`0..=SIDE_MAX`).
pub(super) const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;

/// Fixed lost-building reclaim slots (BuildingClass::ChangeOwner memory).
const LOST_CAP: usize = 4;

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
    /// Living building count at last rebuild (fingerprint).
    buildings: u32,
    /// Lowest living building id (0 when none).
    primary_id: u32,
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

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn cell(&self, side: u8) -> Option<(i32, i32)> {
        self.slot(side).and_then(|s| s.cell)
    }

    pub(super) fn has_base(&self, side: u8) -> bool {
        self.cell(side).is_some()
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
        let mut counts = [0u32; SIDE_SLOTS];
        let mut seen = [false; SIDE_SLOTS];
        for u in b.units() {
            if u.hp <= 0 || !side_ok(u.side) {
                continue;
            }
            let si = u.side as usize;
            seen[si] = true;
            let key = (u.id, u.x, u.y);
            if u.kind == 2 {
                counts[si] = counts[si].saturating_add(1);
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
                buildings: counts[si],
                primary_id: picked.map(|(id, _, _)| id).unwrap_or(0),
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
        let mut count = 0u32;
        for u in b.units() {
            if u.side != side || u.hp <= 0 {
                continue;
            }
            let key = (u.id, u.x, u.y);
            if u.kind == 2 {
                count = count.saturating_add(1);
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
            buildings: count,
            primary_id: picked.map(|(id, _, _)| id).unwrap_or(0),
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

    pub(super) fn clear(&mut self) {
        self.packets.clear();
        self.offsets = [0; SIDE_SLOTS + 1];
        self.tick = None;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.packets.is_empty()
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
    pub(super) fn rebuild(
        &mut self,
        wounds: &[(u32, u8, u8, u32, u8, i32)],
        tick: u32,
    ) {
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
        for i in 0..SIDE_SLOTS {
            end = end.saturating_add(counts[i]);
            self.offsets[i + 1] = end;
        }
        debug_assert_eq!(self.offsets[SIDE_SLOTS], total);
        self.packets
            .resize(total as usize, HitPacket::default());
        // Cursor table starts at each bucket start (= previous end).
        let mut cursor = [0u32; SIDE_SLOTS];
        for i in 0..SIDE_SLOTS {
            cursor[i] = self.offsets[i];
        }
        // Pass 2: place in wound order so relative order inside a side is stable.
        for &(victim_id, victim_side, victim_kind, _firer_id, firer_side, damage) in wounds {
            if damage <= 0 || !side_ok(victim_side) {
                continue;
            }
            let si = victim_side as usize;
            let at = cursor[si] as usize;
            debug_assert!(at < self.packets.len());
            self.packets[at] = HitPacket {
                victim_id,
                victim_kind,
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
    pub side: u8,
    pub kind: u8,
    pub x: i32,
    pub y: i32,
}

impl SideRoster {
    pub(super) fn tick(&self) -> Option<u32> {
        self.tick
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.offsets = [0; SIDE_SLOTS + 1];
        self.tick = None;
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

    /// Full living roster in side-major order (shared production / spatial walks).
    pub(super) fn all(&self) -> &[RosterEntry] {
        &self.entries
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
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
        for i in 0..SIDE_SLOTS {
            end = end.saturating_add(counts[i]);
            self.offsets[i + 1] = end;
        }
        self.entries
            .resize(total as usize, RosterEntry::default());
        let mut cursor = [0u32; SIDE_SLOTS];
        for i in 0..SIDE_SLOTS {
            cursor[i] = self.offsets[i];
        }
        // Stable: fill in unit-list order within each side.
        for u in b.units() {
            if u.hp <= 0 || !side_ok(u.side) {
                continue;
            }
            let si = u.side as usize;
            let at = cursor[si] as usize;
            self.entries[at] = RosterEntry {
                id: u.id,
                side: u.side,
                kind: u.kind,
                x: u.x,
                y: u.y,
            };
            cursor[si] = cursor[si].saturating_add(1);
        }
    }
}

/// Lazily filled once per strategy refresh so later seats skip the army walk.
#[derive(Clone, Debug, Default)]
struct FieldScratch {
    tick: Option<u32>,
    entries: Vec<FieldContribution>,
    air: AirTracker,
    threat_per_occupant: i32,
}

/// Shared frame scratch: one unit pass for bases + roster, one wound pass for hits.
/// Session owns one instance per match; call [`StrategyShare::ensure`] (via
/// [`super::Opponent::prepare_strategy_share`]) at most once per logic tick,
/// then [`super::Opponent::tick_with_share`] per seat. Seat-local `tick` still
/// ensures for single-seat / test paths (no-op when the stamp matches).
/// Visible through `battle::opponent` so [`crate::battle`] can own one per session.
/// Spatial field entries are filled on first seat refresh (RefCell) so later
/// seats only rebuild their viewer grid from the shared list.
#[derive(Clone, Debug, Default)]
pub(in crate::battle) struct StrategyShare {
    pub(super) houses: Vec<super::recruitment::HouseSample>,
    pub(super) bases: BaseIndex,
    pub(super) hits: FactionHits,
    pub(super) roster: SideRoster,
    field: RefCell<FieldScratch>,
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
        // Drop stale spatial registrations when the logic tick advances.
        let mut field = self.field.borrow_mut();
        if field.tick != Some(tick) {
            field.tick = None;
            field.entries.clear();
            field.air.clear();
        }
    }

    pub(super) fn ready_for(&self, tick: u32) -> bool {
        self.bases.tick() == Some(tick)
            && self.hits.tick() == Some(tick)
            && self.roster.tick() == Some(tick)
    }

    /// Ensure shared field entries for `tick`, then adopt into seat spatial/air.
    /// First caller walks the roster once; later seats rebuild only their grid.
    pub(super) fn fill_spatial_for(
        &self,
        tick: u32,
        owner: u8,
        map_w: i32,
        map_h: i32,
        threat_per_occupant: i32,
        posed_of: &dyn Fn(u32) -> i32,
        occupants_of: &dyn Fn(u32) -> u32,
        is_airborne: &dyn Fn(u32, u8, i32, i32) -> bool,
        allied: &dyn Fn(u8, u8) -> bool,
        spatial: &mut SpatialThreat,
        air: &mut AirTracker,
    ) {
        {
            let mut field = self.field.borrow_mut();
            if field.tick != Some(tick) {
                field.tick = Some(tick);
                field.entries.clear();
                field.threat_per_occupant = threat_per_occupant.max(0);
                field.air = AirTracker::with_extent(map_w, map_h);
                let per = field.threat_per_occupant;
                for e in self.roster.all() {
                    let posed = posed_of(e.id);
                    let building = e.kind == 2;
                    let occupants = if building { occupants_of(e.id) } else { 0 };
                    let value = if building && occupants > 0 {
                        (occupants as i32).saturating_mul(per)
                    } else {
                        posed.max(0)
                    };
                    if value > 0 {
                        field.entries.push(FieldContribution {
                            id: e.id,
                            source: e.side,
                            cell: (e.x, e.y),
                            value,
                            building,
                        });
                    }
                    if is_airborne(e.id, e.kind, e.x, e.y) {
                        field.air.track_fresh(e.id, (e.x, e.y));
                    }
                }
            }
            spatial.set_threat_per_occupant(field.threat_per_occupant);
            spatial.adopt_published(&field.entries, owner, allied);
            *air = field.air.clone();
        }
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
    /// House spatial threat grid.
    pub spatial: SpatialThreat,
    /// Airborne bucket tracker.
    pub air: AirTracker,
    /// Buildings this house lost to capture / transfer (id, current owner, x, y).
    lost: [(u32, u8, i32, i32); LOST_CAP],
    lost_len: u8,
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
            spatial: SpatialThreat::default(),
            air: AirTracker::default(),
            lost: [(0, 0, 0, 0); LOST_CAP],
            lost_len: 0,
            base: BaseSlot::default(),
        }
    }
}

impl ThreatState {
    pub(super) fn with_nearest_pref(mut self, prefers_nearest: bool) -> Self {
        self.prefers_nearest = prefers_nearest;
        self
    }

    pub(super) fn apply_rules(&mut self, kit: &AiRuleKit) {
        self.prefers_nearest = kit.prefers_nearest;
        self.hate_delays = kit.hate_delays;
        self.spatial
            .set_threat_per_occupant(kit.threat_per_occupant);
    }

    pub(super) fn enemy(&self) -> Option<u8> {
        self.enemy
    }

    pub(super) fn next_strategy_tick(&self) -> u32 {
        self.next_strategy_tick
    }

    pub(super) fn set_next_strategy_tick(&mut self, tick: u32) {
        self.next_strategy_tick = tick;
    }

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

    /// Record a building this house lost (capture / transfer). Overwrites oldest.
    pub(super) fn note_lost_building(&mut self, id: u32, new_owner: u8, x: i32, y: i32) {
        if id == 0 {
            return;
        }
        let len = self.lost_len as usize;
        if let Some(slot) = self.lost[..len].iter_mut().find(|s| s.0 == id) {
            *slot = (id, new_owner, x, y);
            return;
        }
        if len < LOST_CAP {
            self.lost[len] = (id, new_owner, x, y);
            self.lost_len = self.lost_len.saturating_add(1);
            return;
        }
        // Drop oldest.
        for i in 1..LOST_CAP {
            self.lost[i - 1] = self.lost[i];
        }
        self.lost[LOST_CAP - 1] = (id, new_owner, x, y);
    }

    /// Clear a lost entry when the building dies or returns.
    pub(super) fn clear_lost_building(&mut self, id: u32) {
        let len = self.lost_len as usize;
        if let Some(i) = self.lost[..len].iter().position(|s| s.0 == id) {
            let last = len - 1;
            self.lost[i] = self.lost[last];
            self.lost[last] = (0, 0, 0, 0);
            self.lost_len = last as u8;
        }
    }

    /// First living lost building still owned by a hostile (for engineer reclaim).
    pub(super) fn lost_building(&self) -> Option<(u32, u8, i32, i32)> {
        self.lost[..self.lost_len as usize]
            .iter()
            .copied()
            .find(|(id, _, _, _)| *id != 0)
    }

    /// Age anger nodes (House Update before the independent strategy check).
    pub(super) fn age_anger(&mut self, tick: u32) {
        if tick % 100 != 0 {
            return;
        }
        for score in self.anger.iter_mut() {
            if *score > 1 {
                *score -= 1;
            }
        }
    }

    /// Advance anger decay + strategy clock on the real battle tick.
    ///
    /// `level`: 1 easy / 2 medium / 3 hard (same row mapping as production quotas).
    /// `roll_gap`: deterministic 1..=7 stand-in for house PRNG; caller supplies it
    /// **only when the strategy gate is open** (preserve random consumption).
    /// `bases`: optional shared index for nearest-enemy distances; falls back to
    /// the seat-local [`Self::base_cell`] / live scan.
    pub(super) fn advance(
        &mut self,
        b: &Battle,
        owner: u8,
        level: u8,
        tick: u32,
        roll_gap: u32,
        has_base: bool,
    ) {
        self.advance_with_bases(b, owner, level, tick, roll_gap, has_base, None);
    }

    pub(super) fn advance_with_bases(
        &mut self,
        b: &Battle,
        owner: u8,
        level: u8,
        tick: u32,
        roll_gap: u32,
        has_base: bool,
        bases: Option<&BaseIndex>,
    ) {
        self.age_anger(tick);

        if tick < self.next_strategy_tick {
            return;
        }
        self.last_strategy_tick = Some(tick);

        // Hate-search arms once at start; does not restart when an enemy is found.
        if self.enemy.is_none() && has_base && tick >= self.hate_delay(level) {
            if let Some(peer) = self.pick_seed_peer_indexed(b, owner, bases) {
                self.add_anger(peer, 1);
            }
        }

        if let Some(enemy) = self.enemy {
            if b.skirmish_eliminated(enemy) || !side_still_present(b, enemy) {
                self.clear_anger(enemy);
                self.enemy = None;
            }
        }
        self.rescan_indexed(b, owner, bases);

        let gap = 105u32.saturating_add(roll_gap.clamp(1, 7));
        self.next_strategy_tick = tick.saturating_add(gap);
    }

    /// Re-pick enemy from anger using live hostility / elimination.
    pub(super) fn rescan(&mut self, b: &Battle, owner: u8) {
        self.rescan_indexed(b, owner, None);
    }

    pub(super) fn rescan_indexed(
        &mut self,
        b: &Battle,
        owner: u8,
        bases: Option<&BaseIndex>,
    ) {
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

/// Deterministic 1..=7 gap from side + strategy tick (PRNG stand-in).
pub(super) fn strategy_roll(side: u8, tick: u32) -> u32 {
    let mut x = u32::from(side).wrapping_mul(33).wrapping_add(tick);
    x ^= x >> 16;
    x = x.wrapping_mul(33);
    1 + (x % 7)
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

/// Nearest living unit of `enemy` to `(ox, oy)` (Chebyshev, then smaller id).
pub(super) fn pick_attack_cell(
    b: &Battle,
    enemy: u8,
    ox: i32,
    oy: i32,
) -> Option<(i32, i32, u32)> {
    pick_attack_cell_from(b.units().iter().map(|u| (u.id, u.side, u.hp, u.x, u.y)), enemy, ox, oy)
}

/// Same as [`pick_attack_cell`] over a roster slice (shared index path).
pub(super) fn pick_attack_cell_roster(
    roster: &SideRoster,
    enemy: u8,
    ox: i32,
    oy: i32,
) -> Option<(i32, i32, u32)> {
    pick_attack_cell_from(
        roster
            .for_side(enemy)
            .iter()
            .map(|e| (e.id, e.side, 1i32, e.x, e.y)),
        enemy,
        ox,
        oy,
    )
}

fn pick_attack_cell_from<I>(units: I, enemy: u8, ox: i32, oy: i32) -> Option<(i32, i32, u32)>
where
    I: IntoIterator<Item = (u32, u8, i32, i32, i32)>,
{
    let mut best: Option<(i32, u32, i32, i32)> = None;
    for (id, side, hp, x, y) in units {
        if side != enemy || hp <= 0 {
            continue;
        }
        let d = (x - ox).abs().max((y - oy).abs());
        let better = match best {
            None => true,
            Some((bd, bid, _, _)) => d < bd || (d == bd && id < bid),
        };
        if better {
            best = Some((d, id, x, y));
        }
    }
    best.map(|(_, id, x, y)| (x, y, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::Unit;

    fn unit(id: u32, side: u8, x: i32, y: i32, kind: u8) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: 100,
            kind,
        }
    }

    fn open_three_way() -> Battle {
        let units = vec![
            unit(1, 0, 20, 20, 2),
            unit(2, 1, 2, 2, 2),
            unit(3, 4, 8, 2, 2),
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        b
    }

    #[test]
    fn multi_faction_anger_picks_highest_then_side_order() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        t.add_anger(0, 3);
        t.add_anger(4, 5);
        t.rescan(&b, 1);
        assert_eq!(t.enemy(), Some(4));
        t.add_anger(0, 3); // now 6 vs 5
        t.rescan(&b, 1);
        assert_eq!(t.enemy(), Some(0));
    }

    #[test]
    fn no_threat_until_hate_delay_and_base() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        // Medium hate delay = 50.
        t.advance(&b, 1, 2, 10, 3, true);
        assert!(t.enemy().is_none());
        assert!(!t.is_strategy_tick(10) || t.enemy().is_none());
        // Force strategy at tick 50 with base present.
        t.set_next_strategy_tick(50);
        t.advance(&b, 1, 2, 50, 3, true);
        assert_eq!(t.enemy(), Some(0), "first hostile peer in side order");
        assert!(t.is_strategy_tick(50));
    }

    #[test]
    fn no_seed_without_base() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        t.set_next_strategy_tick(50);
        t.advance(&b, 1, 2, 50, 3, false);
        assert!(t.enemy().is_none());
    }

    #[test]
    fn threat_disappears_when_peer_gone() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        t.add_anger(4, 4);
        t.rescan(&b, 1);
        assert_eq!(t.enemy(), Some(4));
        // Rebuild without side-4 presence; anger toward 4 must clear on strategy.
        let units = vec![unit(1, 0, 20, 20, 2), unit(2, 1, 2, 2, 2)];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        t.set_next_strategy_tick(0);
        t.advance(&b, 1, 2, 0, 1, true);
        assert!(!side_still_present(&b, 4));
        assert_ne!(t.enemy(), Some(4));
    }

    #[test]
    fn repeated_strategy_keeps_enemy_until_anger_changes() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        t.add_anger(4, 2);
        t.rescan(&b, 1);
        assert_eq!(t.enemy(), Some(4));
        t.set_next_strategy_tick(0);
        t.advance(&b, 1, 2, 100, 2, true);
        assert_eq!(t.enemy(), Some(4));
        assert!(t.is_strategy_tick(100));
        // Next gap must move the gate forward — second advance at same tick is a no-op.
        let next = t.next_strategy_tick();
        assert!(next > 100);
        t.advance(&b, 1, 2, 100, 2, true);
        assert_eq!(t.next_strategy_tick(), next);
        assert_eq!(t.enemy(), Some(4));
    }

    #[test]
    fn prefers_nearest_seed_picks_closer_base() {
        let b = open_three_way();
        let mut t = ThreatState::default().with_nearest_pref(true);
        t.set_next_strategy_tick(50);
        t.advance(&b, 1, 2, 50, 1, true);
        assert_eq!(t.enemy(), Some(4), "side-4 base at 8,2 is nearer than player at 20,20");
    }

    #[test]
    fn pick_attack_cell_among_enemy_only() {
        let units = vec![
            unit(1, 0, 28, 28, 2),
            unit(2, 1, 2, 2, 2),
            unit(3, 4, 8, 2, 1),
            unit(4, 0, 9, 2, 1),
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        let (x, y, id) = pick_attack_cell(&b, 4, 2, 2).unwrap();
        assert_eq!(id, 3);
        assert_eq!((x, y), (8, 2));
        assert!(pick_attack_cell(&b, 5, 2, 2).is_none());
    }

    #[test]
    fn base_index_one_pass_covers_all_sides() {
        let b = open_three_way();
        let mut index = BaseIndex::default();
        index.rebuild(&b, 7);
        assert_eq!(index.tick(), Some(7));
        assert_eq!(index.cell(1), Some((2, 2)));
        assert_eq!(index.cell(0), Some((20, 20)));
        assert_eq!(index.cell(4), Some((8, 2)));
        // Second ensure for the same tick is a no-op stamp check at StrategyShare.
        let again = index.cell(1);
        index.rebuild(&b, 7);
        assert_eq!(index.cell(1), again);
    }

    #[test]
    fn faction_hits_bucket_by_victim_side_stable_order() {
        let wounds = [
            (10u32, 1u8, 2u8, 99u32, 4u8, 50i32),
            (11, 0, 1, 98, 4, 20),
            (12, 1, 0, 97, 0, 10),
            (13, 1, 2, 96, 4, 5),
        ];
        let mut hits = FactionHits::default();
        hits.rebuild(&wounds, 3);
        assert_eq!(hits.tick(), Some(3));
        let side1 = hits.for_side(1);
        assert_eq!(side1.len(), 3);
        assert_eq!(side1[0].victim_id, 10);
        assert_eq!(side1[1].victim_id, 12);
        assert_eq!(side1[2].victim_id, 13);
        assert_eq!(hits.for_side(0).len(), 1);
        assert_eq!(hits.for_side(0)[0].victim_id, 11);
        assert!(hits.for_side(4).is_empty());
    }

    #[test]
    fn support_damage_enters_the_next_shared_update_once() {
        let mut b = open_three_way();
        let mut share = StrategyShare::default();
        b.tick();
        share.ensure(&b, b.tick_count());
        assert_eq!(b.power_damage(2, 7, 0, 4, true), 7);
        assert!(b.settled_wounds().is_empty());
        assert!(share.hits.for_side(1).is_empty());
        b.tick();
        share.ensure(&b, b.tick_count());
        share.ensure(&b, b.tick_count());
        let hits = share.hits.for_side(1);
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].victim_id, hits[0].firer_side, hits[0].damage), (2, 4, 7));
        assert!(b.combat_wounds().is_empty());
        b.tick();
        share.ensure(&b, b.tick_count());
        assert!(share.hits.for_side(1).is_empty());
    }

    #[test]
    fn strategy_share_ensure_is_idempotent_per_tick() {
        let b = open_three_way();
        let mut share = StrategyShare::default();
        share.ensure(&b, 0);
        assert!(share.ready_for(0));
        let cell = share.bases.cell(1);
        share.ensure(&b, 0);
        assert_eq!(share.bases.cell(1), cell);
        share.ensure(&b, 1);
        assert!(share.ready_for(1));
    }

    #[test]
    fn shared_field_registers_once_then_seats_adopt() {
        let b = open_three_way();
        let mut share = StrategyShare::default();
        share.ensure(&b, 3);
        let posed = |_id: u32| 8i32;
        let occ = |_id: u32| 0u32;
        let air = |_id: u32, _k: u8, _x: i32, _y: i32| false;
        let allied = |_a: u8, _c: u8| false;
        let mut spatial_a = SpatialThreat::default();
        let mut air_a = AirTracker::default();
        share.fill_spatial_for(
            3,
            1,
            b.map_width(),
            b.map_height(),
            10,
            &posed,
            &occ,
            &air,
            &allied,
            &mut spatial_a,
            &mut air_a,
        );
        assert!(spatial_a.at(1, (8, 2)) > 0 || spatial_a.at(1, (20, 20)) > 0);
        let first_entries = share.field.borrow().entries.len();
        assert!(first_entries >= 2, "roster technos become field entries");

        let mut spatial_b = SpatialThreat::default();
        let mut air_b = AirTracker::default();
        share.fill_spatial_for(
            3,
            0,
            b.map_width(),
            b.map_height(),
            10,
            &posed,
            &occ,
            &air,
            &allied,
            &mut spatial_b,
            &mut air_b,
        );
        assert_eq!(
            share.field.borrow().entries.len(),
            first_entries,
            "second seat must not rebuild the shared field list"
        );
        assert!(spatial_b.at(0, (2, 2)) > 0 || spatial_b.at(0, (8, 2)) > 0);
    }

    #[test]
    fn gap_roll_not_needed_while_strategy_pending() {
        let b = open_three_way();
        let mut t = ThreatState::default();
        t.set_next_strategy_tick(50);
        assert!(t.strategy_pending(10));
        t.age_anger(10);
        // advance with a sentinel roll must not move the gate while pending.
        t.advance(&b, 1, 2, 10, 99, true);
        assert_eq!(t.next_strategy_tick(), 50);
        assert!(!t.is_strategy_tick(10));
    }

    #[test]
    fn more_than_sixteen_factions_keep_base_and_hit_ranges() {
        // 24 legal combatant seats (0, 1, 4..=25) — sides 2/3 are reserved
        // (passive / neutral) and must not appear in set_skirmish_teams.
        let mut seats = [0u8; 24];
        seats[0] = 0;
        seats[1] = 1;
        for i in 2..24 {
            seats[i] = (i as u8).saturating_add(2); // 4..=25
        }
        let mut units = Vec::new();
        let mut teams = Vec::new();
        let mut wounds = Vec::new();
        for (i, &s) in seats.iter().enumerate() {
            units.push(unit(u32::from(s) + 1, s, i32::from(s) * 2, 2, 2));
            teams.push((s, 0u8));
            let firer = seats[(i + 1) % 24];
            wounds.push((
                u32::from(s) + 1,
                s,
                2u8,
                900u32,
                firer,
                10i32 + i32::from(s),
            ));
        }
        let mut b = Battle::new(64, 64, units, vec![false; 4096]);
        assert!(b.set_skirmish_teams(&teams));
        let mut bases = BaseIndex::default();
        bases.rebuild(&b, 1);
        for &s in &seats {
            assert!(
                bases.cell(s).is_some(),
                "faction {s} base must not be truncated"
            );
        }
        let mut hits = FactionHits::default();
        hits.rebuild(&wounds, 1);
        for &s in &seats {
            let slice = hits.for_side(s);
            assert_eq!(slice.len(), 1, "faction {s} hit range must not be truncated");
            assert_eq!(slice[0].victim_id, u32::from(s) + 1);
        }
    }

    #[test]
    fn more_than_sixty_four_effective_hits_are_kept() {
        let mut wounds = Vec::with_capacity(96);
        for i in 0..96 {
            let victim_side = (i % 12) as u8;
            wounds.push((
                1000 + i as u32,
                victim_side,
                1u8,
                50u32,
                4u8,
                1i32 + (i % 7) as i32,
            ));
        }
        let mut hits = FactionHits::default();
        hits.rebuild(&wounds, 9);
        let mut total = 0usize;
        for s in 0u8..12 {
            total += hits.for_side(s).len();
        }
        assert_eq!(total, 96, "all 96 effective wounds must be retained");
        // Stable order inside a side: first wound for side 0 is index 0, then 12, 24…
        let side0 = hits.for_side(0);
        assert_eq!(side0.len(), 8);
        assert_eq!(side0[0].victim_id, 1000);
        assert_eq!(side0[1].victim_id, 1012);
    }

    #[test]
    fn side_roster_covers_high_seat_indices() {
        let units = vec![
            unit(1, 0, 1, 1, 2),
            unit(2, 160, 4, 4, 1),
            unit(3, SIDE_MAX, 8, 8, 2),
        ];
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_teams(&[(0, 0), (160, 1), (SIDE_MAX, 2)]));
        let mut roster = SideRoster::default();
        roster.rebuild(&b, 3);
        assert_eq!(roster.for_side(0).len(), 1);
        assert_eq!(roster.for_side(160).len(), 1);
        assert_eq!(roster.for_side(160)[0].id, 2);
        assert_eq!(roster.for_side(SIDE_MAX).len(), 1);
        assert_eq!(roster.len(), 3);
        let mut bases = BaseIndex::default();
        bases.rebuild(&b, 3);
        assert_eq!(bases.cell(160), Some((4, 4)));
        assert_eq!(bases.cell(SIDE_MAX), Some((8, 8)));
    }

    #[test]
    fn anger_toward_high_seat_is_not_capped_at_sixteen() {
        let mut t = ThreatState::default();
        // 20 distinct peers — old ANGER_CAP 16 would ignore the rest.
        for s in 1u8..=20 {
            t.add_anger(s, i32::from(s));
        }
        assert_eq!(t.anger_of(20), 20);
        assert_eq!(t.anger_of(16), 16);
        assert_eq!(t.enemy(), Some(20));
    }
}
