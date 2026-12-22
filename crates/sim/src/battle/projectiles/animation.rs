//! Logical lifetime of a contact effect. Graphics may be hidden, skipped or
//! rendered repeatedly without changing the order of the combat objects.
use super::{Battle, Shot, ShotContact};
use crate::battle::GroundEffect;
use alloc::vec::Vec;

#[derive(Debug, Default)]
pub struct ImpactTiming {
    pub conventional: bool,
    pub demolition: bool,
    pub electromagnetic: bool,
    pub land: Vec<u32>,
    pub water: Vec<u32>,
}

impl ImpactTiming {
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

    fn duration(&self, shot: &Shot) -> u32 {
        let frames = if self.conventional && shot.effect.contact == ShotContact::Water {
            &self.water
        } else {
            &self.land
        };
        self.index(shot, frames.len()).map_or(0, |i| frames[i])
    }
}

#[derive(Clone, Copy)]
pub(super) struct Animation {
    /// How many rounds precede this effect in the shared visit order.
    pub before: usize,
    pub(super) id: u64,
    duration: u32,
    visits: u32,
}

impl Animation {
    fn logical_age(&self) -> u32 {
        self.visits.saturating_sub(1)
    }

    pub fn finished(&mut self) -> bool {
        // The first visit initializes the clock without advancing the image.
        self.visits = self.visits.saturating_add(1);
        self.visits > self.duration.max(1)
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
    pub(super) fn visit(&mut self, battle: &mut Battle, animation: Animation, done: bool) {
        while let Some(&mark) = battle.projectiles.ground_contacts.get(self.read) {
            if mark.id > animation.id {
                break;
            }
            self.read += 1;
            // A detached or expired animation cannot reach its middle.
            if mark.id < animation.id || done {
                continue;
            }
            if battle.tick_count() >= mark.due && animation.logical_age() >= mark.effect.delay {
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
        self.projectiles.timings = timings;
    }

    pub fn set_muzzle_timing(&mut self, timings: Vec<alloc::boxed::Box<[Option<u32>]>>) {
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
            self.insert_animation(ticks, 1);
        }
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
        if duration == 0 {
            return 0;
        }
        self.queue_animation(duration)
    }

    /// A named effect with no image still has an initial logical visit.
    pub(super) fn queue_animation(&mut self, duration: u32) -> u64 {
        self.insert_animation(duration, 0)
    }

    fn insert_animation(&mut self, duration: u32, visits: u32) -> u64 {
        let p = &mut self.projectiles;
        p.animation_id += 1;
        p.animations.push(Animation {
            before: p.flights.len(),
            id: p.animation_id,
            duration,
            visits,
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
        let duration = timing.duration(shot);
        let id = self.admit_animation(duration);
        self.projectiles.impacts[index].effect.animation_id = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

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
