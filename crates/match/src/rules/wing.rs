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
mod tests;
