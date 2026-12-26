//! Carrier wing overlays: Spawner → Spawned (non-MissileSpawn) aircraft.
//! MissileSpawn launchers stay in [`super::missiles`]; ordinary non-Spawned
//! Spawner examples keep their placeholder damage.

use super::{
    SectionIndex, Weapon, WingRules, clamp_name, eq_key, parse_bool, parse_u16_clamped,
    resolve_weapon,
};

/// Primary weapon is a wing launcher (matches sim `WING_PRIMARY`).
pub const WING_PRIMARY: u8 = 1;
/// Secondary weapon is a wing launcher (matches sim `WING_SECONDARY`).
pub const WING_SECONDARY: u8 = 2;

/// Host `Spawns` names a configured Spawned=yes craft that is not MissileSpawn
/// and does not itself Spawns another techno (no recursive wing chains).
fn is_valid_wing_aircraft(lookup: &SectionIndex<'_>, spawn_id: &str) -> bool {
    if spawn_id.is_empty() || eq_key(spawn_id, "none") {
        return false;
    }
    if lookup.get(spawn_id).is_none() {
        return false;
    }
    if !parse_bool(lookup.value(spawn_id, "Spawned").unwrap_or(""), false) {
        return false;
    }
    if parse_bool(lookup.value(spawn_id, "MissileSpawn").unwrap_or(""), false) {
        return false;
    }
    // Mutual / chained Spawns are rejected — do not recurse into another techno.
    let nested = lookup.value(spawn_id, "Spawns").unwrap_or("").trim();
    if !nested.is_empty() && !eq_key(nested, "none") {
        return false;
    }
    let primary = lookup.value(spawn_id, "Primary").unwrap_or("").trim();
    if primary.is_empty() || eq_key(primary, "none") {
        return false;
    }
    // Payload must resolve without host overlays (no recursive Spawns parse).
    resolve_weapon(lookup, primary, &[0u8; 7], None).is_some()
}

/// Spawned=yes section that is not a MissileSpawn (may still lack a valid Primary).
fn is_marked_spawned_non_missile(lookup: &SectionIndex<'_>, spawn_id: &str) -> bool {
    if spawn_id.is_empty() || eq_key(spawn_id, "none") {
        return false;
    }
    if lookup.get(spawn_id).is_none() {
        return false;
    }
    parse_bool(lookup.value(spawn_id, "Spawned").unwrap_or(""), false)
        && !parse_bool(lookup.value(spawn_id, "MissileSpawn").unwrap_or(""), false)
}

fn berth_count(lookup: &SectionIndex<'_>, host: &str) -> u16 {
    lookup
        .value(host, "SpawnsNumber")
        .and_then(parse_u16_clamped)
        .unwrap_or_default()
}

fn spawner_weapon(lookup: &SectionIndex<'_>, weapon_name: &str) -> bool {
    let name = weapon_name.trim();
    if name.is_empty() || eq_key(name, "none") {
        return false;
    }
    parse_bool(lookup.value(name, "Spawner").unwrap_or(""), false)
}

/// After missile overlay: wing Spawner copies aircraft Primary damage/verses/targets
/// (keeps launcher ROF + Range). Marked Spawned non-missile without valid payload
/// zeroes damage. Non-Spawned Spawner examples are left unchanged.
pub(super) fn overlay_wing_launcher(
    lookup: &SectionIndex<'_>,
    host: &str,
    weapon_name: &str,
    weapon: &mut Weapon,
) {
    if !spawner_weapon(lookup, weapon_name) {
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
    // MissileSpawn path already owned by missiles::overlay_spawned_missile.
    if parse_bool(lookup.value(&spawn_id, "MissileSpawn").unwrap_or(""), false) {
        return;
    }
    if is_valid_wing_aircraft(lookup, &spawn_id) {
        // A disabled hangar cannot lend the receiver a direct-fire weapon.
        if berth_count(lookup, host) == 0 {
            weapon.damage = 0;
            return;
        }
        let primary = lookup.value(&spawn_id, "Primary").unwrap_or("");
        let Some(payload) = resolve_weapon(lookup, primary, &[0u8; 7], None) else {
            weapon.damage = 0;
            return;
        };
        weapon.damage = payload.damage;
        weapon.verses = payload.verses;
        weapon.targets = payload.targets;
        weapon.warhead = payload.warhead;
        return;
    }
    // Identified Spawned non-missile launcher without a usable payload → no direct hit.
    if is_marked_spawned_non_missile(lookup, &spawn_id) {
        weapon.damage = 0;
    }
}

fn strike_team(
    lookup: &SectionIndex<'_>,
    host: &str,
    primary: bool,
    secondary: bool,
) -> Option<WingRules> {
    let field = |key| lookup.value(host, key).and_then(parse_u16_clamped);
    let count = field("AirstrikeTeam")?;
    let aircraft = clamp_name(lookup.value(host, "AirstrikeTeamType")?.trim());
    if count == 0 || !is_valid_wing_aircraft(lookup, &aircraft) {
        return None;
    }
    let flare = |slot| {
        lookup
            .value(host, slot)
            .and_then(|w| lookup.value(w.trim(), "Warhead"))
            .and_then(|wh| lookup.value(wh.trim(), "Airstrike"))
            .is_some_and(|v| parse_bool(v, false))
    };
    let slots = if primary && flare("Primary") {
        WING_PRIMARY
    } else if secondary && flare("Secondary") {
        if primary {
            WING_SECONDARY
        } else {
            WING_PRIMARY
        }
    } else {
        return None;
    };
    let reload = field("AirstrikeRechargeTime").unwrap_or_default();
    let elite = lookup
        .value(host, "EliteAirstrikeTeamType")
        .map(str::trim)
        .filter(|id| is_valid_wing_aircraft(lookup, id))
        .unwrap_or(&aircraft);
    Some(WingRules {
        strike: Some(super::StrikeTeam {
            elite_count: field("EliteAirstrikeTeam").unwrap_or(count),
            elite_aircraft: elite.to_owned(),
            elite_recharge: field("EliteAirstrikeRechargeTime").unwrap_or(reload),
        }),
        slots,
        count,
        aircraft,
        reload,
        ammo: 0,
        regen: 0,
        alternate: false,
    })
}

/// Build [`WingRules`] when at least one weapon_pair slot is a wing Spawner.
/// Slots follow promotion: lone secondary occupies the primary bit.
/// `count` from host `SpawnsNumber`; `ammo` from spawned aircraft `Ammo` (not host).
pub(super) fn parse_wing(
    lookup: &SectionIndex<'_>,
    section: &str,
    has_primary: bool,
    has_secondary: bool,
) -> Option<WingRules> {
    let spawns_raw = lookup.value(section, "Spawns").unwrap_or("").trim();
    if spawns_raw.is_empty() || eq_key(spawns_raw, "none") {
        return strike_team(lookup, section, has_primary, has_secondary);
    }
    let aircraft = clamp_name(spawns_raw);
    if !is_valid_wing_aircraft(lookup, &aircraft) {
        return None;
    }

    let primary_name = lookup.value(section, "Primary").unwrap_or("");
    let secondary_name = lookup.value(section, "Secondary").unwrap_or("");
    let primary_spawner = has_primary && spawner_weapon(lookup, primary_name);
    let secondary_spawner = has_secondary && spawner_weapon(lookup, secondary_name);

    // weapon_pair promotion: (Some(p), sec) or (None, Some(s)) → s becomes primary bit.
    let mut slots = 0u8;
    if has_primary {
        if primary_spawner {
            slots |= WING_PRIMARY;
        }
        if secondary_spawner {
            slots |= WING_SECONDARY;
        }
    } else if secondary_spawner {
        slots |= WING_PRIMARY;
    }
    if slots == 0 {
        return None;
    }

    // SpawnsNumber = hangar berths on the host; Ammo = bombs per craft (aircraft section).
    let count = berth_count(lookup, section);
    let ammo = parse_u16_clamped(lookup.value(&aircraft, "Ammo").unwrap_or(""))
        .unwrap_or(1)
        .max(1);
    let reload =
        parse_u16_clamped(lookup.value(section, "SpawnReloadRate").unwrap_or("")).unwrap_or(0);
    let regen =
        parse_u16_clamped(lookup.value(section, "SpawnRegenRate").unwrap_or("")).unwrap_or(0);

    Some(WingRules {
        strike: None,
        alternate: parse_bool(lookup.value(section, "NoSpawnAlt").unwrap_or(""), false),
        slots,
        aircraft,
        count,
        ammo,
        reload,
        regen,
    })
}

/// Spawned=yes non-missile craft drop Secondary so collision guns never auto-fire.
pub(super) fn strip_spawned_secondary(lookup: &SectionIndex<'_>, section: &str) -> bool {
    parse_bool(lookup.value(section, "Spawned").unwrap_or(""), false)
        && !parse_bool(lookup.value(section, "MissileSpawn").unwrap_or(""), false)
}

/// Effective flight altitude: per-techno `FlightLevel` when > 0, else General.FlightLevel.
pub fn effective_flight_level(techno_flight: u16, general_flight: u16) -> u16 {
    if techno_flight > 0 {
        techno_flight
    } else {
        general_flight
    }
}

/// True when `type_id` appears in General.PadAircraft (helipad-bound craft list).
pub fn is_pad_aircraft(pad_aircraft: &[String], type_id: &str) -> bool {
    let trimmed = type_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    pad_aircraft.iter().any(|name| eq_key(name, trimmed))
}

#[cfg(test)]
mod tests {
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
}
