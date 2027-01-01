//! A vehicle sheet lays out actions first, then headings within each action.
//! The shadow plane repeats the body indices without participating in the layout.
use super::{Art, Ini, KIND_VEHICLE, Library, TypeKind, vehicle_shp_facing};
use rera21_match::battle::{ShotDto, UnitDto};

#[derive(Clone, Copy, Debug)]
pub(super) struct Sheet {
    directions: usize,
    walk_start: usize,
    walk: usize,
    stand_start: usize,
    stand_stride: usize,
    fire_start: usize,
    fire: usize,
    walk_rate: u32,
    idle_rate: u32,
}

#[derive(Clone, Copy)]
pub(super) struct Release {
    tick: u32,
    duration: u32,
}

impl Sheet {
    pub(super) fn read(
        art: &Ini,
        rules: &Ini,
        name: &str,
        unit: &str,
        count: usize,
    ) -> Option<Self> {
        let n = |key: &str| {
            art.get(name, key)?
                .trim()
                .parse::<u16>()
                .ok()
                .map(usize::from)
        };
        let rate = |key: &str| rules.get(unit, key)?.trim().parse::<u32>().ok();
        let directions = n("Facings").or_else(|| n("Rotations")).unwrap_or(8).max(1);
        let walk_start = n("StartWalkFrame").unwrap_or(0);
        let available = count.checked_sub(walk_start)? / directions;
        let walk = n("WalkFrames").unwrap_or(12.min(available)).max(1);
        let fire = n("FiringFrames").unwrap_or(0);
        let stand = n("StandingFrames").unwrap_or(usize::from(fire > 0));
        let walk_end = walk.checked_mul(directions)?;
        if walk_start.checked_add(walk_end)? > count {
            return None;
        }
        let stand_start = if stand == 0 {
            walk_start
        } else {
            n("StartStandFrame").unwrap_or(walk_end)
        };
        let stand_stride = if stand == 0 { walk } else { stand };
        let fire_start = n("StartFiringFrame").unwrap_or((walk + stand).checked_mul(directions)?);
        if stand_start.checked_add(stand_stride.checked_mul(directions)?)? > count
            || (fire != 0 && fire_start.checked_add(fire.checked_mul(directions)?)? > count)
        {
            return None;
        }
        Some(Self {
            directions,
            walk_start,
            walk,
            stand_start,
            stand_stride,
            fire_start,
            fire,
            walk_rate: rate("WalkRate").unwrap_or(1).max(1),
            idle_rate: rate("IdleRate").unwrap_or(0),
        })
    }

    /// Resume the remaining firing frames at the current bearing. The
    /// animation is sampled from the simulation even on the first visible draw.
    pub(super) fn reentry(self, tick: u32, age: u32) -> Option<Release> {
        let duration = self.fire as u32 * 2;
        let elapsed = age.saturating_sub(2);
        (elapsed < duration).then_some(Release {
            tick: tick.saturating_sub(elapsed),
            duration,
        })
    }

    pub(super) fn frame(
        self,
        face: u8,
        moving: bool,
        tick: u32,
        release: Option<Release>,
    ) -> usize {
        self.sample(face, moving, tick, release, None)
    }

    pub(super) fn sample(
        self,
        face: u8,
        moving: bool,
        tick: u32,
        release: Option<Release>,
        phase: Option<u32>,
    ) -> usize {
        // A shot starts the countdown. Turning changes the sprite row
        // without restarting the action or freezing the chassis.
        let row = vehicle_shp_facing(face, self.directions);
        if let Some(shot) = release
            && let Some(age) = tick.checked_sub(shot.tick)
            && age < shot.duration
            && shot.duration == self.fire as u32 * 2
        {
            return self.fire_start + (row + 1) * self.fire - 1 - (age / 2) as usize;
        }
        let rate = if moving {
            self.walk_rate
        } else {
            self.idle_rate
        };
        if rate == 0 {
            self.stand_start + row * self.stand_stride
        } else {
            self.walk_start
                + row * self.walk
                + phase.unwrap_or_else(|| tick / rate) as usize % self.walk
        }
    }
}

impl Art {
    pub(crate) fn note_vehicle_fire(&mut self, lib: &Library, unit: &UnitDto, shot: &ShotDto) {
        let Some(tid) = unit.type_id.as_deref() else {
            return;
        };
        self.key_buf.clear();
        self.key_buf.push_str(tid.trim());
        self.key_buf.make_ascii_uppercase();
        if !self.types.contains_key(&self.key_buf) {
            self.resolve_type(lib, tid, KIND_VEHICLE);
        }
        let Some(art) = self.types.get(&self.key_buf).and_then(Option::as_ref) else {
            return;
        };
        let TypeKind::VehicleShp { sheet, .. } = &art.kind else {
            return;
        };
        if sheet.fire == 0
            || self
                .vehicle_fire
                .get(&unit.id)
                .is_some_and(|s| s.tick > shot.tick)
        {
            return;
        }
        self.vehicle_fire.insert(
            unit.id,
            Release {
                tick: shot.tick,
                duration: sheet.fire as u32 * 2,
            },
        );
    }

    pub(crate) fn expire_vehicle_fire(&mut self, now: u32, units: &[UnitDto]) {
        self.vehicle_fire.retain(|id, s| {
            now.wrapping_sub(s.tick) < s.duration
                && units
                    .binary_search_by_key(id, |u| u.id)
                    .is_ok_and(|i| units[i].hp > 0 && units[i].kind == KIND_VEHICLE)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vehicle_blocks_keep_idle_separate_from_stride_and_release() {
        let art = Ini::parse(b"[WALKER]\nWalkFrames=6\nFiringFrames=4\n").unwrap();
        let sheet = Sheet::read(&art, &Ini::default(), "WALKER", "UNIT", 88).unwrap();
        for d in 0..8 {
            let row = usize::from((d + 1) % 8);
            assert_eq!(sheet.frame(d, false, 42, None), 48 + row);
            assert_eq!(sheet.frame(d, true, 11, None), row * 6 + 5);
            let shot = Some(Release {
                tick: 20,
                duration: 8,
            });
            assert_eq!(sheet.frame(d, false, 20, shot), 56 + row * 4 + 3);
            assert_eq!(sheet.frame(d, false, 27, shot), 56 + row * 4);
            assert_eq!(sheet.frame(d, false, 28, shot), 48 + row);
        }
        assert!(Sheet::read(&art, &Ini::default(), "WALKER", "UNIT", 87).is_none());
    }

    #[test]
    fn firing_tracks_turns_without_resetting_the_countdown() {
        use crate::motion::map_facing_from_yaw32;
        let art = Ini::parse(b"[SWIM]\nWalkFrames=6\nFiringFrames=6\n").unwrap();
        let sheet = Sheet::read(&art, &Ini::default(), "SWIM", "UNIT", 104).unwrap();
        let before = map_facing_from_yaw32(3599);
        let after = map_facing_from_yaw32(3600);
        let shot = sheet.reentry(20, 2);
        assert_ne!(before, after);
        assert_eq!(sheet.frame(before, false, 20, shot), 103);
        assert_eq!(sheet.frame(after, false, 25, shot), 95);
        assert_eq!(sheet.frame(after, false, 25, sheet.reentry(25, 7)), 95);
        assert_eq!(sheet.frame(after, false, 32, shot), 54);
        assert!(sheet.reentry(32, 14).is_none());
    }

    #[test]
    fn a_long_swimming_loop_can_advance_while_stationary() {
        let art = Ini::parse(b"[SWIM]\nWalkFrames=20\nFiringFrames=16\n").unwrap();
        let rules = Ini::parse(b"[UNIT]\nWalkRate=2\nIdleRate=4\n").unwrap();
        let sheet = Sheet::read(&art, &rules, "SWIM", "UNIT", 296).unwrap();
        assert_eq!(sheet.frame(7, true, 38, None), 19);
        assert_eq!(sheet.frame(7, false, 38, None), 9);
        assert_eq!(sheet.frame(7, false, 80, None), 0);
    }
}
