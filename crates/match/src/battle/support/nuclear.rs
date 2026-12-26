//! A missile silo launches a carrier. Its detonation releases a second
//! projectile over the designated cell, with a separate pre-impact animation.
use super::{
    Battle, HashMap, KIND_BASE, Rules, UnitMeta, entry_value, parse_bool, parse_i32_floor,
};
use crate::battle::BattleSession;
use rera21_sim::battle::PowerPhase;
use std::sync::Arc;

type Index<'a> = HashMap<String, &'a [(String, String)]>;

#[derive(Clone, Debug)]
struct Vertical {
    altitude: i32,
    acceleration: u8,
    image: String,
    owner_palette: bool,
}

fn section<'a>(index: &Index<'a>, id: &str) -> Option<&'a [(String, String)]> {
    index.get(&id.trim().to_ascii_lowercase()).copied()
}

impl Vertical {
    fn read(index: &Index<'_>, weapon: &[(String, String)]) -> Option<Self> {
        let row = section(index, entry_value(weapon, "Projectile")?)?;
        if !parse_bool(entry_value(row, "Vertical")?, false) {
            return None;
        }
        Some(Self {
            altitude: parse_i32_floor(entry_value(row, "DetonationAltitude")?)
                .filter(|n| *n > 0)?,
            acceleration: entry_value(row, "Acceleration")
                .and_then(parse_i32_floor)
                .unwrap_or(0)
                .clamp(0, 255) as u8,
            image: entry_value(row, "Image").unwrap_or("").trim().to_owned(),
            owner_palette: entry_value(row, "FirersPalette").is_some_and(|s| parse_bool(s, false)),
        })
    }
}

#[derive(Clone, Debug, Default)]
struct Trailer {
    takeoff: u32,
    delay: i32,
    duration: u32,
    step: u32,
}

impl Trailer {
    fn due(&self, frame: u32) -> bool {
        self.duration != 0 && (frame as i32).checked_rem(self.delay) == Some(0)
    }

    /// An animation removed during the live object pass shifts the next
    /// object behind the visitor. Timers still elapse, but an expired frame
    /// cannot reload until its owner is visited. The payload follows the last
    /// carrier puff in this order, even after the carrier itself has gone.
    fn visit(&self, live: &mut Vec<(u32, i32)>, mut shifted: bool) -> bool {
        if live.is_empty() {
            return false;
        }
        live.retain_mut(|(elapsed, _)| {
            let due = elapsed.saturating_add(1);
            if !shifted || !due.is_multiple_of(self.step) {
                *elapsed = due;
            }
            shifted = *elapsed >= self.duration;
            !shifted
        });
        shifted
    }
}

#[derive(Clone, Debug)]
pub(super) struct MissileRules {
    up: Option<Vertical>,
    down: Vertical,
    trailer: Trailer,
    damage: i32,
    radiation: u16,
    warhead: String,
}

impl MissileRules {
    pub(super) fn read(index: &Index<'_>, power: &[(String, String)]) -> Option<Arc<Self>> {
        let up = entry_value(power, "WeaponType").and_then(|id| {
            let weapon = section(index, id)?;
            let maker = section(index, entry_value(weapon, "Warhead")?)?;
            parse_bool(entry_value(maker, "NukeMaker")?, false).then_some(())?;
            Vertical::read(index, weapon)
        });
        let payload = section(index, "NukePayload")?;
        Some(Arc::new(Self {
            up,
            down: Vertical::read(index, payload)?,
            trailer: Trailer::default(),
            damage: parse_i32_floor(entry_value(payload, "Damage")?)?,
            radiation: entry_value(payload, "RadLevel")
                .and_then(parse_i32_floor)
                .unwrap_or(0)
                .clamp(0, i32::from(u16::MAX)) as u16,
            warhead: entry_value(payload, "Warhead")?.trim().to_ascii_lowercase(),
        }))
    }
}

/// Vertical motion in leptons. Speed is retained in Q16 between visits.
/// The squared magnitude uses a 14-bit mantissa with an even exponent.
/// A plain +Acceleration on integer Z drifts noticeably on long flights.
#[derive(Clone, Copy)]
struct Flight {
    cell: (i32, i32),
    floor: i32,
    z: i32,
    speed: u32,
    age: u32,
}

impl Flight {
    fn at(battle: &Battle, cell: (i32, i32), speed: u32, lift: i32) -> Self {
        let floor = battle
            .terrain_grid()
            .and_then(|g| g.get(cell.0, cell.1))
            .map_or(0, |c| c.surface_z(false, 0, 0));
        Self {
            cell,
            floor,
            z: floor.saturating_add(lift),
            speed: speed << 16,
            age: 0,
        }
    }

    fn advance(&mut self, acceleration: u8, direction: i32) {
        const LIMIT: u32 = 255 << 16;
        if self.speed < LIMIT && acceleration != 0 {
            let square = u64::from(self.speed).pow(2);
            let drop_bits = (square.ilog2() & !1).saturating_sub(13);
            let magnitude = ((square >> drop_bits) << drop_bits).isqrt();
            let next = (magnitude >> 16) + u64::from(acceleration);
            self.speed =
                (((u64::from(self.speed) * next) << 16) / magnitude).min(u64::from(LIMIT)) as u32;
        }
        self.z = self.z.saturating_add(direction * (self.speed >> 16) as i32);
        self.age += 1;
    }
}

enum Stage {
    Rise(Flight),
    Fall(Flight),
    Intro(u32),
}

pub(super) struct NukeEffect {
    pub side: u8,
    pub x: i32,
    pub y: i32,
    firer: u32,
    profile: Arc<MissileRules>,
    stage: Stage,
    intro: u32,
    trail: Vec<(u32, i32)>,
}

#[derive(Clone, Copy)]
pub struct NuclearSample<'a> {
    pub firer: u32,
    pub side: u8,
    pub position: [i32; 3],
    pub image: &'a str,
    pub owner_palette: bool,
    pub age: u32,
    pub trail: &'a [(u32, i32)],
}

impl BattleSession {
    pub fn configure_missile_trailers(
        &mut self,
        takeoff: u32,
        mut resolve: impl FnMut(&str) -> (i32, u32, u32),
    ) {
        for weapon in &mut self.support.catalog {
            let Some(profile) = &mut weapon.missile else {
                continue;
            };
            let Some(up) = &profile.up else { continue };
            let (delay, frames, step) = resolve(&up.image);
            Arc::make_mut(profile).trailer = Trailer {
                takeoff,
                delay,
                duration: frames.saturating_mul(step),
                step: step.max(1),
            };
        }
    }

    pub fn set_warhead_intro_ticks(&mut self, ticks: u32) {
        self.support.warhead_intro_ticks = ticks;
    }
    pub fn nuclear_samples(&self) -> impl Iterator<Item = NuclearSample<'_>> {
        self.support.powers.nuclear_samples().filter(|sample| {
            let [x, y, _] = sample.position;
            self.vision.as_ref().is_none_or(|v| v.is_explored(x, y))
        })
    }
}

/// The first silo of `side` that can launch, with the centre of its foundation.
pub(super) fn launch_silo(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    side: u8,
    silos: &HashMap<String, bool>,
) -> Option<(u32, (i32, i32))> {
    let silo = battle
        .units()
        .iter()
        .filter(|u| {
            u.side == side
                && u.hp > 0
                && u.kind == KIND_BASE
                && !battle.is_controlled(u.id)
                && meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|name| silos.keys().any(|id| id.eq_ignore_ascii_case(name)))
        })
        .min_by_key(|u| u.id)?;
    let (w, h) = battle.structure_size(silo.id)?;
    Some((silo.id, (silo.x + w / 2, silo.y + h / 2)))
}

impl NukeEffect {
    /// A missile that rises from `silo`, or a payload that falls at once.
    pub(super) fn new(
        battle: &Battle,
        rules: &Rules,
        side: u8,
        (x, y): (i32, i32),
        profile: &Arc<MissileRules>,
        silo: Option<(u32, (i32, i32))>,
        intro: u32,
    ) -> Option<Self> {
        rules.warhead(&profile.warhead)?;
        let (firer, stage) = match silo {
            None => (0, Stage::Fall(Flight::at(battle, (x, y), 100, 20_000))),
            Some((id, origin)) => {
                profile.up.as_ref()?;
                (id, Stage::Rise(Flight::at(battle, origin, 10, 0)))
            }
        };
        Some(Self {
            side,
            x,
            y,
            firer,
            profile: profile.clone(),
            stage,
            intro,
            trail: Vec::new(),
        })
    }

    pub(super) fn tick(&mut self, battle: &mut Battle, rules: &Rules) -> bool {
        let trailer = &self.profile.trailer;
        let mut released = false;
        if let Stage::Rise(flight) = &mut self.stage {
            let Some(up) = self.profile.up.as_ref() else {
                return true;
            };
            if flight.age == 0 {
                battle.power_visual(
                    self.side,
                    flight.cell.0,
                    flight.cell.1,
                    PowerPhase::MissileLaunch,
                );
            }
            // The match commits support after advancing the battle clock.
            // SpawnDelay checks the shared frame at the start of the pass.
            let emit = trailer.due(battle.tick_count().wrapping_sub(1));
            let takeoff_ended = trailer.takeoff > 0 && flight.age == trailer.takeoff;
            let lift = flight.z;
            flight.advance(up.acceleration, 1);
            released = flight.z > up.altitude;
            if !released {
                trailer.visit(&mut self.trail, takeoff_ended);
            }
            if emit {
                self.trail.push((0, lift));
            }
            if !released {
                return false;
            }
            self.stage = Stage::Fall(Flight::at(battle, (self.x, self.y), 1, up.altitude));
        }
        if let Stage::Fall(flight) = &mut self.stage {
            if trailer.visit(&mut self.trail, released) {
                return false;
            }
            // The surface crossing is detected on the next projectile visit.
            if flight.z >= flight.floor {
                flight.advance(self.profile.down.acceleration, -1);
                if flight.z <= self.profile.down.altitude {
                    return false;
                }
            }
            battle.power_visual(self.side, self.x, self.y, PowerPhase::WarheadIntro);
            if self.intro != 0 {
                self.stage = Stage::Intro(self.intro);
                return false;
            }
        }
        if let Stage::Intro(remaining) = &mut self.stage {
            *remaining -= 1;
            if *remaining != 0 {
                return false;
            }
        }
        let Some(wh) = rules.warhead(&self.profile.warhead) else {
            return true;
        };
        battle.power_visual(self.side, self.x, self.y, PowerPhase::Warhead);
        if self.profile.radiation > 0 {
            let radius = rera21_sim::combat::rad_site_radius_256(wh.spread_256);
            battle.create_rad_site_256(self.x, self.y, self.profile.radiation, radius);
        }
        super::strikes::power_blast(
            battle,
            self.side,
            self.firer,
            self.x,
            self.y,
            self.profile.damage,
            wh,
        );
        true
    }

    pub(super) fn sample(&self) -> Option<NuclearSample<'_>> {
        let (flight, profile) = match &self.stage {
            Stage::Rise(f) => (f, self.profile.up.as_ref()?),
            Stage::Fall(f) => (f, &self.profile.down),
            Stage::Intro(_) => return None,
        };
        (flight.age != 0).then_some(NuclearSample {
            firer: self.firer,
            side: self.side,
            position: [flight.cell.0, flight.cell.1, flight.z],
            image: &profile.image,
            owner_palette: profile.owner_palette,
            age: flight.age,
            trail: if matches!(self.stage, Stage::Rise(_)) {
                &self.trail
            } else {
                &[]
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Support, section_index};
    use super::*;
    use crate::battle::live::LiveBattle;
    use crate::rules::Sections;
    use rera21_sim::battle::{CombatVisualKind, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, Unit};

    fn battlefield() -> (Battle, HashMap<u32, UnitMeta>, Sections) {
        let mut sections = Sections::default();
        let mut insert = |name: &str, pairs: &[(&str, &str)]| {
            sections.insert(
                name.to_owned(),
                pairs
                    .iter()
                    .map(|&(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            );
        };
        insert("SuperWeaponTypes", &[("0", "SiloStrike")]);
        insert("BuildingTypes", &[("0", "SITE")]);
        insert(
            "SITE",
            &[
                ("NukeSilo", "yes"),
                ("SuperWeapon", "SiloStrike"),
                ("ChargedAnimTime", "1"),
            ],
        );
        insert(
            "SiloStrike",
            &[
                ("Type", "MultiMissile"),
                ("RechargeTime", "0"),
                ("WeaponType", "Carrier"),
            ],
        );
        insert(
            "Carrier",
            &[
                ("Projectile", "Ascend"),
                ("Warhead", "Split"),
                ("Damage", "23"),
            ],
        );
        insert("Split", &[("NukeMaker", "yes")]);
        insert(
            "Ascend",
            &[
                ("Vertical", "yes"),
                ("Acceleration", "1"),
                ("Image", "UP"),
                ("DetonationAltitude", "20000"),
            ],
        );
        insert(
            "NukePayload",
            &[
                ("Projectile", "Return"),
                ("Warhead", "Blast"),
                ("RadLevel", "500"),
                ("Damage", "600"),
            ],
        );
        insert(
            "Return",
            &[
                ("Vertical", "yes"),
                ("Acceleration", "1"),
                ("Image", "DOWN"),
                ("DetonationAltitude", "30000"),
            ],
        );
        insert(
            "Blast",
            &[
                ("CellSpread", "3"),
                ("PercentAtMax", "0.5"),
                (
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                ),
            ],
        );
        let mut b = Battle::new(
            16,
            16,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    x: 1,
                    y: 1,
                    hp: 800,
                    kind: KIND_BASE,
                },
                Unit {
                    id: 2,
                    side: SIDE_ENEMY,
                    x: 10,
                    y: 10,
                    hp: 1200,
                    kind: KIND_TANK,
                },
                Unit {
                    id: 3,
                    side: SIDE_ENEMY,
                    x: 13,
                    y: 13,
                    hp: 1200,
                    kind: KIND_TANK,
                },
            ],
            vec![false; 256],
        );
        assert!(b.reserve_structure(1, 3, 3));
        let meta = HashMap::from([(
            1,
            UnitMeta {
                type_id: Some("Site".to_owned()),
                ..Default::default()
            },
        )]);
        (b, meta, sections)
    }

    #[test]
    fn carrier_smoke_retires_in_visit_order_and_can_defer_the_payload_only_once() {
        let trailer = Trailer {
            takeoff: 24,
            delay: 3,
            duration: 40,
            step: 2,
        };
        let mut live = Vec::new();
        let mut skips = Vec::new();
        for tick in 47..=290 {
            let released = tick == 240;
            let shifted = trailer.visit(&mut live, released || tick == 47 + trailer.takeoff);
            if tick >= 240 && shifted {
                skips.push(tick);
            }
            if tick <= 240 && trailer.due(tick - 1) {
                live.push((0, tick as i32));
            }
            match tick {
                49 => assert_eq!(live, [(0, 49)]),
                89 => assert_eq!(live.first(), Some(&(39, 49))),
                90 => assert_eq!(live.first().unwrap().1, 52),
                277 => assert_eq!(live, [(39, 238)]),
                278 => assert!(live.is_empty()),
                _ => {}
            }
        }
        assert_eq!(skips, [278]);
        assert!(!Trailer::default().due(48));
    }

    #[test]
    fn silo_flight_uses_both_projectiles_and_waits_for_intro_before_the_single_damage_and_radiation_visit()
     {
        let (mut b, mut meta, sections) = battlefield();
        let rules = Rules::new(&sections);
        let mut support = Support::new(Some(&sections), 0);
        support.warhead_intro_ticks = 21;
        support.sync(&b, &meta, true);
        let mut next = 4;
        support.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert_eq!(support.housing(1, 0), Some((true, None)));
        assert!(support.activate(
            "SiloStrike",
            10,
            10,
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        for visit in 1..=420 {
            support.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
            let sample = support.powers.nuclear_samples().next();
            match visit {
                1..=194 => {
                    let missile = sample.unwrap();
                    assert_eq!(missile.image, "UP");
                    assert_eq!(&missile.position[..2], &[2, 2]);
                }
                195..=398 => {
                    let missile = sample.unwrap();
                    assert_eq!(missile.image, "DOWN");
                    assert_eq!(&missile.position[..2], &[10, 10]);
                }
                _ => assert!(sample.is_none()),
            }
            if visit < 420 {
                assert_eq!(b.units()[1].hp, 1200);
                assert!(!b.radiation_active());
            }
        }
        assert_eq!(b.units()[1].hp, 600);
        assert_eq!(b.units()[2].hp, 1200, "outside circular spread");
        assert!(b.radiation_active());
        let phases = b
            .combat_visuals()
            .iter()
            .filter_map(|v| match v.kind {
                CombatVisualKind::Power(phase) => Some(phase),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            [
                PowerPhase::MissileLaunch,
                PowerPhase::WarheadIntro,
                PowerPhase::Warhead
            ]
        );
        support.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert_eq!(b.units()[1].hp, 600);
    }

    #[test]
    fn malformed_carrier_and_missing_payload_cannot_create_an_instant_blast() {
        let (mut b, mut meta, mut sections) = battlefield();
        sections.remove("Split");
        let rules = Rules::new(&sections);
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let mut next = 4;
        support.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next));
        assert!(!support.activate(
            "SiloStrike",
            10,
            10,
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut next)
        ));
        assert_eq!(b.units()[1].hp, 1200);
        assert!(support.view().unwrap()[0].ready);
        sections.remove("NukePayload");
        let index = section_index(&sections);
        assert!(MissileRules::read(&index, index["silostrike"]).is_none());
    }

    #[test]
    fn launch_to_contact_is_measured_in_world_height_and_intro_follows_on_the_next_visit() {
        let mut ascent = Flight {
            cell: (2, 2),
            floor: 208,
            z: 208,
            speed: 10 << 16,
            age: 0,
        };
        while ascent.z <= 20_000 {
            ascent.advance(1, 1);
        }
        assert_eq!(ascent.age, 194);
        let mut descent = Flight {
            cell: (10, 10),
            floor: 208,
            z: 20_208,
            speed: 1 << 16,
            age: 0,
        };
        while descent.z >= descent.floor {
            descent.advance(1, -1);
        }
        assert_eq!(descent.age, 204);
    }
}
