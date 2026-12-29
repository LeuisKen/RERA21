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

/// Keep the rounded Q8 value for time estimates and its signed remainder
/// for the powered trajectory. A decimal thrust of 0.4 must reach 2 on
/// the fifth motor visit, before displacement is truncated to whole leptons.
fn family_acceleration(lookup: &SectionIndex<'_>, family: Family) -> (u16, i16) {
    let value = lookup
        .value("General", family.acceleration_key())
        .and_then(parse_number)
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(0.0);
    let scaled = (value * 256.0).min(f64::from(u16::MAX));
    let rounded = scaled.round();
    (rounded as u16, ((scaled - rounded) * 1000.0).round() as i16)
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
    let (acceleration, acceleration_fraction) = if speed_ok {
        family_acceleration(lookup, family)
    } else {
        (0, 0)
    };
    ballistics.acceleration_q8 = acceleration;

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
        let (immune_psionics, immune_psionic_weapons) = lookup.psychic_immunities(&spawn_id, false);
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
            immune_psionics,
            immune_psionic_weapons,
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
            acceleration_fraction,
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
mod tests;
