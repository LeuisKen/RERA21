use super::super::{Rules, Sections};
use super::{WING_PRIMARY, WING_SECONDARY};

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
fn airstrike_flare_calls_the_declared_team_without_replacing_the_primary_gun() {
    let mut sections = sections(&[
        ("InfantryTypes", &[("0", "Scout")]),
        ("AircraftTypes", &[("0", "Fighter")]),
        (
            "Scout",
            &[
                ("Primary", "Gun"),
                ("Secondary", "Spot"),
                ("AirstrikeTeam", "2"),
                ("AirstrikeTeamType", "Fighter"),
                ("EliteAirstrikeTeam", "4"),
                ("AirstrikeRechargeTime", "100"),
                ("EliteAirstrikeRechargeTime", "50"),
            ],
        ),
        ("Gun", &[("Damage", "20"), ("Range", "5"), ("ROF", "10")]),
        (
            "Spot",
            &[("Damage", "1"), ("Range", "10"), ("Warhead", "Marker")],
        ),
        ("Marker", &[("Airstrike", "yes")]),
        ("Fighter", &[("Spawned", "yes"), ("Primary", "Gun")]),
    ]);
    let r = Rules::new(&sections);
    let scout = r.get("Scout").unwrap();
    let wing = scout.wing.as_ref().unwrap();
    assert_eq!(
        (wing.slots, wing.count, wing.reload),
        (WING_SECONDARY, 2, 100)
    );
    assert_eq!(scout.primary.as_ref().unwrap().damage, 20);
    let e = wing.strike.as_ref().unwrap();
    assert_eq!((e.elite_count, e.elite_recharge), (4, 50));
    sections.remove("Marker");
    assert!(Rules::new(&sections).get("Scout").unwrap().wing.is_none());
}

#[test]
fn wing_carrier_copies_aircraft_primary_keeps_launcher_range_rof() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "CARRIER")]),
        ("AircraftTypes", &[("0", "ORCA")]),
        (
            "CARRIER",
            &[
                ("Primary", "AirLaunch"),
                ("Spawns", "ORCA"),
                ("SpawnsNumber", "29"),
                // Host Ammo must not feed WingRules.ammo (aircraft Ammo does).
                ("Ammo", "7"),
                ("SpawnReloadRate", "50"),
                ("SpawnRegenRate", "100"),
            ],
        ),
        (
            "ORCA",
            &[
                ("Spawned", "yes"),
                ("MissileSpawn", "no"),
                ("Primary", "OrcaGun"),
                ("Secondary", "Crash"),
                ("Ammo", "301"),
                ("Strength", "200"),
                ("Speed", "14"),
            ],
        ),
        (
            "AirLaunch",
            &[
                ("Damage", "1"),
                ("Range", "8"),
                ("ROF", "30"),
                ("Warhead", "Dummy"),
                ("Spawner", "yes"),
                ("Projectile", "Invisible"),
            ],
        ),
        ("Invisible", &[("AA", "no"), ("AG", "no")]),
        ("Dummy", &[("Verses", "1%")]),
        (
            "OrcaGun",
            &[
                ("Damage", "40"),
                ("Range", "5"),
                ("ROF", "15"),
                ("Warhead", "HE"),
                ("Projectile", "Cannon"),
            ],
        ),
        ("Cannon", &[("AA", "no"), ("AG", "yes")]),
        ("HE", &[("Verses", "100%,50%")]),
        (
            "Crash",
            &[
                ("Damage", "200"),
                ("Range", "1"),
                ("ROF", "5"),
                ("Warhead", "HE"),
            ],
        ),
    ]);
    let rules = Rules::new(&ini);
    let carrier = rules.get("CARRIER").unwrap();
    let wing = carrier.wing.as_ref().expect("wing rules");
    assert_eq!(wing.slots, WING_PRIMARY);
    assert_eq!(wing.aircraft, "ORCA");
    assert_eq!(wing.count, 29);
    assert!(!wing.alternate);
    assert_eq!(wing.ammo, 301);
    assert_eq!(wing.reload, 50);
    assert_eq!(wing.regen, 100);

    let gun = carrier.primary.as_ref().unwrap();
    assert_eq!(gun.damage, 40, "aircraft Primary damage");
    assert_eq!(gun.range_256, 8 * 256, "launcher Range kept");
    assert_eq!(gun.rof, 30, "launcher ROF kept");
    assert_eq!(gun.targets, 1, "aircraft AG targets for acquire");
    assert_eq!(gun.verses, vec![1000, 500]);
    assert_eq!(gun.warhead, "HE");

    let orca = rules.get("ORCA").unwrap();
    assert!(orca.secondary.is_none(), "Spawned craft drop Secondary");
    assert!(orca.wing.is_none());
}

#[test]
fn non_spawned_spawner_unchanged_and_missiles_untouched() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "CARRIER"), ("1", "V3")]),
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
        ("Pod", &[("MissileSpawn", "yes"), ("Speed", "32")]),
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
    ]);
    let rules = Rules::new(&ini);
    let air = rules.get("CARRIER").unwrap();
    assert!(air.wing.is_none(), "ORCA lacks Spawned=yes");
    let gun = air.primary.as_ref().unwrap();
    assert_eq!(gun.damage, 25);
    assert_eq!(gun.warhead, "SA");
    assert_eq!(gun.ballistics.burst, 3);

    let v3 = rules.get("V3").unwrap().primary.as_ref().unwrap();
    assert_eq!(v3.damage, 200);
    assert_eq!(v3.ballistics.style, 1);
    assert!(rules.get("V3").unwrap().wing.is_none());
}

#[test]
fn spawned_without_payload_zeroes_damage_rejects_missile_as_aircraft() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "BAD"), ("1", "MIS")]),
        ("AircraftTypes", &[("0", "HULL")]),
        (
            "BAD",
            &[
                ("Primary", "Bay"),
                ("Spawns", "HULL"),
                ("SpawnsNumber", "2"),
            ],
        ),
        (
            "HULL",
            &[
                ("Spawned", "yes"),
                ("MissileSpawn", "no"),
                // No Primary → invalid payload.
                ("Strength", "50"),
            ],
        ),
        (
            "Bay",
            &[
                ("Damage", "33"),
                ("Range", "6"),
                ("ROF", "20"),
                ("Warhead", "SA"),
                ("Spawner", "yes"),
            ],
        ),
        ("SA", &[("Verses", "100%")]),
        (
            "MIS",
            &[("Primary", "Bay"), ("Spawns", "Pod"), ("SpawnsNumber", "1")],
        ),
        (
            "Pod",
            &[("MissileSpawn", "yes"), ("Spawned", "yes"), ("Speed", "16")],
        ),
    ]);
    let rules = Rules::new(&ini);
    let bad = rules.get("BAD").unwrap();
    assert!(bad.wing.is_none());
    assert_eq!(bad.primary.as_ref().unwrap().damage, 0);

    // MissileSpawn must never become a wing aircraft (even with Spawned=yes).
    assert!(rules.get("MIS").unwrap().wing.is_none());
}

#[test]
fn secondary_only_promotes_to_primary_wing_bit() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "SHIP")]),
        ("AircraftTypes", &[("0", "JET")]),
        (
            "SHIP",
            &[
                ("Secondary", "Deck"),
                ("NoSpawnAlt", "yes"),
                ("Spawns", "JET"),
                ("SpawnsNumber", "1"),
                ("Ammo", "1"),
            ],
        ),
        (
            "JET",
            &[
                ("Spawned", "yes"),
                ("Primary", "JetGun"),
                ("Strength", "100"),
            ],
        ),
        (
            "Deck",
            &[
                ("Damage", "1"),
                ("Range", "7"),
                ("ROF", "40"),
                ("Warhead", "SA"),
                ("Spawner", "yes"),
            ],
        ),
        (
            "JetGun",
            &[
                ("Damage", "18"),
                ("Range", "4"),
                ("ROF", "10"),
                ("Warhead", "SA"),
                ("Projectile", "Bullet"),
            ],
        ),
        ("Bullet", &[("AG", "yes")]),
        ("SA", &[("Verses", "100%")]),
    ]);
    let rules = Rules::new(&ini);
    let ship = rules.get("SHIP").unwrap();
    let wing = ship.wing.as_ref().unwrap();
    assert_eq!(
        wing.slots, WING_PRIMARY,
        "promoted secondary uses primary bit"
    );
    assert_eq!(wing.slots & WING_SECONDARY, 0);
    assert!(wing.alternate);
    assert!(ship.primary.is_none());
    assert_eq!(ship.secondary.as_ref().unwrap().damage, 18);
}

#[test]
fn missing_and_empty_hangars_cannot_deal_the_aircraft_damage() {
    for capacity in [None, Some("0"), Some("-1")] {
        let mut host = vec![("Primary", "Launch"), ("Spawns", "Plane")];
        if let Some(value) = capacity {
            host.push(("SpawnsNumber", value));
        }
        let ini = sections(&[
            ("VehicleTypes", &[("0", "Host")]),
            ("AircraftTypes", &[("0", "Plane")]),
            ("Host", &host),
            ("Plane", &[("Spawned", "yes"), ("Primary", "Payload")]),
            (
                "Launch",
                &[("Damage", "1"), ("Range", "8"), ("Spawner", "yes")],
            ),
            ("Payload", &[("Damage", "20"), ("Range", "2")]),
        ]);
        let rules = Rules::new(&ini);
        let host = rules.get("Host").unwrap();
        assert_eq!(host.wing.as_ref().unwrap().count, 0);
        assert_eq!(host.primary.as_ref().unwrap().damage, 0);
    }
}

#[test]
fn recursive_spawns_rejected() {
    let ini = sections(&[
        ("VehicleTypes", &[("0", "A"), ("1", "B")]),
        (
            "A",
            &[
                ("Spawned", "yes"),
                ("Primary", "Gun"),
                ("Spawns", "B"),
                ("Strength", "10"),
            ],
        ),
        (
            "B",
            &[
                ("Spawned", "yes"),
                ("Primary", "Gun"),
                ("Spawns", "A"),
                ("Strength", "10"),
            ],
        ),
        (
            "Gun",
            &[
                ("Damage", "5"),
                ("Range", "3"),
                ("ROF", "10"),
                ("Warhead", "SA"),
                ("Spawner", "yes"),
            ],
        ),
        ("SA", &[("Verses", "100%")]),
    ]);
    let rules = Rules::new(&ini);
    assert!(rules.get("A").unwrap().wing.is_none());
    assert!(rules.get("B").unwrap().wing.is_none());
}
