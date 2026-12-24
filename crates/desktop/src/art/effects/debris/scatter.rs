//! Some hulls have a debris budget but only the AudioVisual art list.
//! Throw those pieces on the client. Binding them as combat materials would
//! add blast damage and change random draws when replaying existing saves.
use super::{Art, Clip, CombatVisual, FragmentSample, Ini, Library, Part, Rc, Terrain};
use super::{launch, names, number, project};
use crate::terrain::{SURFACE_VOID, SURFACE_WATER};
use rera21_match::battle::debris::{Flight, Motion, SCALE, count, pick_piece};
use rera21_match::battle::{BattleSession, CombatVisualKind};

// Bound extra work in mass losses and on maps with extreme launch settings.
const MAX_ACTIVE: usize = 256;
const MAX_AGE: u32 = 120;

pub(super) struct Scrap {
    pub(super) part: Rc<Part>,
    pub(super) event: CombatVisual,
    pub(super) sample: FragmentSample,
    flight: Flight,
    trail: Option<Rc<Clip>>,
    interval: u32,
    impact: Option<Rc<Clip>>,
    splash: Option<Rc<Clip>>,
}

/// Stable per-event variation without consuming the scenario random stream.
fn visual_word(id: u32, tick: u32, slot: u32) -> u32 {
    let mut value = id.wrapping_mul(2654435761) ^ tick.rotate_left(13) ^ slot;
    value ^= value >> 16;
    value = value.wrapping_mul(2246822519);
    value ^ (value >> 13)
}

fn choices<'a>(rules: &'a Ini, tid: &str) -> Vec<&'a str> {
    // A few stock structures use the singular spelling. Respect explicit
    // opt-outs as well as custom sets, including an empty list.
    let raw = rules
        .get(tid, "DebrisAnim")
        .or_else(|| rules.get(tid, "DebrisAnims"))
        .or_else(|| rules.get(tid, "DebrisTypes"))
        .or_else(|| rules.get("AudioVisual", "MetallicDebris"));
    names(raw).collect()
}

// Screen X is proportional to vx - vy. A pair launched along the same
// diagonal vanishes behind the main blast. Reflect within the authored speed
// range, alternating sides without changing height, spin or time of flight.
fn spread(mut motion: Motion, right: bool) -> Motion {
    if motion.vx.abs_diff(motion.vy) < 8 * SCALE as u32 && motion.vx.signum() == motion.vy.signum()
    {
        motion.vy = motion.vy.saturating_neg();
    }
    if (motion.vx > motion.vy) != right {
        std::mem::swap(&mut motion.vx, &mut motion.vy);
    }
    motion
}

impl Art {
    pub(super) fn scatter_scrap(
        &mut self,
        lib: &Library,
        event: CombatVisual,
        tid: &str,
        origin: [i32; 3],
    ) {
        if !matches!(
            event.kind,
            CombatVisualKind::VehicleDeath | CombatVisualKind::BuildingDeath
        ) {
            return;
        }
        let max = (number(&self.rules, tid, "MaxDebris", 0.) as u32).min(12);
        let available = MAX_ACTIVE.saturating_sub(self.effects.debris.scrap.len());
        if max == 0 || available == 0 {
            return;
        }
        let min = (number(&self.rules, tid, "MinDebris", 2.) as u32).clamp(1, max);
        let mut slot = 0;
        let mut next = || {
            let word = visual_word(event.target, event.tick, slot);
            slot += 1;
            word
        };
        let list = choices(&self.rules, tid);
        let mut launches = Vec::new();
        for i in 0..(count(min, max + 1, &mut next) as usize).min(available) {
            let Some(index) = pick_piece(list.len(), &mut next) else {
                break;
            };
            let name = list[index];
            let motion = launch(&self.art_ini, name, false).start(&mut next);
            let right = (event.target ^ event.tick ^ i as u32) & 1 != 0;
            launches.push((name.to_owned(), spread(motion, right)));
        }
        for (name, motion) in launches {
            let Some(part) = self.fragment_art(lib, &name) else {
                continue;
            };
            let interval = (number(&self.art_ini, &name, "TrailerSeperation", 1.) as u32).max(1);
            let [trail, impact, splash] = [
                self.art_ini.get(&name, "TrailerAnim"),
                self.art_ini.get(&name, "ExpireAnim"),
                self.rules.get("CombatDamage", "SplashList"),
            ]
            .map(|raw| names(raw).next().map(str::to_owned))
            .map(|image| image.and_then(|s| self.fragment_clip(lib, &s, 0).map(|(clip, _)| clip)));
            let [x, y, z] = origin;
            let flight = Flight::new(motion, x, y, z);
            let (x, y, height) = flight.position();
            self.effects.debris.scrap.push(Scrap {
                part,
                event,
                flight,
                trail,
                interval,
                impact,
                splash,
                sample: FragmentSample {
                    stationary: false,
                    position: [x, y, height],
                    floor: z,
                    age: 0,
                    angle: flight.angle,
                    delay: flight.delay,
                },
            });
        }
    }

    pub(crate) fn advance_scrap(&mut self, land: &Terrain, session: &BattleSession, now: u32) {
        let mut scrap = std::mem::take(&mut self.effects.debris.scrap);
        scrap.retain_mut(|p| {
            let Some(age) = now.checked_sub(p.event.tick).filter(|&t| t <= MAX_AGE) else {
                return false;
            };
            // Visit contacts between presentations as well as on the final tick.
            while p.sample.age < age {
                let previous = p.sample.position[2];
                p.flight.step();
                let (wx, wy, z) = p.flight.position();
                let (x, y) = ((wx + 128).div_euclid(256), (wy + 128).div_euclid(256));
                let surface = land.surface(x, y);
                if surface == SURFACE_VOID || !session.explored_cell(x, y) {
                    return false;
                }
                let base = land.z_at(x, y);
                let ground = i32::from(base) * 104 + land.rise(x, y, wx - x * 256, wy - y * 256);
                let deck = session
                    .bridge_height(x, y)
                    .map(|lift| (i32::from(base) + i32::from(lift)) * 104)
                    .filter(|&top| previous >= top);
                let floor = deck.unwrap_or(ground);
                let landed = p.flight.below(floor);
                p.sample.age += 1;
                p.sample.floor = floor;
                p.sample.position = [wx, wy, z.max(floor)];
                let clip = if landed {
                    if deck.is_none() && surface == SURFACE_WATER {
                        &p.splash
                    } else {
                        &p.impact
                    }
                } else if p.sample.age % p.interval == 0 {
                    &p.trail
                } else {
                    continue;
                };
                if let Some(clip) = clip {
                    self.note_debris_animation(
                        p.event.target,
                        project(p.sample.position),
                        (x, y, base),
                        p.event.tick + p.sample.age,
                        0,
                        clip,
                    );
                }
                if landed {
                    return false;
                }
            }
            true
        });
        self.effects.debris.scrap = scrap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presentation_fallback_leaves_the_combat_table_and_opt_outs_alone() {
        let rules = Ini::parse(
            b"[AudioVisual]\nMetallicDebris=Small, Large\n[Tank]\nMaxDebris=2\n\
              [Factory]\nDebrisAnim=Plate\n[Truck]\nDebrisAnims=<none>\n[Ship]\nDebrisTypes=\n",
        )
        .unwrap();
        assert!(super::super::debris_names(&rules, "Tank").is_empty());
        assert_eq!(choices(&rules, "Tank"), ["Small", "Large"]);
        assert_eq!(choices(&rules, "Factory"), ["Plate"]);
        assert!(choices(&rules, "Truck").is_empty());
        assert!(choices(&rules, "Ship").is_empty());
    }

    #[test]
    fn overlapping_diagonals_separate_without_changing_flight_time() {
        let initial = Motion {
            vx: 17 * SCALE,
            vy: 18 * SCALE,
            vz: 25 * SCALE,
            z: 30 * SCALE,
            ..Motion::default()
        };
        let mut paths = [initial, spread(initial, false), spread(initial, true)]
            .map(|m| Flight::new(m, 2048, 2048, 0));
        for _ in 0..15 {
            for p in &mut paths {
                p.step();
            }
        }
        let [(x, y, z), (lx, ly, lz), (rx, ry, rz)] = paths.map(|p| p.position());
        assert!(lx - ly < x - y && x - y < rx - ry);
        assert_eq!((z, z), (lz, rz));
        assert_eq!(spread(Motion::default(), true), Motion::default());
    }
}
