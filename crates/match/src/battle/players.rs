//! Skirmish player lifecycle: leave / reconnect / observe / resign, asset plans,
//! score tallies, and stalemate clocks. Seat `side` and `team` stay independent.
//!
//! Wired through [`super::settlement::Settlement`] (path-included). Integrator may
//! later promote `mod players;` in `battle.rs` and drop the path include.

use rera21_sim::world::{AllianceTable, VisionParty, WorldRelations};

/// Highest skirmish owner side (computer seat 160 → side 162).
pub const SIDE_MAX: u8 = 162;
const SIDE_SLOTS: usize = (SIDE_MAX as usize) + 1;
/// Kind buckets: infantry / vehicle / aircraft / building.
pub const KIND_BUCKETS: usize = 4;
/// Stalemate grace: 10 minutes × 60 × 15 BASE_TICKS_PER_SECOND.
pub const STALEMATE_GRACE_TICKS: u32 = 60 * 10 * 15;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExitKind {
    Resign,
    Drop,
    Observe,
    Wipe,
    Stalemate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifeEvent {
    Resigned {
        side: u8,
        assets_moved: bool,
    },
    Dropped {
        side: u8,
        assets_moved: bool,
    },
    Defeated {
        side: u8,
        kind: ExitKind,
    },
    Reconnected {
        side: u8,
    },
    StalemateWarning,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SeatLife {
    /// Seat occupies this side slot (independent of team).
    pub present: bool,
    pub team: u8,
    /// 0 = human, non-zero = CPU difficulty.
    pub cpu: u8,
    pub defeated: bool,
    pub resigned: bool,
    pub dropped: bool,
    pub observer: bool,
    pub neutral: bool,
    pub score: u32,
    pub credits: u32,
    pub built: [u32; KIND_BUCKETS],
    pub killed: [u32; KIND_BUCKETS],
    pub lost: [u32; KIND_BUCKETS],
    pub buildings_captured: u32,
    pub crates_picked: u32,
    pub scenario_house: bool,
    pub scenario_control: bool,
    pub passive: bool,
}

impl SeatLife {
    pub fn is_combatant(self) -> bool {
        self.present && !self.neutral && !self.observer && !self.defeated
    }

    pub fn is_ai(self) -> bool {
        self.cpu != 0
    }

    pub fn vision_party(self, side: u8) -> VisionParty {
        VisionParty {
            id: u16::from(side),
            observer: self.observer,
            neutral: self.neutral,
            passive: self.passive,
            scenario_house: self.scenario_house,
            scenario_control: self.scenario_control,
            defeated: self.defeated,
        }
    }

    pub fn units_built(self) -> u32 {
        self.built.iter().fold(0, |a, &b| a.saturating_add(b))
    }

    pub fn units_killed(self) -> u32 {
        self.killed.iter().fold(0, |a, &b| a.saturating_add(b))
    }

    pub fn units_lost(self) -> u32 {
        self.lost.iter().fold(0, |a, &b| a.saturating_add(b))
    }
}

/// Outcome of planning asset redistribution before a wipe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RedistributePlan {
    pub enabled: bool,
    pub beneficiary: u8,
    pub ally_len: u8,
    pub allies: [u8; SIDE_SLOTS],
    pub credit_each: u32,
    pub credit_rem: u32,
}

impl Default for RedistributePlan {
    fn default() -> Self {
        Self {
            enabled: false,
            beneficiary: 0,
            ally_len: 0,
            allies: [0u8; SIDE_SLOTS],
            credit_each: 0,
            credit_rem: 0,
        }
    }
}

impl RedistributePlan {
    pub fn allies(&self) -> &[u8] {
        &self.allies[..self.ally_len as usize]
    }
}

/// Deterministic stalemate detector (grace → warn → force wipe).
#[derive(Clone, Debug)]
pub struct StalemateClock {
    pub stale: bool,
    pub countdown: u32,
    seen_credits: [u32; SIDE_SLOTS],
    seen_on: [bool; SIDE_SLOTS],
    /// Fired when stale flips true; settlement drains as LifeEvent::StalemateWarning.
    warned: bool,
}

impl Default for StalemateClock {
    fn default() -> Self {
        Self::new()
    }
}

impl StalemateClock {
    pub fn new() -> Self {
        Self {
            stale: false,
            countdown: STALEMATE_GRACE_TICKS,
            seen_credits: [0; SIDE_SLOTS],
            seen_on: [false; SIDE_SLOTS],
            warned: false,
        }
    }

    pub fn is_stale(&self) -> bool {
        self.stale
    }

    pub fn countdown_ticks(&self) -> u32 {
        self.countdown
    }

    pub fn force_defeat_now(&self) -> bool {
        self.stale && self.countdown == 0
    }

    pub fn clear_stale(&mut self) {
        self.stale = false;
        self.warned = false;
        self.countdown = STALEMATE_GRACE_TICKS;
    }

    pub fn reset_countdown(&mut self) {
        self.countdown = STALEMATE_GRACE_TICKS;
    }

    /// One logic tick. Returns whether a warning event should be emitted.
    ///
    /// Baseline `StalemateDetectTrait[NotifyTick]` uses an exclusive ternary
    /// (`countdown > 0 ? -- : arm-stale`), so arming happens on the tick *after*
    /// countdown first reaches 0. This clock arms in the same tick the counter
    /// hits 0 (decrement-then-check), which matches the in-module contract
    /// `countdown = 1` → one tick → stale + grace reset. Over a full grace this
    /// is one logic tick earlier than baseline; force-defeat still needs
    /// `stale && countdown == 0` after the post-warn grace runs out.
    /// Seed newly observed balances here. Settlement calls
    /// [`Self::note_factory_credit`] for every seat after the warning,
    /// comparing the prior balance before committing the current one.
    pub fn on_tick(&mut self, seats: &[SeatLife; SIDE_SLOTS]) -> bool {
        let mut warn = false;
        if self.countdown > 0 {
            self.countdown -= 1;
        }
        if self.countdown == 0 && !self.stale {
            self.stale = true;
            self.reset_countdown();
            if !self.warned {
                self.warned = true;
                warn = true;
            }
        }
        for (i, seat) in seats.iter().enumerate() {
            if !self.seen_on[i] && seat.is_combatant() {
                self.seen_credits[i] = seat.credits;
                self.seen_on[i] = true;
            }
        }
        warn
    }

    /// Commit the balance even without a factory so past income cannot
    /// clear a stalemate when the seat later acquires a producer.
    pub fn note_factory_credit(&mut self, side: u8, credits: u32, has_factory: bool) {
        let Some(i) = slot(side) else {
            return;
        };
        let prev = if self.seen_on[i] {
            self.seen_credits[i]
        } else {
            credits
        };
        self.seen_credits[i] = credits;
        self.seen_on[i] = true;
        if has_factory && credits > prev {
            self.clear_stale();
        }
    }

    pub fn on_produce(&mut self) {
        self.clear_stale();
    }

    pub fn on_place_building(&mut self, wall: bool) {
        if !wall {
            self.clear_stale();
        }
    }

    pub fn on_destroy_building(
        &mut self,
        owner_neutral: bool,
        owner_defeated: bool,
        wall: bool,
        insignificant: bool,
        friendly_fire: bool,
    ) {
        if owner_neutral || wall || insignificant {
            return;
        }
        if owner_defeated && self.stale {
            return;
        }
        if friendly_fire {
            return;
        }
        self.clear_stale();
    }

    pub fn on_owner_change(&mut self, building: bool, prev_neutral: bool, still_allied: bool) {
        if building && !prev_neutral && !still_allied {
            self.clear_stale();
        }
    }
}

/// Per-match player roster + stalemate + relation board.
#[derive(Clone, Debug)]
pub struct Players {
    seats: [SeatLife; SIDE_SLOTS],
    /// Seat order as configured (side values only; team stays on SeatLife).
    order: Vec<u8>,
    stalemate: StalemateClock,
    relations: WorldRelations,
    events: Vec<LifeEvent>,
    /// MP dialog: locked-ally asset handoff.
    must_ally: bool,
    ally_change_allowed: bool,
    /// Scratch ally list reused by redistribute.
    ally_scratch: [u8; SIDE_SLOTS],
}

impl Default for Players {
    fn default() -> Self {
        Self::new()
    }
}

impl Players {
    pub fn new() -> Self {
        Self {
            seats: [SeatLife::default(); SIDE_SLOTS],
            order: Vec::new(),
            stalemate: StalemateClock::new(),
            relations: WorldRelations::new(),
            events: Vec::new(),
            must_ally: false,
            ally_change_allowed: true,
            ally_scratch: [0; SIDE_SLOTS],
        }
    }

    /// Build from skirmish seats. `team` is stored but never used as a side alias.
    pub fn from_seats(seats: &[(u8, u8, u8)], must_ally: bool, ally_change_allowed: bool) -> Self {
        let mut p = Self::new();
        p.must_ally = must_ally;
        p.ally_change_allowed = ally_change_allowed;
        for &(side, team, cpu) in seats {
            p.add_seat(side, team, cpu);
        }
        // Same non-zero team → mutual formed edges (side identity stays distinct).
        p.seed_team_alliances();
        p.refresh_vision();
        p
    }

    /// Mirror skirmish team friendship into the alliance table without merging seats.
    ///
    /// Matches baseline `Game.createInitialTeams`: one mutual non-scenario Formed
    /// edge per same-team pair. Team `0` is rera21's independent/no-team id
    /// (baseline `NO_TEAM_ID = -2`), so it is skipped — never used as a side alias.
    fn seed_team_alliances(&mut self) {
        let order = self.order.clone();
        for i in 0..order.len() {
            let a = order[i];
            let team_a = self.seats[a as usize].team;
            if team_a == 0 {
                continue;
            }
            for &b in &order[i + 1..] {
                if self.seats[b as usize].team != team_a {
                    continue;
                }
                let _ = self.relations.alliances.set_formed(a, b, false, true);
            }
        }
    }

    pub fn add_seat(&mut self, side: u8, team: u8, cpu: u8) {
        let Some(i) = slot(side) else {
            return;
        };
        if !self.seats[i].present {
            self.order.push(side);
        }
        let seat = &mut self.seats[i];
        seat.present = true;
        seat.team = team;
        seat.cpu = cpu;
        seat.neutral = false;
        seat.observer = false;
        self.relations
            .set_combatant(side, true, cpu != 0);
    }

    pub fn set_mp_dialog(&mut self, must_ally: bool, ally_change_allowed: bool) {
        self.must_ally = must_ally;
        self.ally_change_allowed = ally_change_allowed;
    }

    pub fn seat(&self, side: u8) -> SeatLife {
        slot(side)
            .map(|i| self.seats[i])
            .unwrap_or_default()
    }

    pub fn seat_mut(&mut self, side: u8) -> Option<&mut SeatLife> {
        slot(side).map(|i| &mut self.seats[i])
    }

    pub fn order(&self) -> &[u8] {
        &self.order
    }

    pub fn defeated(&self, side: u8) -> bool {
        self.seat(side).defeated
    }

    pub fn is_combatant(&self, side: u8) -> bool {
        self.seat(side).is_combatant()
    }

    pub fn stalemate(&self) -> &StalemateClock {
        &self.stalemate
    }

    pub fn stalemate_mut(&mut self) -> &mut StalemateClock {
        &mut self.stalemate
    }

    pub fn relations(&self) -> &WorldRelations {
        &self.relations
    }

    pub fn relations_mut(&mut self) -> &mut WorldRelations {
        &mut self.relations
    }

    pub fn alliances(&self) -> &AllianceTable {
        &self.relations.alliances
    }

    pub fn alliances_mut(&mut self) -> &mut AllianceTable {
        &mut self.relations.alliances
    }

    pub fn set_credits(&mut self, side: u8, credits: u32) {
        if let Some(s) = self.seat_mut(side) {
            s.credits = credits;
        }
    }

    pub fn add_score(&mut self, side: u8, delta: u32) {
        if let Some(s) = self.seat_mut(side) {
            s.score = s.score.saturating_add(delta);
        }
    }

    pub fn note_built(&mut self, side: u8, bucket: usize, amount: u32) {
        if bucket >= KIND_BUCKETS {
            return;
        }
        if let Some(s) = self.seat_mut(side) {
            s.built[bucket] = s.built[bucket].saturating_add(amount);
        }
    }

    pub fn note_killed(&mut self, side: u8, bucket: usize, amount: u32) {
        if bucket >= KIND_BUCKETS {
            return;
        }
        if let Some(s) = self.seat_mut(side) {
            s.killed[bucket] = s.killed[bucket].saturating_add(amount);
        }
    }

    pub fn note_lost(&mut self, side: u8, bucket: usize, amount: u32) {
        if bucket >= KIND_BUCKETS {
            return;
        }
        if let Some(s) = self.seat_mut(side) {
            s.lost[bucket] = s.lost[bucket].saturating_add(amount);
        }
    }

    pub fn refresh_vision(&mut self) {
        let seats = self.seats;
        self.relations.refresh_vision(|side| {
            let s = seats[side as usize];
            if s.present {
                Some(s.vision_party(side))
            } else {
                None
            }
        });
    }

    /// Advance stalemate; push warning event when grace first expires.
    pub fn tick_stalemate(&mut self) {
        if self.stalemate.on_tick(&self.seats) {
            self.events.push(LifeEvent::StalemateWarning);
        }
    }

    pub fn drain_events(&mut self) -> &[LifeEvent] {
        &self.events
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
    }

    /// Plan locked-ally asset handoff. Does not mutate battle units.
    pub fn plan_redistribute(&mut self, from: u8) -> RedistributePlan {
        let mut plan = RedistributePlan::default();
        if !self.must_ally || self.ally_change_allowed {
            return plan;
        }
        let donor = self.seat(from);
        if donor.observer || !donor.present {
            return plan;
        }
        let n = self
            .relations
            .alliances
            .allies_into(from, &mut self.ally_scratch);
        let mut len = 0u8;
        for i in 0..n {
            let side = self.ally_scratch[i];
            let ally = self.seat(side);
            if ally.is_ai() || ally.defeated || !ally.present {
                continue;
            }
            plan.allies[len as usize] = side;
            len = len.saturating_add(1);
        }
        plan.ally_len = len;
        if len == 0 {
            return plan;
        }
        // Highest score wins the units; credits split evenly.
        let mut best = plan.allies[0];
        let mut best_score = self.seat(best).score;
        for i in 1..len as usize {
            let side = plan.allies[i];
            let score = self.seat(side).score;
            if score > best_score {
                best = side;
                best_score = score;
            }
        }
        plan.beneficiary = best;
        plan.enabled = true;
        let credits = donor.credits;
        let div = u32::from(len);
        plan.credit_each = credits / div;
        plan.credit_rem = credits % div;
        plan
    }

    /// Apply credit split from a plan. Unit ownership is applied by settlement
    /// via [`Battle::skirmish_transfer_assets`].
    pub fn apply_credit_split(&mut self, from: u8, plan: &RedistributePlan) -> bool {
        if !plan.enabled || plan.ally_len == 0 {
            return false;
        }
        if let Some(s) = self.seat_mut(from) {
            s.credits = 0;
        }
        for i in 0..plan.ally_len as usize {
            let side = plan.allies[i];
            if let Some(s) = self.seat_mut(side) {
                let mut add = plan.credit_each;
                if i == 0 {
                    add = add.saturating_add(plan.credit_rem);
                }
                s.credits = s.credits.saturating_add(add);
            }
        }
        true
    }

    /// Resign: optional redistribute, mark resigned. Caller wipes assets.
    pub fn resign(&mut self, side: u8) -> (RedistributePlan, bool) {
        let seat = self.seat(side);
        if !seat.present || seat.observer {
            return (RedistributePlan::default(), false);
        }
        let plan = self.plan_redistribute(side);
        let moved = self.apply_credit_split(side, &plan);
        if seat.is_combatant() {
            if let Some(s) = self.seat_mut(side) {
                s.resigned = true;
            }
            self.events.push(LifeEvent::Resigned {
                side,
                assets_moved: moved || plan.enabled,
            });
        }
        (plan, true)
    }

    /// Network leave: redistribute if allowed, mark dropped (not yet defeated).
    pub fn drop_player(&mut self, side: u8) -> (RedistributePlan, bool) {
        let seat = self.seat(side);
        if !seat.present || seat.defeated {
            return (RedistributePlan::default(), false);
        }
        let plan = self.plan_redistribute(side);
        let moved = self.apply_credit_split(side, &plan);
        if let Some(s) = self.seat_mut(side) {
            s.dropped = true;
        }
        self.events.push(LifeEvent::Dropped {
            side,
            assets_moved: moved || plan.enabled,
        });
        (plan, true)
    }

    /// Observe: resign + defeat + observer promotion in one step.
    pub fn observe(&mut self, side: u8) -> bool {
        let seat = self.seat(side);
        if !seat.is_combatant() {
            return false;
        }
        if let Some(s) = self.seat_mut(side) {
            s.resigned = true;
            s.defeated = true;
            s.observer = true;
        }
        self.relations.set_combatant(side, false, false);
        self.refresh_vision();
        self.events.push(LifeEvent::Resigned {
            side,
            assets_moved: false,
        });
        self.events.push(LifeEvent::Defeated {
            side,
            kind: ExitKind::Observe,
        });
        true
    }

    /// Stall reconnect: clear dropped when already observer / defeated; else promote observer.
    pub fn reconnect(&mut self, side: u8) -> bool {
        let seat = self.seat(side);
        if !seat.present {
            return false;
        }
        if seat.dropped {
            if let Some(s) = self.seat_mut(side) {
                s.dropped = false;
                if !s.defeated && !s.observer {
                    s.observer = true;
                    s.defeated = true;
                    s.resigned = true;
                }
            }
            self.relations.set_combatant(side, false, false);
            self.refresh_vision();
            self.events.push(LifeEvent::Reconnected { side });
            return true;
        }
        false
    }

    /// Sticky wipe defeat. `promote_observer` when human hostility still remains.
    pub fn mark_defeated(&mut self, side: u8, kind: ExitKind, promote_observer: bool) -> bool {
        let seat = self.seat(side);
        if !seat.present || seat.defeated {
            return false;
        }
        if let Some(s) = self.seat_mut(side) {
            s.defeated = true;
            if promote_observer {
                s.observer = true;
            }
        }
        self.relations
            .set_combatant(side, false, seat.is_ai());
        self.refresh_vision();
        self.events.push(LifeEvent::Defeated { side, kind });
        true
    }

    /// Whether any undefeated human still participates in a hostile pair.
    pub fn human_hostility_remains(&self) -> bool {
        self.relations
            .alliances
            .human_hostility_remains(|side| self.is_combatant(side))
    }

    /// Local solo end: player defeated, or no human hostility among undefeated seats.
    pub fn should_end_match(&self, local_side: u8) -> bool {
        if self.defeated(local_side) && !self.seat(local_side).observer {
            return true;
        }
        if self.order.len() <= 1 {
            return self.defeated(local_side);
        }
        !self.human_hostility_remains() && self.order.iter().any(|&s| {
            let seat = self.seat(s);
            seat.present && seat.cpu == 0
        })
    }

    /// Dialog result: 0 if local not defeated or an undefeated ally remains.
    pub fn end_result(&self, local_side: u8) -> u8 {
        if !self.defeated(local_side) {
            return 0;
        }
        let mut buf = [0u8; SIDE_SLOTS];
        let n = self.relations.alliances.allies_into(local_side, &mut buf);
        for i in 0..n {
            if !self.defeated(buf[i]) {
                return 0;
            }
        }
        // Also honour team-mates via seat.team without collapsing side/team identity.
        let local_team = self.seat(local_side).team;
        if local_team != 0 {
            for &side in &self.order {
                if side == local_side {
                    continue;
                }
                let s = self.seat(side);
                if s.team == local_team && !s.defeated {
                    return 0;
                }
            }
        }
        1
    }
}

fn slot(side: u8) -> Option<usize> {
    if side <= SIDE_MAX {
        Some(side as usize)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seats(human_team: u8) -> Players {
        Players::from_seats(
            &[(0, human_team, 0), (1, human_team, 0), (4, 0, 2)],
            false,
            true,
        )
    }

    #[test]
    fn seat_and_team_stay_independent() {
        let p = seats(3);
        assert_eq!(p.seat(0).team, 3);
        assert_eq!(p.seat(4).team, 0);
        assert!(p.is_combatant(0));
        assert!(p.seat(4).is_ai());
    }

    #[test]
    fn resign_drop_observe_reconnect() {
        let mut p = seats(0);
        let (plan, ok) = p.resign(0);
        assert!(ok);
        assert!(!plan.enabled);
        assert!(p.seat(0).resigned);
        assert!(!p.seat(0).defeated);

        let mut p = seats(0);
        assert!(p.observe(1));
        assert!(p.seat(1).defeated && p.seat(1).observer && p.seat(1).resigned);
        assert!(!p.is_combatant(1));

        let mut p = seats(0);
        let (_, ok) = p.drop_player(0);
        assert!(ok && p.seat(0).dropped);
        assert!(p.reconnect(0));
        assert!(!p.seat(0).dropped);
        assert!(p.seat(0).observer && p.seat(0).defeated);
    }

    #[test]
    fn redistribute_splits_credits_to_highest_score_ally() {
        let mut p = Players::from_seats(&[(0, 1, 0), (1, 1, 0), (4, 0, 2)], true, false);
        assert!(p.alliances_mut().set_formed(0, 1, false, true));
        p.set_credits(0, 100);
        p.add_score(1, 50);
        let plan = p.plan_redistribute(0);
        assert!(plan.enabled);
        assert_eq!(plan.beneficiary, 1);
        assert_eq!(plan.credit_each, 100);
        assert!(p.apply_credit_split(0, &plan));
        assert_eq!(p.seat(0).credits, 0);
        assert_eq!(p.seat(1).credits, 100);
    }

    #[test]
    fn factory_credit_uses_the_last_settled_balance() {
        let mut p = seats(0);
        p.stalemate.countdown = 10;
        for (credits, owns_factory, expected) in [
            (100, true, 9),
            (130, false, 8),
            (130, true, 7),
            (80, true, 6),
            (81, true, STALEMATE_GRACE_TICKS),
            (81, true, STALEMATE_GRACE_TICKS - 1),
        ] {
            p.set_credits(0, credits);
            p.tick_stalemate();
            p.stalemate.note_factory_credit(0, credits, owns_factory);
            assert_eq!(p.stalemate.countdown_ticks(), expected);
        }
    }

    #[test]
    fn stalemate_warns_then_forces() {
        let mut p = seats(0);
        p.stalemate.countdown = 1;
        p.tick_stalemate();
        assert_eq!(p.stalemate.countdown_ticks(), STALEMATE_GRACE_TICKS);
        assert!(p.stalemate.is_stale());
        assert!(matches!(
            p.drain_events().first(),
            Some(LifeEvent::StalemateWarning)
        ));
        p.stalemate.countdown = 0;
        assert!(p.stalemate.force_defeat_now());
        p.stalemate.on_produce();
        assert!(!p.stalemate.is_stale());
    }

    #[test]
    fn score_tallies_accumulate() {
        let mut p = seats(0);
        p.note_built(0, 0, 2);
        p.note_killed(0, 1, 3);
        p.note_lost(0, 2, 1);
        assert_eq!(p.seat(0).units_built(), 2);
        assert_eq!(p.seat(0).units_killed(), 3);
        assert_eq!(p.seat(0).units_lost(), 1);
    }
}
