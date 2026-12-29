//! Logical lifetime of a contact effect. Graphics may be hidden, skipped or
//! rendered repeatedly without changing the order of the combat objects.
use super::{Battle, Shot, ShotContact};
use crate::battle::GroundEffect;
use alloc::vec::Vec;

#[derive(Debug, Default)]
pub struct ImpactTiming<T = u32> {
    pub conventional: bool,
    pub demolition: bool,
    pub electromagnetic: bool,
    pub land: Vec<T>,
    pub water: Vec<T>,
}

impl<T> ImpactTiming<T> {
    /// Select the same slot for the simulation timer and presentation.
    pub fn index(&self, shot: &Shot, len: usize) -> Option<usize> {
        let effect = shot.effect;
        let damage = usize::try_from(effect.damage).ok().filter(|&v| v != 0)?;
        let last = len.checked_sub(1)?;
        Some(
            if self.conventional && effect.contact == ShotContact::Water {
                (damage / 50).min(last)
            } else if self.demolition {
                last
            } else if self.electromagnetic {
                let fired = shot.tick.saturating_sub(if effect.contact.is_launch() {
                    0
                } else {
                    u32::from(shot.flight)
                });
                (fired ^ shot.from.rotate_left(11) ^ shot.to.rotate_left(17)) as usize % len
            } else {
                (damage / 25).min(last)
            },
        )
    }

    fn clip(&self, shot: &Shot) -> Option<&T> {
        let frames = if self.conventional && shot.effect.contact == ShotContact::Water {
            &self.water
        } else {
            &self.land
        };
        self.index(shot, frames.len()).map(|i| &frames[i])
    }
}

#[derive(Clone, Copy)]
enum Successor {
    Effect,
    ControlRing,
    AwaitingArrival,
    Active(u32),
}

#[derive(Clone, Copy)]
pub(super) struct Animation {
    pub(super) after_unit: u64,
    pub(super) displaced: bool,
    successor: Successor,
    /// How many rounds precede this effect in the shared visit order.
    pub before: usize,
    pub(super) id: u64,
    duration: u32,
    elapsed: u32,
    frame_ticks: u32,
}

impl Animation {
    pub(super) fn is_control_ring(&self) -> bool {
        matches!(self.successor, Successor::ControlRing)
    }

    pub(super) fn stamp_timing(&self, stamp: &mut crate::battle::SyncStamp) {
        stamp.wide(self.after_unit);
        stamp.word(self.before as u32);
        stamp.word(self.duration);
        stamp.word(self.elapsed);
        stamp.word(self.frame_ticks);
    }

    fn logical_age(&self) -> u32 {
        self.elapsed.saturating_sub(1)
    }

    pub(super) fn finished(&mut self, held: bool) -> bool {
        // The timer starts at birth, including a skipped first visit for
        // multi-tick frames. Only the actual frame change needs a visit.
        // A missed deadline waits, then reloads from that visit, without
        // catching up multiple images. Single-tick clips count visits.
        if held
            && (self.frame_ticks <= 1
                || (self.elapsed != 0 && self.elapsed.is_multiple_of(self.frame_ticks)))
        {
            return false;
        }
        self.elapsed = self.elapsed.saturating_add(1);
        self.elapsed > self.duration.max(1)
    }
}

/// Only animations with a delayed terrain effect reserve a contact.
/// Their activation must interleave with moving debris and smoke systems.
#[derive(Clone, Copy)]
pub(super) struct GroundContact {
    id: u64,
    due: u32,
    x: i32,
    y: i32,
    effect: GroundEffect,
}

#[derive(Default)]
pub(super) struct GroundPass {
    read: usize,
    write: usize,
}

impl GroundPass {
    pub(super) fn visit(
        &mut self,
        battle: &mut Battle,
        animation: Animation,
        done: bool,
        held: bool,
    ) {
        while let Some(&mark) = battle.projectiles.ground_contacts.get(self.read) {
            if mark.id > animation.id {
                break;
            }
            self.read += 1;
            // A detached or expired animation cannot reach its middle.
            if mark.id < animation.id || done {
                continue;
            }
            if !held
                && battle.tick_count() >= mark.due
                && animation.logical_age() >= mark.effect.delay
            {
                battle.field_apply_ground_effect(mark.x, mark.y, mark.effect);
            } else {
                battle.projectiles.ground_contacts[self.write] = mark;
                self.write += 1;
            }
        }
    }

    pub(super) fn finish(self, battle: &mut Battle) {
        battle.projectiles.ground_contacts.truncate(self.write);
    }
}

impl super::Projectiles {
    pub(in crate::battle) fn stamp_infantry_ground_effect(
        &self,
        id: u64,
        stamp: &mut crate::battle::SyncStamp,
    ) {
        if let Ok(i) = self.animations.binary_search_by_key(&id, |row| row.id) {
            stamp.wide(id);
            stamp.word(i as u32);
            self.animations[i].stamp_timing(stamp);
        }
    }

    pub(in crate::battle) fn has_animation(&self, id: u64) -> bool {
        self.animations
            .binary_search_by_key(&id, |row| row.id)
            .is_ok()
    }
}

impl Battle {
    /// Bind the ground effect after its clip has been resolved. A clip that
    /// was held during its first tick still starts at logical age zero.
    pub fn schedule_ground_contact(
        &mut self,
        id: u64,
        due: u32,
        x: i32,
        y: i32,
        effect: GroundEffect,
    ) {
        if id == 0 || effect.delay == 0 || !self.projectiles.has_animation(id) {
            return;
        }
        let contacts = &mut self.projectiles.ground_contacts;
        let mark = GroundContact {
            id,
            due,
            x,
            y,
            effect,
        };
        if contacts.last().is_none_or(|last| last.id <= id) {
            contacts.push(mark);
        } else {
            let i = contacts.partition_point(|old| old.id <= id);
            contacts.insert(i, mark);
        }
    }

    pub fn set_impact_timing(&mut self, timings: Vec<ImpactTiming>) {
        self.set_impact_clocks(
            timings
                .into_iter()
                .map(|timing| ImpactTiming {
                    conventional: timing.conventional,
                    demolition: timing.demolition,
                    electromagnetic: timing.electromagnetic,
                    land: timing.land.into_iter().map(|ticks| (ticks, 1)).collect(),
                    water: timing.water.into_iter().map(|ticks| (ticks, 1)).collect(),
                })
                .collect(),
        );
    }

    /// Per damage band: total playable ticks and ticks per image.
    pub fn set_impact_clocks(&mut self, timings: Vec<ImpactTiming<(u32, u32)>>) {
        self.projectiles.timings = timings;
    }

    pub fn set_muzzle_timing(&mut self, timings: Vec<alloc::boxed::Box<[Option<u32>]>>) {
        self.set_muzzle_clocks(
            timings
                .into_iter()
                .map(|list| list.iter().map(|entry| entry.map(|d| (d, 1))).collect())
                .collect(),
        );
    }

    pub fn set_muzzle_clocks(&mut self, timings: Vec<super::MuzzleClocks>) {
        self.projectiles.muzzle_ticks = timings;
    }

    pub fn set_infantry_blast_ticks(&mut self, ticks: u32) {
        self.projectiles.infantry_blast_ticks = ticks;
    }

    /// Single-player only. A network client's click marker must never
    /// participate in the synchronized projectile visit order.
    pub fn set_local_move_flash_ticks(&mut self, ticks: u32) {
        if self.tick == 0 {
            self.projectiles.local_move_flash_ticks = ticks;
        }
    }

    /// A successful player move creates one effect at command acceptance,
    /// between combat passes. Its first image is already current before
    /// the next object visit. AI path changes do not create click effects.
    pub fn note_player_move_flash(&mut self) {
        let ticks = self.projectiles.local_move_flash_ticks;
        if ticks != 0 {
            self.insert_animation(ticks, 1, 1);
            if self.order_bank.next_activation != 0 {
                self.projectiles.animations.last_mut().unwrap().successor =
                    Successor::AwaitingArrival;
            }
        }
    }

    pub(in crate::battle) fn stamp_arrival_contacts(&self, stamp: &mut crate::battle::SyncStamp) {
        if self.projectiles.local_move_flash_ticks == 0 || self.order_bank.next_activation == 0 {
            return;
        }
        for (index, timer) in self.projectiles.animations.iter().enumerate() {
            let id = match timer.successor {
                Successor::Effect | Successor::ControlRing => continue,
                Successor::AwaitingArrival => 0,
                Successor::Active(id) => id,
            };
            stamp.word(index as u32);
            timer.stamp_timing(stamp);
            stamp.word(id);
        }
    }

    /// An arriving unit interleaves at the tail of the active list. A
    /// projectile or another effect born in between owns that slot instead.
    pub(in crate::battle) fn link_arrival_visit(&mut self, id: u32) {
        let p = &mut self.projectiles;
        if let Some(fx) = p.animations.last_mut()
            && matches!(fx.successor, Successor::AwaitingArrival)
            && fx.before == p.flights.len()
        {
            fx.successor = Successor::Active(id);
        }
    }

    /// Only the leading timer is certain to receive its visit before the
    /// first active unit. All other timers stay in the combat pass, where
    /// their predecessors can still affect the order of visits.
    pub(in crate::battle) fn finish_leading_contact(&mut self) -> Option<u32> {
        let mut head = *self.projectiles.animations.first()?;
        let Successor::Active(id) = head.successor else {
            return None;
        };
        if head.displaced
            || head.before != 0
            || !head.finished(false)
            || !self.index_of(id).is_some_and(|i| self.units[i].hp > 0)
        {
            return None;
        }
        self.projectiles.animations.remove(0);
        Some(id)
    }

    pub fn impact_age(&self, id: u64) -> Option<u32> {
        let rows = &self.projectiles.animations;
        let i = rows.binary_search_by_key(&id, |row| row.id).ok()?;
        (rows[i].duration != 0).then(|| rows[i].logical_age())
    }

    /// Includes the logical visit of an effect with no renderable image.
    pub fn impact_logic_age(&self, id: u64) -> Option<u32> {
        let rows = &self.projectiles.animations;
        let i = rows.binary_search_by_key(&id, |row| row.id).ok()?;
        Some(rows[i].logical_age())
    }

    /// Timed objects share the ordered visit pass with in-flight projectiles.
    /// Expiration can defer the next object's visit even when no image is drawn.
    pub(in crate::battle) fn admit_animation(&mut self, duration: u32) -> u64 {
        self.admit_timed_animation(duration, 1)
    }

    pub(in crate::battle) fn admit_control_ring(&mut self, frame_ticks: u32) -> u64 {
        if frame_ticks == 0 {
            return 0;
        }
        let id = self.insert_animation(u32::MAX, 0, frame_ticks);
        self.projectiles.animations.last_mut().unwrap().successor = Successor::ControlRing;
        id
    }

    pub(in crate::battle) fn admit_timed_animation(
        &mut self,
        duration: u32,
        frame_ticks: u32,
    ) -> u64 {
        if duration == 0 {
            return 0;
        }
        self.insert_animation(duration, 0, frame_ticks)
    }

    /// A named effect with no image still has an initial logical visit.
    pub(super) fn queue_animation(&mut self, duration: u32) -> u64 {
        self.insert_animation(duration, 0, 1)
    }

    fn insert_animation(&mut self, duration: u32, elapsed: u32, frame_ticks: u32) -> u64 {
        let p = &mut self.projectiles;
        p.animation_id += 1;
        p.animations.push(Animation {
            after_unit: self.order_bank.next_activation.saturating_sub(1),
            displaced: false,
            successor: Successor::Effect,
            before: p.flights.len(),
            id: p.animation_id,
            duration,
            elapsed,
            frame_ticks: frame_ticks.max(1),
        });
        p.animation_id
    }

    pub(in crate::battle) fn detach_animation(&mut self, id: u64) {
        let rows = &mut self.projectiles.animations;
        if let Ok(i) = rows.binary_search_by_key(&id, |row| row.id) {
            rows.remove(i);
        }
    }

    /// A replacement requested by a live building takes effect at the old
    /// animation's next visit, in order with any projectiles already in flight.
    pub(in crate::battle) fn retire_animation(&mut self, id: u64) {
        let rows = &mut self.projectiles.animations;
        if let Ok(i) = rows.binary_search_by_key(&id, |row| row.id) {
            rows[i].duration = 0;
        }
    }

    /// A persistent loop can only absorb a lost visit from an older object.
    pub(in crate::battle) fn animation_has_predecessor(&self, id: u64) -> bool {
        let rows = &self.projectiles.animations;
        rows.binary_search_by_key(&id, |row| row.id)
            .is_ok_and(|i| i > 0 || rows[i].before > 0)
    }

    pub(super) fn admit_impact(&mut self, index: usize) {
        let p = &mut self.projectiles;
        let shot = &mut p.impacts[index];
        if shot.effect.contact == ShotContact::Nullified {
            return;
        }
        let Some(timing) = shot
            .effect
            .profile
            .checked_sub(1)
            .and_then(|profile| p.timings.get(profile as usize))
        else {
            return;
        };
        let (duration, frame_ticks) = timing.clip(shot).copied().unwrap_or_default();
        let id = self.admit_timed_animation(duration, frame_ticks);
        self.projectiles.impacts[index].effect.animation_id = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn arrivals(enabled: bool, intervening: bool) -> Battle {
        use crate::battle::{KIND_TANK, SIDE_PLAYER, Unit};
        let original = Unit {
            id: 1,
            x: 1,
            y: 1,
            hp: 100,
            side: SIDE_PLAYER,
            kind: KIND_TANK,
        };
        let mut b = Battle::new(12, 8, vec![original], vec![false; 96]);
        b.set_campaign(true);
        b.start_object_visits(&[]);
        if enabled {
            b.set_local_move_flash_ticks(2);
        }
        b.note_player_move_flash();
        if intervening {
            b.admit_animation(5);
        }
        for id in [2, 3] {
            assert!(b.reinforce(Unit {
                id,
                x: 3 * id as i32,
                ..original
            }));
        }
        for a in &mut b.agents {
            a.cooldown = 6;
        }
        b
    }

    #[test]
    fn leading_contact_owns_only_the_following_arrival() {
        let mut b = arrivals(true, false);
        let mut peer = arrivals(true, false);
        for expected in [[5, 5, 5], [4, 5, 4], [3, 4, 3]] {
            assert_eq!(b.sync_stamp(), peer.sync_stamp());
            b.tick();
            peer.tick();
            assert_eq!(
                [
                    b.agents[0].cooldown,
                    b.agents[1].cooldown,
                    b.agents[2].cooldown
                ],
                expected
            );
            assert_eq!(b.sync_stamp(), peer.sync_stamp());
        }
        assert!(b.projectiles.animations.is_empty());
    }

    #[test]
    fn unbound_or_intervening_effect_does_not_displace_an_arrival() {
        for mut b in [arrivals(false, false), arrivals(true, true)] {
            b.tick();
            b.tick();
            assert!(b.agents.iter().all(|a| a.cooldown == 4));
        }
    }

    #[test]
    fn impact_timer_starts_even_when_its_first_visit_is_skipped() {
        let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
        b.queue_animation(1);
        b.visit_projectiles(0);
        // Removing the previous object skips the new impact at birth.
        // When the impact expires, the following timer in turn misses a visit.
        let impact = b.admit_timed_animation(4, 2);
        let tail = b.admit_animation(7);
        for ages in [
            [Some(0), Some(0)],
            [Some(1), Some(1)],
            [Some(2), Some(2)],
            [Some(3), Some(3)],
            [None, Some(3)],
        ] {
            b.tick += 1;
            b.visit_projectiles(0);
            assert_eq!([impact, tail].map(|id| b.impact_age(id)), ages);
        }
    }

    #[test]
    fn only_a_due_frame_waits_for_a_visit_and_restarts_its_timer_once() {
        let mut fx = Animation {
            after_unit: 0,
            displaced: false,
            successor: Successor::Effect,
            before: 0,
            id: 1,
            duration: 6,
            elapsed: 0,
            frame_ticks: 2,
        };
        for (held, age) in [
            (false, Some(0)),
            (true, Some(1)), // The timer runs between frames.
            (true, Some(1)), // The next image is due but cannot advance.
            (true, Some(1)),
            (false, Some(2)),
            (false, Some(3)),
            (false, Some(4)),
            (true, Some(5)),
            (true, Some(5)), // Completion also needs a visit.
            (false, None),
        ] {
            assert_eq!((!fx.finished(held)).then(|| fx.logical_age()), age);
        }
    }

    #[test]
    fn ground_contact_waits_for_an_actual_visit_and_drops_when_clip_ends_early() {
        let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
        let mark = GroundEffect {
            delay: 1,
            scorch: true,
            crater: true,
            ..Default::default()
        };
        let early = b.queue_animation(1);
        let held = b.queue_animation(5);
        b.tick = 1;
        b.visit_projectiles(0);
        let mut rng = b.scenario_rng.clone();
        // Arrival order can differ from creation order across sources.
        b.schedule_ground_contact(held, 2, 0, 0, mark);
        b.schedule_ground_contact(early, 2, 1, 0, mark);
        b.tick = 2;
        b.visit_projectiles(0);
        assert_eq!(b.scenario_rng, rng);
        assert_eq!(b.projectiles.ground_contacts.len(), 1);
        assert_eq!(b.projectiles.ground_contacts[0].id, held);
        b.tick = 3;
        b.visit_projectiles(0);
        rng.range(0..=i32::MAX as u32 - 1);
        assert_eq!(b.scenario_rng, rng);
        assert!(b.projectiles.ground_contacts.is_empty());
        b.tick = 4;
        b.visit_projectiles(0);
        assert_eq!(b.scenario_rng, rng);
    }

    #[test]
    fn expiry_defers_one_successor_without_retaining_an_extra_image() {
        let mut b = Battle::new(2, 1, vec![], vec![false; 2]);
        let first = b.queue_animation(1);
        let second = b.queue_animation(3);
        let third = b.queue_animation(6);
        for ages in [
            [Some(0), Some(0), Some(0)],
            [None, Some(0), Some(1)],
            [None, Some(1), Some(2)],
            [None, Some(2), Some(3)],
            [None, None, Some(3)],
            [None, None, Some(4)],
        ] {
            b.advance_projectiles();
            b.visit_projectiles(0);
            assert_eq!([first, second, third].map(|id| b.impact_age(id)), ages);
            assert_eq!(
                [first, second, third].map(|id| b.impact_logic_age(id)),
                ages
            );
        }
    }
}
