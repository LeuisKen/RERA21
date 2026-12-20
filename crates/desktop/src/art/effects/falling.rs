//! The impact, airborne sequence and landing share a single simulation clock.
use super::{Art, Canvas, Clip, CombatVisual, Drawn, Library, Rc, Terrain, paint};
use crate::art::{
    KIND_INFANTRY, Seq, TypeKind, clamp_seq, parse_seq, resolve_art_section,
    resolve_rules_image, sequence_frame, team_rgb,
};
use crate::art::flight::{infantry_contact_shadow, shadow_index};
use crate::motion::air_lift;
use crate::scene::flying_infantry_facing;
use rera21_match::battle::InfantryFall;

pub(super) struct Loss {
    tick: u32,
    target: u32,
    cell: (i32, i32, u8),
    flight: InfantryFall,
    clip: Rc<Clip>,
    initial: Option<usize>,
    shadow: bool,
    strips: [Seq; 3],
}

fn body_frame(
    [start, falling, finish]: [Seq; 3],
    facing: u8,
    age: u32,
    touchdown: u32,
) -> Option<usize> {
    // Touchdown interrupts the start sequence even on a short fall.
    let (strip, index) = if age >= touchdown {
        (finish, ((age - touchdown) / 3) as usize)
    } else {
        let elapsed = age.checked_sub(1)? as usize;
        if elapsed / 3 < start.frames {
            (start, elapsed / 3)
        } else {
            (
                falling,
                (elapsed - start.frames * 3) % falling.frames.max(1),
            )
        }
    };
    (index < strip.frames).then(|| {
        sequence_frame(
            strip.start,
            strip.frames,
            strip.facing_mult,
            facing,
            index,
            0,
        )
    })
}

/// Truncate world coordinates before translating by the camera. Height
/// uses the same absolute datum for the airborne and ground projections.
pub(super) fn footpoint(
    (x, y): (i32, i32),
    (dx, dy): (i32, i32),
    floor: u32,
    height: u32,
) -> (i32, i32) {
    let (dx, dy) = (i64::from(dx), i64::from(dy));
    let wx = (i64::from(x) * 256 + (dx - dy) * 30) / 256;
    let wy = (i64::from(y) * 256 + (dx + dy) * 15) / 256;
    let lift = if height == 0 {
        0
    } else {
        air_lift(floor.saturating_add(height)) - air_lift(floor)
    };
    (wx as i32, wy as i32 - lift)
}

impl Loss {
    fn sample(&mut self, land: &Terrain, cam: (i32, i32), age: u32, height: u32) -> (i32, i32, u16) {
        let (dx, dy, yaw) = self.flight.advance_to(age);
        let (cx, cy, deck) = self.cell;
        let ground = land.world_lifted(cx, cy, deck);
        let floor = (u32::from(land.z_at(cx, cy)) + u32::from(deck)) * 104;
        let (x, y) = footpoint(ground, (dx, dy), floor, height);
        (556 + x - cam.0, 480 + y - cam.1, yaw)
    }

    pub(super) fn paint(
        &mut self,
        canvas: &mut Canvas,
        drawn: &mut Option<Vec<Drawn>>,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
    ) -> bool {
        let Some(age) = now.checked_sub(self.tick) else {
            return true;
        };
        let landing = self.flight.touchdown();
        if age >= landing && ((age - landing) / 3) as usize >= self.strips[2].frames {
            return false;
        }
        let (x, y, yaw) = self.sample(land, cam, age, self.flight.height_at(age));
        let frame = if age == 0 {
            self.initial
        } else {
            body_frame(self.strips, flying_infantry_facing(yaw), age, landing)
        };
        let Some(frame) = frame else {
            return age < landing;
        };
        // Align the SHP pivot with the contact shadow's widest row.
        paint(canvas, drawn, &self.clip, self.target, frame, x, y - 1);
        true
    }
}

impl Art {
    /// The contact shadow remains on the surface until the landing sequence.
    /// Sampling the body again at this same tick does not advance the drift.
    pub(crate) fn paint_falling_shadows(
        &mut self,
        c: &mut Canvas,
        land: &Terrain,
        cam: (i32, i32),
        now: u32,
    ) {
        let fx = &mut self.effects;
        for loss in &mut fx.falling {
            let Some(age) = now.checked_sub(loss.tick) else { continue };
            if !loss.shadow || age >= loss.flight.touchdown() {
                continue;
            }
            let (x, y, _) = loss.sample(land, cam, age, 0);
            let shadow = fx.fall_shadow.get_or_init(infantry_contact_shadow);
            c.blit(&shadow.image, x + shadow.ox, y + shadow.oy);
        }
    }

    pub(super) fn note_fall(
        &mut self,
        lib: &Library,
        event: CombatVisual,
        tid: &str,
        flight: InfantryFall,
    ) -> Option<()> {
        let facing = flying_infantry_facing(flight.yaw32);
        let TypeKind::Infantry {
            shp,
            shadow_start,
            fire,
            ..
        } = &self.resolve_type(lib, tid, KIND_INFANTRY)?.kind
        else {
            return None;
        };
        let initial = fire.flight_frame(facing, flight.moving, flight.flight_frame);
        let count = *shadow_start;
        let file = shp.clone();
        let image = resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, tid), tid);
        let section = self.art_ini.get(&image, "Sequence")?.trim();
        let strips = ["AirDeathStart", "AirDeathFalling", "AirDeathFinish"].map(|key| {
            let mut strip = parse_seq(self.art_ini.get(section, key).unwrap_or(""));
            if strip.start >= count {
                strip.frames = 0;
            }
            clamp_seq(strip, count)
        });
        if strips.iter().all(|s| s.frames == 0) {
            return None;
        }
        // All three strips and the pose at the lethal hit use one lazy sheet.
        let key = format!("{tid}:AirDeath:{}", event.side);
        let clip = if let Some(cached) = self.effects.clips.get(&key) {
            cached.clone()?
        } else {
            let team = team_rgb(
                event.side,
                self.player_color,
                &self.seat_colors,
                self.neutral_rgb,
            );
            let clip = Rc::new(Clip::load(
                lib,
                &self.art_ini,
                &key,
                self.palette.clone()?,
                Some((&file, 0, count, team)),
            )?);
            self.effects.clips.insert(key, Some(clip.clone()));
            clip
        };
        self.effects.falling.push(Loss {
            tick: event.tick,
            target: event.target,
            cell: (event.x, event.y, event.deck),
            flight,
            clip,
            initial,
            shadow: shadow_index(&self.art_ini, &image).is_some(),
            strips,
        });
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subcell_drift_and_absolute_height_share_the_same_ground_point() {
        let origin = (-390, 1845);
        assert_eq!(footpoint(origin, (9, 27), 208, 500), (-392, 1775));
        assert_eq!(footpoint(origin, (-5, 33), 208, 475), (-394, 1778));
        assert_eq!(footpoint(origin, (-64, -64), 208, 115), (-390, 1821));
        assert_eq!(footpoint(origin, (-64, -64), 208, 25), (-390, 1834));
        assert_eq!(footpoint(origin, (-64, -64), 208, 0), (-390, 1837));
    }

    #[test]
    fn landing_interrupts_start_and_finish_never_loops() {
        let strips = ["340,8,0", "348,1,0", "349,6,0"].map(parse_seq);
        let frame = |age, land| body_frame(strips, 5, age, land);
        assert_eq!(frame(0, 12), None);
        assert_eq!(frame(1, 12), Some(340));
        assert_eq!(frame(3, 12), Some(340));
        assert_eq!(frame(4, 12), Some(341));
        assert_eq!(frame(11, 12), Some(343));
        assert_eq!(frame(12, 12), Some(349));
        assert_eq!(frame(29, 12), Some(354));
        assert_eq!(frame(30, 12), None);
        assert_eq!(frame(24, 30), Some(347));
        assert_eq!(frame(25, 30), Some(348));
        assert_eq!(frame(29, 30), Some(348));
        assert_eq!(frame(30, 30), Some(349));
    }
}
