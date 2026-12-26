//! Spawned-missile overlays: General family damage / CombatDamage warhead /
//! MissileSpawn aircraft ballistics. Ordinary Spawner aircraft are left alone.

use super::{
    SectionIndex, Weapon, clamp_name, eq_key, parse_bool, parse_i32_floor, parse_number,
    parse_u16_clamped, parse_verses,
};

/// General / CombatDamage missile families matched by spawn type name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Family {
    V3Rocket,
    DMisl,
    CMisl,
}

impl Family {
    const ALL: [Family; 3] = [Family::V3Rocket, Family::DMisl, Family::CMisl];

    fn type_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3RocketType",
            Family::DMisl => "DMislType",
            Family::CMisl => "CMislType",
        }
    }

    fn damage_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3RocketDamage",
            Family::DMisl => "DMislDamage",
            Family::CMisl => "CMislDamage",
        }
    }

    fn pause_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3RocketPauseFrames",
            Family::DMisl => "DMislPauseFrames",
            Family::CMisl => "CMislPauseFrames",
        }
    }

    fn tilt_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3RocketTiltFrames",
            Family::DMisl => "DMislTiltFrames",
            Family::CMisl => "CMislTiltFrames",
        }
    }

    fn acceleration_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3RocketAcceleration",
            Family::DMisl => "DMislAcceleration",
            Family::CMisl => "CMislAcceleration",
        }
    }

    fn warhead_key(self) -> &'static str {
        match self {
            Family::V3Rocket => "V3Warhead",
            Family::DMisl => "DMislWarhead",
            Family::CMisl => "CMislWarhead",
        }
    }
}

/// Case-insensitive match of `spawns` against General V3RocketType / DMislType / CMislType.
fn find_family(lookup: &SectionIndex<'_>, spawns: &str) -> Option<Family> {
    let name = spawns.trim();
    if name.is_empty() {
        return None;
    }
    for family in Family::ALL {
        let typ = lookup
            .value("General", family.type_key())
            .unwrap_or("")
            .trim();
        if !typ.is_empty() && eq_key(typ, name) {
            return Some(family);
        }
    }
    None
}

/// Weapon `MinimumRange` cells → 256ths; missing / non-positive → 0.
pub(super) fn minimum_range_256(raw: &str) -> u32 {
    match parse_number(raw) {
        None => 0,
        Some(n) if !n.is_finite() || n <= 0.0 => 0,
        Some(n) => {
            let cells = (n * 256.0).trunc() as i64;
            if cells <= 0 {
                0
            } else if cells >= i64::from(u32::MAX) {
                u32::MAX
            } else {
                cells as u32
            }
        }
    }
}

/// Aircraft Speed → ballistics `speed_256`: `min(256, floor(Speed * 256 / 100))`.
fn missile_speed_256(speed: i32) -> u16 {
    if speed <= 0 {
        return 0;
    }
    let scaled = (i64::from(speed).saturating_mul(256)) / 100;
    if scaled <= 0 {
        0
    } else if scaled >= 256 {
        256
    } else {
        scaled as u16
    }
}

/// General `*Acceleration` → `acceleration_q8` (`round(value * 256)`, saturate u16).
/// Missing / non-finite / non-positive → 0 (no accel, immediate cap).
fn family_acceleration_q8(lookup: &SectionIndex<'_>, family: Family) -> u16 {
    match parse_number(
        lookup
            .value("General", family.acceleration_key())
            .unwrap_or(""),
    ) {
        None => 0,
        Some(n) if !n.is_finite() || n <= 0.0 => 0,
        Some(n) => {
            let v = (n * 256.0).round();
            if !v.is_finite() || v <= 0.0 {
                0
            } else if v >= f64::from(u16::MAX) {
                u16::MAX
            } else {
                v as u16
            }
        }
    }
}

/// Host `SpawnsNumber`; empty / illegal → 1.
fn spawns_number(lookup: &SectionIndex<'_>, host: &str) -> u8 {
    match parse_number(lookup.value(host, "SpawnsNumber").unwrap_or("")) {
        None => 1,
        Some(n) if !n.is_finite() => 1,
        Some(n) => {
            let v = n.trunc() as i64;
            if v < 0 {
                1
            } else {
                v.clamp(0, i64::from(u8::MAX)) as u8
            }
        }
    }
}

/// Confirmed MissileSpawn launcher: replace placeholder damage/warhead, set arc ballistics.
/// Non-missile Spawner aircraft are ignored. Unmatched General Type, illegal/non-positive Speed,
/// or illegal / missing General damage → damage 0 (never keep placeholder or allow instant hits).
pub(super) fn overlay_spawned_missile(
    lookup: &SectionIndex<'_>,
    host: &str,
    weapon_name: &str,
    weapon: &mut Weapon,
) {
    if !parse_bool(lookup.value(weapon_name, "Spawner").unwrap_or(""), false) {
        return;
    }
    let spawns_raw = lookup.value(host, "Spawns").unwrap_or("").trim();
    if spawns_raw.is_empty() || eq_key(spawns_raw, "none") {
        return;
    }
    let spawn_id = clamp_name(spawns_raw);
    if spawn_id.is_empty() {
        return;
    }
    if !parse_bool(lookup.value(&spawn_id, "MissileSpawn").unwrap_or(""), false) {
        // Ordinary aircraft Spawner — leave weapon unchanged.
        return;
    }
    let Some(family) = find_family(lookup, &spawn_id) else {
        // MissileSpawn confirmed but no General Type match — never keep placeholder damage.
        weapon.damage = 0;
        return;
    };

    // Aircraft Speed → speed_256 via floor(Speed*256/100) capped at 256. Illegal / <=0 → no damage.
    let speed = parse_i32_floor(lookup.value(&spawn_id, "Speed").unwrap_or("")).unwrap_or(0);
    let speed_ok = speed > 0;

    // Never keep launcher placeholder damage.
    let damage = if speed_ok {
        match parse_i32_floor(lookup.value("General", family.damage_key()).unwrap_or("")) {
            Some(v) if v > 0 => v,
            _ => 0,
        }
    } else {
        0
    };
    weapon.damage = damage;

    let warhead = clamp_name(
        lookup
            .value("CombatDamage", family.warhead_key())
            .unwrap_or("")
            .trim(),
    );
    weapon.warhead = warhead.clone();
    weapon.verses = if warhead.is_empty() {
        Vec::new()
    } else {
        parse_verses(lookup.value(&warhead, "Verses").unwrap_or(""))
    };

    // Reuse parent warhead/projectile parse; keep weapon MinimumRange already applied.
    let minimum_256 = weapon.ballistics.minimum_256;
    let burst_delays = weapon.ballistics.burst_delays;
    let mut ballistics = super::parse_ballistics(lookup, weapon_name, &warhead, &burst_delays);
    ballistics.minimum_256 = minimum_256;

    // Missile flight: aim ground cell (style 1).
    // Speed is leptons/tick scaled: min(256, floor(Speed*256/100)), not raw Speed.
    ballistics.style = 1;
    ballistics.speed_256 = if speed_ok {
        missile_speed_256(speed)
    } else {
        0
    };
    ballistics.acceleration_q8 = if speed_ok {
        family_acceleration_q8(lookup, family)
    } else {
        0
    };

    let pause =
        parse_u16_clamped(lookup.value("General", family.pause_key()).unwrap_or("")).unwrap_or(0);
    let tilt =
        parse_u16_clamped(lookup.value("General", family.tilt_key()).unwrap_or("")).unwrap_or(0);
    ballistics.launch_ticks = pause.saturating_add(tilt);

    let cap = spawns_number(lookup, host);
    ballistics.burst = ballistics.burst.min(cap);
    let prefix = family.type_key().trim_end_matches("Type");
    let number = |suffix: &str| {
        lookup
            .value("General", &format!("{prefix}{suffix}"))
            .and_then(parse_number)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    let altitude = number("Altitude") as u16;
    if altitude > 0 && speed_ok && cap != 0 && damage > 0 {
        let pitch = |key| (number(key).clamp(-1.0, 1.0) * 2048.0).round() as i16;
        let turn =
            (number("TurnRate") * 8192.0 / core::f64::consts::TAU).clamp(0.0, f64::from(u16::MAX));
        ballistics.rocket = Some(rera21_sim::battle::RocketRules {
            type_key: 0,
            strength: lookup
                .value(&spawn_id, "Strength")
                .and_then(parse_i32_floor)
                .unwrap_or(0),
            armor: crate::battle::armor_index(lookup.value(&spawn_id, "Armor").unwrap_or("")),
            sight: lookup
                .value(&spawn_id, "Sight")
                .and_then(parse_u16_clamped)
                .unwrap_or(1),
            dont_score: parse_bool(lookup.value(&spawn_id, "DontScore").unwrap_or(""), false),
            immune_psionics: parse_bool(
                lookup.value(&spawn_id, "ImmuneToPsionics").unwrap_or(""),
                false,
            ),
            ignore_auto: super::is_explicit_no(lookup.value(&spawn_id, "LegalTarget"))
                || super::is_explicit_yes(lookup.value(&spawn_id, "Insignificant")),
            height_gated: family == Family::CMisl,
            count: cap,
            pause,
            tilt,
            altitude,
            // Both naval pools use the naval launcher release timer. Cruise
            // missiles continue rising independently after leaving the slot.
            release: if family == Family::CMisl {
                let frames = |key| lookup.value("General", key).and_then(parse_u16_clamped);
                u32::from(frames("DMislPauseFrames").unwrap_or(pause))
                    + u32::from(frames("DMislTiltFrames").unwrap_or(tilt))
            } else {
                u32::from(pause) + u32::from(tilt)
            },
            second_offset: lookup
                .value(host, "SecondSpawnOffset")
                .and_then(super::weapons::parse_mount_flh)
                .unwrap_or_default(),
            initial: pitch("PitchInitial"),
            final_pitch: pitch("PitchFinal"),
            turn: turn.round() as u16,
            turn_fraction: ((turn - turn.round()) * 256.0).round() as i8,
            rot: parse_i32_floor(lookup.value(&spawn_id, "ROT").unwrap_or(""))
                .unwrap_or(0)
                .clamp(0, 127) as u8,
            body: number("BodyLength") as u16,
            lazy: parse_bool(
                lookup
                    .value("General", &format!("{prefix}LazyCurve"))
                    .unwrap_or(""),
                false,
            ),
            raise: if family == Family::CMisl {
                number("RaiseRate") as i16
            } else {
                0
            },
            regen: lookup
                .value(host, "SpawnRegenRate")
                .and_then(parse_u16_clamped)
                .unwrap_or(0),
            alternate: parse_bool(lookup.value(host, "NoSpawnAlt").unwrap_or(""), false),
        });
        // Rails launch through the carrier timer, independent of the
        // weapon's fallback inter-shot jitter.
        let spacing = if parse_bool(lookup.value(host, "MissileSpawn").unwrap_or(""), false) {
            9
        } else {
            20
        };
        ballistics.burst_delays.fill(spacing);
        ballistics.inviso = false;
        ballistics.cluster = None;
        ballistics.gravity = 0;
    }
    weapon.ballistics = ballistics;

    let regen = parse_u16_clamped(lookup.value(host, "SpawnRegenRate").unwrap_or("")).unwrap_or(0);
    weapon.rof = weapon.rof.max(regen);
}

/// Resolve the child independently of the host after assigning catalog indices.
pub(super) fn bind_aircraft_type(
    lookup: &SectionIndex<'_>,
    keys: &[String],
    host: &mut super::Techno,
) {
    for weapon in host.primary.iter_mut().chain(host.secondary.iter_mut()) {
        let Some(rocket) = weapon.ballistics.rocket.as_mut() else {
            continue;
        };
        let name = super::normalize_key(lookup.value(&host.id, "Spawns").unwrap_or(""));
        rocket.type_key = keys
            .binary_search(&name)
            .ok()
            .and_then(|i| u16::try_from(i + 1).ok())
            .unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Rules, Sections};
    use super::minimum_range_256;

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    #[test]
    fn minimum_range_cells_to_256ths() {
        assert_eq!(minimum_range_256(""), 0);
        assert_eq!(minimum_range_256("0"), 0);
        assert_eq!(minimum_range_256("-1"), 0);
        assert_eq!(minimum_range_256("3"), 3 * 256);
        assert_eq!(minimum_range_256("2.5"), 640);
    }

    #[test]
    fn air_defense_uses_the_spawned_aircraft_profile() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "Ship")]),
            ("AircraftTypes", &[("0", "Round")]),
            (
                "General",
                &[
                    ("CMislType", "ROUND"),
                    ("CMislDamage", "180"),
                    ("CMislAltitude", "768"),
                    ("CMislTurnRate", "0.1"),
                ],
            ),
            ("CombatDamage", &[("CMislWarhead", "Blast")]),
            ("Blast", &[("Verses", "100%")]),
            (
                "Ship",
                &[
                    ("Secondary", "Battery"),
                    ("Spawns", "round"),
                    ("Strength", "800"),
                    ("Armor", "heavy"),
                    ("Sight", "8"),
                ],
            ),
            (
                "Battery",
                &[
                    ("Damage", "1"),
                    ("Range", "20"),
                    ("ROF", "55"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "Round",
                &[
                    ("MissileSpawn", "yes"),
                    ("Speed", "20"),
                    ("Strength", "50"),
                    ("ROT", "4"),
                    ("Armor", "special_2"),
                    ("Sight", "1"),
                    ("DontScore", "yes"),
                    ("ImmuneToPsionics", "yes"),
                    ("ThreatPosed", "0"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let battery = rules.get("Ship").unwrap().secondary.as_ref().unwrap();
        let rocket = battery.ballistics.rocket.unwrap();
        assert_eq!(rocket.type_key, rules.get("Round").unwrap().index + 1);
        assert_eq!((rocket.strength, rocket.armor, rocket.sight), (50, 10, 1));
        assert_eq!(
            (rocket.rot, rocket.turn, rocket.turn_fraction),
            (4, 130, 97)
        );
        assert!(rocket.height_gated && rocket.dont_score && rocket.immune_psionics);
        assert!(!rocket.ignore_auto);
    }

    #[test]
    fn extended_type_names_match_case_insensitively() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "LAUNCHER")]),
            (
                "General",
                &[
                    ("v3rockettype", "pOd"),
                    ("V3RocketDamage", "200"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                ],
            ),
            ("CombatDamage", &[("V3Warhead", "V3WH")]),
            ("V3WH", &[("Verses", "100%,50%")]),
            ("Pod", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            (
                "LAUNCHER",
                &[("Primary", "Gun"), ("Spawns", "POD"), ("SpawnsNumber", "1")],
            ),
            (
                "Gun",
                &[
                    ("Damage", "1"),
                    ("Range", "8"),
                    ("ROF", "50"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "YES"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);
        let gun = rules.get("LAUNCHER").unwrap().primary.as_ref().unwrap();
        assert_eq!(gun.damage, 200);
        assert_eq!(gun.warhead, "V3WH");
        assert_eq!(gun.verses, vec![1000, 500]);
        assert_eq!(gun.ballistics.style, 1);
        // Speed 32 → min(256, floor(32*256/100)) = 81; no General Acceleration → 0.
        assert_eq!(gun.ballistics.speed_256, 81);
        assert_eq!(gun.ballistics.acceleration_q8, 0);
        assert_eq!(gun.ballistics.launch_ticks, 30);
        // 200 damage × 50% verse → 100 at armor slot 1 (sim applies millipercent).
        assert_eq!(gun.verses[1], 500);
    }

    #[test]
    fn three_families_and_pod_synthetic_profile() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "V3"), ("1", "BOAT"), ("2", "SUB")]),
            (
                "General",
                &[
                    ("V3RocketType", "Pod"),
                    ("V3RocketDamage", "200"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                    ("DMislType", "DMISL"),
                    ("DMislDamage", "150"),
                    ("DMislPauseFrames", "5"),
                    ("DMislTiltFrames", "5"),
                    ("CMislType", "CMISL"),
                    ("CMislDamage", "180"),
                    ("CMislPauseFrames", "8"),
                    ("CMislTiltFrames", "12"),
                ],
            ),
            (
                "CombatDamage",
                &[
                    ("V3Warhead", "V3WH"),
                    ("DMislWarhead", "DWH"),
                    ("CMislWarhead", "CWH"),
                ],
            ),
            (
                "V3WH",
                &[
                    ("Verses", "100%,50%"),
                    ("CellSpread", "1"),
                    ("PercentAtMax", "100%"),
                ],
            ),
            ("DWH", &[("Verses", "100%")]),
            ("CWH", &[("Verses", "75%")]),
            ("Pod", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            ("DMISL", &[("MissileSpawn", "yes"), ("Speed", "40")]),
            ("CMISL", &[("MissileSpawn", "YES"), ("Speed", "28")]),
            (
                "V3",
                &[
                    ("Primary", "V3Launch"),
                    ("Spawns", "Pod"),
                    ("SpawnsNumber", "2"),
                    ("SpawnRegenRate", "60"),
                ],
            ),
            (
                "BOAT",
                &[
                    ("Primary", "DLaunch"),
                    ("Spawns", "DMISL"),
                    ("SpawnRegenRate", "10"),
                ],
            ),
            ("SUB", &[("Primary", "CLaunch"), ("Spawns", "CMISL")]),
            (
                "V3Launch",
                &[
                    ("Damage", "1"),
                    ("Range", "20"),
                    ("MinimumRange", "3"),
                    ("ROF", "50"),
                    ("Warhead", "Placeholder"),
                    ("Burst", "2"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "DLaunch",
                &[
                    ("Damage", "9"),
                    ("Range", "12"),
                    ("ROF", "40"),
                    ("Warhead", "Placeholder"),
                    ("Burst", "4"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "CLaunch",
                &[
                    ("Damage", "9"),
                    ("Range", "15"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Burst", "1"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);

        let v3 = rules.get("V3").unwrap().primary.as_ref().unwrap();
        assert_eq!(v3.damage, 200);
        assert_eq!(v3.range_256, 20 * 256);
        assert_eq!(v3.ballistics.minimum_256, 3 * 256);
        assert_eq!(v3.targets, 1);
        assert_eq!(v3.ballistics.burst, 2);
        assert_eq!(v3.rof, 60);
        assert_eq!(v3.ballistics.style, 1);
        assert_eq!(v3.ballistics.speed_256, 81);
        assert_eq!(v3.ballistics.acceleration_q8, 0);
        assert_eq!(v3.ballistics.launch_ticks, 30);
        assert_eq!(v3.ballistics.spread_256, 256);
        assert_eq!(v3.warhead, "V3WH");
        assert_ne!(v3.damage, 1);
        // Dist 8 @ speed_256 81, no accel → travel 26 + launch 30 = 56 (sim).

        let boat = rules.get("BOAT").unwrap().primary.as_ref().unwrap();
        assert_eq!(boat.damage, 150);
        assert_eq!(boat.warhead, "DWH");
        assert_eq!(boat.ballistics.launch_ticks, 10);
        // Speed 40 → floor(40*256/100) = 102.
        assert_eq!(boat.ballistics.speed_256, 102);
        assert_eq!(boat.ballistics.acceleration_q8, 0);
        assert_eq!(boat.ballistics.burst, 1); // default SpawnsNumber=1
        assert_eq!(boat.rof, 40);

        let sub = rules.get("SUB").unwrap().primary.as_ref().unwrap();
        assert_eq!(sub.damage, 180);
        assert_eq!(sub.warhead, "CWH");
        assert_eq!(sub.verses, vec![750]);
        assert_eq!(sub.ballistics.launch_ticks, 20);
        // Speed 28 → floor(28*256/100) = 71.
        assert_eq!(sub.ballistics.speed_256, 71);
        assert_eq!(sub.ballistics.acceleration_q8, 0);
    }

    #[test]
    fn invalid_damage_and_non_missile_spawner() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "V3"), ("1", "CARRIER")]),
            (
                "General",
                &[
                    ("V3RocketType", "Pod"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                ],
            ),
            ("CombatDamage", &[("V3Warhead", "V3WH")]),
            ("V3WH", &[("Verses", "100%")]),
            ("Pod", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            ("V3", &[("Primary", "V3Launch"), ("Spawns", "Pod")]),
            (
                "V3Launch",
                &[
                    ("Damage", "99"),
                    ("Range", "20"),
                    ("ROF", "50"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
            (
                "CARRIER",
                &[
                    ("Primary", "AirGun"),
                    ("Spawns", "ORCA"),
                    ("SpawnsNumber", "3"),
                ],
            ),
            ("ORCA", &[("MissileSpawn", "no"), ("Speed", "14")]),
            (
                "AirGun",
                &[
                    ("Damage", "25"),
                    ("Range", "8"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("Burst", "3"),
                    ("Spawner", "yes"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let bad = rules.get("V3").unwrap().primary.as_ref().unwrap();
        assert_eq!(bad.damage, 0);
        assert_eq!(bad.warhead, "V3WH");
        assert_eq!(bad.ballistics.style, 1);
        assert_eq!(bad.ballistics.launch_ticks, 30);

        let air = rules.get("CARRIER").unwrap().primary.as_ref().unwrap();
        assert_eq!(air.damage, 25);
        assert_eq!(air.warhead, "SA");
        assert_eq!(air.ballistics.style, 0);
        assert_eq!(air.ballistics.launch_ticks, 0);
        assert_eq!(air.ballistics.burst, 3);
        assert_eq!(air.ballistics.speed_256, 0);
    }

    #[test]
    fn ordinary_weapons_keep_minimum_range_without_missile_fields() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "GI")]),
            ("GI", &[("Primary", "Carbine")]),
            (
                "Carbine",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("MinimumRange", "2"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                ],
            ),
            ("SA", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        let gi = rules.get("GI").unwrap().primary.as_ref().unwrap();
        assert_eq!(gi.damage, 25);
        assert_eq!(gi.ballistics.minimum_256, 2 * 256);
        assert_eq!(gi.ballistics.launch_ticks, 0);
        assert_eq!(gi.ballistics.style, 0);
        assert_eq!(gi.warhead, "SA");
        assert_eq!(gi.verses, vec![1000]);
        assert_eq!(gi.ballistics.burst, 0);
    }

    #[test]
    fn burst_limited_by_spawns_number() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "HUGE")]),
            (
                "General",
                &[
                    ("V3RocketType", "Pod"),
                    ("V3RocketDamage", "50"),
                    ("V3RocketPauseFrames", "1"),
                    ("V3RocketTiltFrames", "1"),
                ],
            ),
            ("CombatDamage", &[("V3Warhead", "V3WH")]),
            ("V3WH", &[("Verses", "100%")]),
            ("Pod", &[("MissileSpawn", "yes"), ("Speed", "16")]),
            (
                "HUGE",
                &[
                    ("Primary", "BigBurst"),
                    ("Spawns", "Pod"),
                    ("SpawnsNumber", "99"),
                ],
            ),
            (
                "BigBurst",
                &[
                    ("Damage", "1"),
                    ("Range", "10"),
                    ("ROF", "10"),
                    ("Warhead", "Placeholder"),
                    ("Burst", "99"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);
        let w = rules.get("HUGE").unwrap().primary.as_ref().unwrap();
        assert_eq!(w.ballistics.burst, 99);
        assert_eq!(w.damage, 50);
    }

    #[test]
    fn missile_spawn_unmatched_general_type_forbids_damage() {
        // MissileSpawn=yes but Spawns name matches no V3/D/C General Type → damage 0,
        // never fall back to launcher placeholder (would be instant hits).
        let ini = sections(&[
            ("VehicleTypes", &[("0", "ORPHAN")]),
            (
                "General",
                &[
                    ("V3RocketType", "Pod"),
                    ("V3RocketDamage", "200"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                ],
            ),
            ("CombatDamage", &[("V3Warhead", "V3WH")]),
            ("V3WH", &[("Verses", "100%")]),
            ("STRAY", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            (
                "ORPHAN",
                &[
                    ("Primary", "OrphanGun"),
                    ("Spawns", "STRAY"),
                    ("SpawnsNumber", "1"),
                ],
            ),
            (
                "OrphanGun",
                &[
                    ("Damage", "77"),
                    ("Range", "10"),
                    ("MinimumRange", "2"),
                    ("ROF", "40"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);
        let gun = rules.get("ORPHAN").unwrap().primary.as_ref().unwrap();
        assert_eq!(gun.damage, 0);
        assert_ne!(gun.damage, 77);
        // Unmatched: no family overlay — keep pre-overlay warhead / style from parse.
        assert_eq!(gun.warhead, "Placeholder");
        assert_eq!(gun.ballistics.style, 0);
        assert_eq!(gun.ballistics.minimum_256, 2 * 256);
        assert_eq!(gun.ballistics.launch_ticks, 0);
        assert_eq!(gun.ballistics.speed_256, 0);
    }

    #[test]
    fn general_acceleration_rounds_to_q8_including_fractional() {
        // Acceleration=1 → round(256)=256; 0.4 → round(102.4)=102; missing → 0.
        let ini = sections(&[
            ("VehicleTypes", &[("0", "A"), ("1", "B"), ("2", "C")]),
            (
                "General",
                &[
                    ("V3RocketType", "PodA"),
                    ("V3RocketDamage", "200"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                    ("V3RocketAcceleration", "1"),
                    ("DMislType", "PodB"),
                    ("DMislDamage", "150"),
                    ("DMislPauseFrames", "5"),
                    ("DMislTiltFrames", "5"),
                    ("DMislAcceleration", "0.4"),
                    ("CMislType", "PodC"),
                    ("CMislDamage", "180"),
                    ("CMislPauseFrames", "8"),
                    ("CMislTiltFrames", "12"),
                ],
            ),
            (
                "CombatDamage",
                &[
                    ("V3Warhead", "V3WH"),
                    ("DMislWarhead", "DWH"),
                    ("CMislWarhead", "CWH"),
                ],
            ),
            ("V3WH", &[("Verses", "100%")]),
            ("DWH", &[("Verses", "100%")]),
            ("CWH", &[("Verses", "100%")]),
            ("PodA", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            ("PodB", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            ("PodC", &[("MissileSpawn", "yes"), ("Speed", "32")]),
            ("A", &[("Primary", "GunA"), ("Spawns", "PodA")]),
            ("B", &[("Primary", "GunB"), ("Spawns", "PodB")]),
            ("C", &[("Primary", "GunC"), ("Spawns", "PodC")]),
            (
                "GunA",
                &[
                    ("Damage", "1"),
                    ("Range", "12"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "GunB",
                &[
                    ("Damage", "1"),
                    ("Range", "12"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "GunC",
                &[
                    ("Damage", "1"),
                    ("Range", "12"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);
        let a = rules.get("A").unwrap().primary.as_ref().unwrap();
        assert_eq!(a.ballistics.speed_256, 81);
        assert_eq!(a.ballistics.acceleration_q8, 256);
        let b = rules.get("B").unwrap().primary.as_ref().unwrap();
        assert_eq!(b.ballistics.speed_256, 81);
        assert_eq!(b.ballistics.acceleration_q8, 102);
        let c = rules.get("C").unwrap().primary.as_ref().unwrap();
        assert_eq!(c.ballistics.speed_256, 81);
        assert_eq!(c.ballistics.acceleration_q8, 0);
    }

    #[test]
    fn missile_spawn_illegal_or_nonpositive_speed_forbids_damage() {
        // Matched family but Speed missing / non-positive / junk → damage 0 (no instant hit).
        let ini = sections(&[
            ("VehicleTypes", &[("0", "A"), ("1", "B"), ("2", "C")]),
            (
                "General",
                &[
                    ("V3RocketType", "PodA"),
                    ("V3RocketDamage", "200"),
                    ("V3RocketPauseFrames", "20"),
                    ("V3RocketTiltFrames", "10"),
                    ("DMislType", "PodB"),
                    ("DMislDamage", "150"),
                    ("DMislPauseFrames", "5"),
                    ("DMislTiltFrames", "5"),
                    ("CMislType", "PodC"),
                    ("CMislDamage", "180"),
                    ("CMislPauseFrames", "8"),
                    ("CMislTiltFrames", "12"),
                ],
            ),
            (
                "CombatDamage",
                &[
                    ("V3Warhead", "V3WH"),
                    ("DMislWarhead", "DWH"),
                    ("CMislWarhead", "CWH"),
                ],
            ),
            ("V3WH", &[("Verses", "100%")]),
            ("DWH", &[("Verses", "100%")]),
            ("CWH", &[("Verses", "100%")]),
            ("PodA", &[("MissileSpawn", "yes"), ("Speed", "0")]),
            ("PodB", &[("MissileSpawn", "yes"), ("Speed", "-4")]),
            ("PodC", &[("MissileSpawn", "yes")]), // missing Speed
            ("A", &[("Primary", "GunA"), ("Spawns", "PodA")]),
            ("B", &[("Primary", "GunB"), ("Spawns", "PodB")]),
            ("C", &[("Primary", "GunC"), ("Spawns", "PodC")]),
            (
                "GunA",
                &[
                    ("Damage", "9"),
                    ("Range", "12"),
                    ("MinimumRange", "1"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "GunB",
                &[
                    ("Damage", "9"),
                    ("Range", "12"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            (
                "GunC",
                &[
                    ("Damage", "9"),
                    ("Range", "12"),
                    ("ROF", "30"),
                    ("Warhead", "Placeholder"),
                    ("Spawner", "yes"),
                ],
            ),
            ("Placeholder", &[("Verses", "1%")]),
        ]);
        let rules = Rules::new(&ini);

        let a = rules.get("A").unwrap().primary.as_ref().unwrap();
        assert_eq!(a.damage, 0);
        assert_eq!(a.warhead, "V3WH");
        assert_eq!(a.ballistics.style, 1);
        assert_eq!(a.ballistics.speed_256, 0);
        assert_eq!(a.ballistics.acceleration_q8, 0);
        assert_eq!(a.ballistics.launch_ticks, 30);
        assert_eq!(a.ballistics.minimum_256, 256);

        let b = rules.get("B").unwrap().primary.as_ref().unwrap();
        assert_eq!(b.damage, 0);
        assert_eq!(b.warhead, "DWH");
        assert_eq!(b.ballistics.speed_256, 0);
        assert_eq!(b.ballistics.acceleration_q8, 0);

        let c = rules.get("C").unwrap().primary.as_ref().unwrap();
        assert_eq!(c.damage, 0);
        assert_eq!(c.warhead, "CWH");
        assert_eq!(c.ballistics.speed_256, 0);
        assert_eq!(c.ballistics.acceleration_q8, 0);
    }
}
