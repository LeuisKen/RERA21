//! Logical lifetime of a contact effect. Graphics may be hidden, skipped or
//! rendered repeatedly without changing the order of the combat objects.
use super::{Battle, Shot, ShotContact};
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
    id: u64,
    duration: u32,
    visits: u32,
    pub deferred: bool,
}

impl Animation {
    fn logical_age(&self) -> u32 {
        self.visits.saturating_sub(1)
    }

    fn age(&self) -> u32 {
        self.logical_age().saturating_sub(u32::from(self.deferred))
    }

    pub fn final_image(&self) -> Option<(u64, u32)> {
        (self.deferred && self.duration != 0).then(|| (self.id, self.age()))
    }

    pub fn finished(&mut self) -> bool {
        // The first visit initializes the clock without advancing the image.
        self.visits = self.visits.saturating_add(1);
        self.visits > self.duration.max(1)
    }
}

impl Battle {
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
        if let Ok(i) = rows.binary_search_by_key(&id, |row| row.id) {
            return (rows[i].duration != 0).then(|| rows[i].age());
        }
        let last = &self.projectiles.final_images;
        let i = last.binary_search_by_key(&id, |&(key, _)| key).ok()?;
        Some(last[i].1)
    }

    /// Ground effects run on the animation's visit, independent of any
    /// extra first or last image retained for presentation.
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
            deferred: false,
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
    use crate::combat::debris::Loss;
    use alloc::vec;

    #[test]
    fn one_lost_visit_holds_only_its_contact_and_preserves_the_last_image() {
        let mut battle = Battle::new(2, 1, vec![], vec![false; 2]);
        battle.losses.insert(
            8,
            Loss {
                explosion: Some(0),
                ..Loss::default()
            },
        );
        // One round removes an earlier vehicle. Only the hull animation
        // and the first of the two contacts fall behind the cursor.
        battle.projectiles.wreckage.push((8, 1));
        for id in [7, 8] {
            battle.projectiles.animations.push(Animation {
                before: 1,
                id,
                duration: 3,
                visits: 0,
                deferred: false,
            });
        }
        assert_eq!(battle.first_wreckage_visit(1, 0, 0), 1);
        assert!(battle.vehicle_loss(8).unwrap().deferred_explosion);
        assert!(battle.projectiles.animations[0].deferred);
        assert!(!battle.projectiles.animations[1].deferred);
        // At the next pass the round has gone. The second contact has a
        // longer lifetime so it can witness the ordinary physical skip.
        for fx in &mut battle.projectiles.animations {
            fx.before = 0;
        }
        battle.projectiles.animations[1].duration = 6;
        for (a, logical, b) in [
            (Some(0), Some(0), 0),
            (Some(0), Some(1), 1),
            (Some(1), Some(2), 2),
            (Some(2), None, 2),
            (None, None, 3),
        ] {
            battle.advance_projectiles();
            battle.visit_projectiles(0);
            assert_eq!(battle.impact_age(7), a);
            assert_eq!(battle.impact_logic_age(7), logical);
            assert_eq!(battle.impact_age(8), Some(b));
            assert_eq!(battle.impact_logic_age(8), Some(b));
            assert_eq!(battle.impact_age(7), a);
        }
    }
}
