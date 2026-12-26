//! A lethal hit vacates the cell and retires the target immediately. The
//! remaining hull sinks independently of selection, rendering and visibility.
use super::{Battle, WakeSample};

// All three distances are in world leptons.
const DESCENT: i32 = 5;
const LAST_DEPTH: i32 = 400;
const WAKE_RADIUS: i32 = 170;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SinkingHull {
    pub id: u32,
    pub started: u32,
    pub side: u8,
    pub house: Option<u32>,
    pub type_key: u16,
    pub position: [i32; 3],
    /// Height of the body before its latest descent, for projected picking.
    pub previous_z: i32,
    pub floor: i32,
    pub yaw: u16,
    pub mount: Option<(u16, u16)>,
    pub pitch_mrad: i16,
    pub roll_mrad: i16,
    pub frame: Option<u32>,
    pub empty_launcher: bool,
    release_payload: bool,
    wake: Option<[i16; 2]>,
}

impl Battle {
    pub(super) fn stamp_sinking(&self, stamp: &mut super::SyncStamp) {
        stamp.word(self.sinking.len() as u32);
        // Keep admission order. The next wake draws follow this sequence.
        for body in &self.sinking {
            stamp.word(body.id);
            stamp.word(body.started);
            stamp.word(body.side.into());
            stamp.optional(body.house);
            stamp.word(body.type_key.into());
            for v in body.position {
                stamp.word(v as u32);
            }
            stamp.word(body.floor as u32);
            stamp.word(body.yaw.into());
            stamp.optional(body.frame);
            stamp.optional(
                body.mount
                    .map(|(yaw, angle)| (u32::from(yaw) << u16::BITS) | u32::from(angle)),
            );
            stamp.optional(
                body.wake
                    .map(|[x, y]| (u32::from(x as u16) << u16::BITS) | u32::from(y as u16)),
            );
            stamp.word(body.pitch_mrad as u32);
            stamp.word(body.roll_mrad as u32);
            stamp.word(body.empty_launcher.into());
            stamp.word(body.release_payload.into());
        }
    }

    pub fn sinking_hulls(&self) -> &[SinkingHull] {
        &self.sinking
    }

    pub(super) fn begin_sinking(&mut self, i: usize, position: [i32; 3]) {
        let unit = self.units[i];
        let id = unit.id;
        self.sinking.push(SinkingHull {
            id,
            started: self.tick,
            side: unit.side,
            house: self.mission_house(id),
            type_key: self.abilities.rows.get(i).map_or(0, |r| r.type_key),
            position,
            previous_z: position[2],
            floor: position[2],
            yaw: self.body_yaw32(id).unwrap_or_default(),
            mount: self.vehicle_mount(id),
            pitch_mrad: self.vehicle_pitch_mrad_at(i),
            roll_mrad: self.grapple_pose(id).map_or(0, |p| p.roll_mrad),
            frame: self.body_frame(id),
            empty_launcher: self
                .rocket_rack(id)
                .is_some_and(|(n, _, alternate)| n == 0 && alternate),
            release_payload: self
                .rocket_rack(id)
                .is_some_and(|(_, _, alternate)| alternate),
            wake: None,
        });
    }

    /// Hangars are owned by the match. Freeze the deck before the lost
    /// host's aircraft are detached, including those still in flight.
    pub fn capture_sinking_decks(&mut self, deck: impl Fn(u32, u16) -> (bool, bool)) {
        for body in self
            .sinking
            .iter_mut()
            .rev()
            .take_while(|h| h.started == self.tick)
        {
            let (empty, alternate) = deck(body.id, body.type_key);
            body.empty_launcher |= empty;
            body.release_payload |= alternate;
        }
    }

    pub(super) fn advance_sinking(&mut self) {
        let Some(frame) = self.tick.checked_sub(1) else {
            return;
        };
        let rng = &mut self.scenario_rng;
        // Stable admission order also determines which hull gets each pair
        // of scenario draws. A charge can detonate earlier in this same step.
        self.sinking.retain_mut(|body| {
            if body.started == self.tick {
                return true;
            }
            // Pitch only, around the same support edge as normal vehicle
            // rocking. Test before adding, so the last step can pass pi/4.
            if body.pitch_mrad.unsigned_abs() <= 785 {
                let sector = super::infantry_scatter::scatter_octant(body.yaw);
                body.pitch_mrad += if (1..=5).contains(&sector) { 10 } else { -10 };
            }
            // Once the host is detached its payload cannot stay on deck.
            body.empty_launcher |= body.release_payload;
            body.previous_z = body.position[2];
            body.position[2] -= DESCENT;
            if body.floor - body.position[2] > LAST_DEPTH {
                return false;
            }
            body.wake = frame.is_multiple_of(4).then(|| {
                let mut offset =
                    || (rng.range(0..=(2 * WAKE_RADIUS) as u32) as i32 - WAKE_RADIUS) as i16;
                let dy = offset();
                [offset(), dy]
            });
            true
        });
    }

    pub(super) fn visit_sinking_wakes(&self, mut emit: impl FnMut(WakeSample)) {
        for body in &self.sinking {
            if let Some([dx, dy]) = body.wake {
                let [x, y, _] = body.position;
                emit(WakeSample {
                    tick: self.tick,
                    from: body.id,
                    position: [x + i32::from(dx), y + i32::from(dy), body.floor],
                    splash: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        CombatVisualKind, KIND_TANK, MOBILITY_WATER, SIDE_ENEMY, SIDE_PLAYER, Unit,
    };
    use alloc::vec;

    fn engagement() -> Battle {
        let unit = |id, side, x| Unit {
            id,
            side,
            kind: KIND_TANK,
            x,
            y: 0,
            hp: 50,
        };
        let mut b = Battle::new(
            32,
            1,
            vec![
                unit(1, SIDE_PLAYER, 0),
                unit(2, SIDE_ENEMY, 16),
                unit(3, SIDE_ENEMY, 31),
            ],
            vec![false; 32],
        );
        b.set_surfaces(vec![true; 32], vec![]);
        assert!(b.set_mobility(2, MOBILITY_WATER));
        b.agents[1].naval.sinks_on_water = true;
        b
    }

    #[test]
    fn sinking_sync_stamp_distinguishes_lost_hulls_and_pending_charges() {
        let mut b = engagement();
        let before = b.sync_stamp();
        let save = b.save_stamp();
        b.agents[1].charge_until = Some(7);
        b.charges.push(2);
        assert_ne!(b.sync_stamp(), before);
        b.agents[1].charge_until = None;
        b.charges.clear();
        assert_eq!(b.sync_stamp(), before);
        b.begin_sinking(1, [16 * 256, 0, 208]);
        let one = b.sync_stamp();
        assert_ne!(one, before);
        let original = b.sinking[0];
        b.sinking[0].frame = Some(0);
        assert_ne!(b.sync_stamp(), one);
        b.sinking[0] = original;
        b.sinking[0].mount = Some((1, 0));
        assert_ne!(b.sync_stamp(), one);
        b.sinking[0] = original;
        b.sinking[0].wake = Some([-1, 1]);
        assert_ne!(b.sync_stamp(), one);
        b.sinking[0] = original;
        assert_eq!(b.sync_stamp(), one);
        b.begin_sinking(2, [31 * 256, 0, 208]);
        let two = b.sync_stamp();
        assert_ne!(two, one);
        b.sinking.swap(0, 1);
        assert_ne!(two, b.sync_stamp());
        b.sinking.swap(0, 1);
        b.sinking[0].position[2] -= 1;
        assert_ne!(two, b.sync_stamp());
        assert_eq!(save, b.save_stamp());
    }

    #[test]
    fn sinking_outlives_the_target_but_cannot_be_ordered_or_killed_again() {
        let mut b = engagement();
        b.agents[1].charge_until = Some(1);
        b.charges.push(2);
        b.tick();
        assert!(b.index_of(2).is_none());
        assert_eq!(b.demolitions.len(), 1);
        assert_eq!(b.combat_visuals().len(), 1);
        assert_eq!(b.combat_visuals()[0].kind, CombatVisualKind::ShipSinking);
        b.capture_sinking_decks(|id, _| (false, id == 2));
        let first = b.sinking_hulls()[0];
        assert_eq!(first.position, [16 * 256, 0, first.floor]);
        assert!(!first.empty_launcher);
        b.tick();
        assert!(b.sinking_hulls()[0].empty_launcher);
        assert_eq!(b.sinking_hulls()[0].position[2], first.floor - 5);
        assert!(b.demolitions.is_empty());
        assert!(b.combat_visuals().is_empty());
        assert!(b.index_of(2).is_none());
    }

    #[test]
    fn pitch_depends_on_compass_sector_and_stops_after_crossing_pi_over_four() {
        let mut b = engagement();
        for sector in 0..8 {
            b.begin_sinking(1, [20, 30, 208]);
            let body = b.sinking.last_mut().unwrap();
            body.yaw = (8 - sector) % 8 * 1440;
            body.roll_mrad = 60;
        }
        for age in 1..=80 {
            b.tick += 1;
            b.advance_sinking();
            for (sector, hull) in b.sinking_hulls().iter().enumerate() {
                let pitch = if (1..=5).contains(&sector) { 10 } else { -10 };
                assert_eq!(hull.pitch_mrad, pitch * age.min(79));
                assert_eq!(hull.roll_mrad, 60);
            }
        }
    }

    #[test]
    fn sinking_depth_and_scenario_draws_ignore_visibility_and_observer_frequency() {
        let mut b = engagement();
        b.units[1].hp = 0;
        b.combat_fell(1, 1);
        b.cull_dead();
        let mut expected = b.scenario_rng.clone();
        let [x, y, surface] = b.sinking_hulls()[0].position;
        for age in 1..=80 {
            b.tick += 1;
            b.advance_sinking();
            assert_eq!(b.sinking_hulls()[0].position, [x, y, surface - 5 * age]);
            let wake = ((age - 1) % 4 == 0).then(|| {
                let dy = expected.range(0..=340) as i32 - 170;
                let dx = expected.range(0..=340) as i32 - 170;
                [x + dx, y + dy, surface]
            });
            for _ in 0..2 {
                let mut observed = None;
                b.visit_wakes(|w| {
                    assert_eq!(w.from, 2);
                    assert_eq!(w.tick, b.tick);
                    assert!(observed.replace(w.position).is_none());
                });
                assert_eq!(observed, wake);
            }
            assert_eq!(b.scenario_rng, expected);
        }
        b.tick += 1;
        b.advance_sinking();
        assert!(b.sinking_hulls().is_empty());
        assert_eq!(b.scenario_rng, expected);
        b.visit_wakes(|_| panic!("retired hull left a new wake"));
    }
}
