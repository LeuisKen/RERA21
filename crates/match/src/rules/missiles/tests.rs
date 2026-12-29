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
                ("CMislAcceleration", "0.4"),
            ],
        ),
        ("CombatDamage", &[("CMislWarhead", "Blast")]),
        ("Blast", &[("Verses", "100%"), ("Wall", "yes")]),
        ("Guide", &[("Wood", "yes")]),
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
                ("Warhead", "Guide"),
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
    assert_eq!(battery.ballistics.launcher_wall, Some((false, true)));
    assert!(battery.ballistics.wall && !battery.ballistics.wood);
    let rocket = battery.ballistics.rocket.unwrap();
    assert_eq!(
        (
            battery.ballistics.acceleration_q8,
            rocket.acceleration_fraction
        ),
        (102, 400)
    );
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
