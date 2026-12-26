//! Weapon / warhead / projectile resolution and once-indexed warhead flags.
//! Ballistics and verses feed sim combat; flag tables expose mind-control,
//! temporal, wall, poison, and related gates without re-scanning INI.

use std::collections::BTreeMap;

use rera21_sim::battle::{Ballistics, ImpactTiming, InstantAim, Shot, ShotContact, WeaponSpec};

use super::{
    MAX_NAME, SectionIndex, Weapon, clamp_name, eq_key, missiles, normalize_key, parse_bool,
    parse_i32_floor, parse_millipercent, parse_number, parse_u16_clamped, parse_verses, wing,
};

const MAX_BURST_DELAYS: usize = 7;

/// Weapon-section flags beyond the compact [`Weapon`] combat payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeaponFlags {
    pub area_fire: bool,
    pub spawner: bool,
    pub omni_fire: bool,
    pub never_use: bool,
    pub fire_once: bool,
    pub suicide: bool,
    pub drain_weapon: bool,
    pub infinite_mind_control: bool,
    pub limbo_launch: bool,
    pub fire_in_transport: bool,
    pub decloak_to_fire: bool,
    pub cell_rangefinding: bool,
    /// `IsRadBeam` — fire tracer colour (independent of `RadLevel`).
    pub is_rad_beam: bool,
    /// Burst shots; 0/1 = single-shot path.
    pub burst: u8,
    /// MinimumRange cells as 256ths.
    pub minimum_256: u32,
}

/// Warhead combat / special flags resolved once per named warhead.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WarheadProfile {
    /// Infantry death sequence selected by the killing warhead.
    pub infantry_death: u8,
    pub impact_anim: [u8; 16],
    pub name: String,
    pub verses: Vec<i32>,
    pub affects_allies: bool,
    pub mind_control: bool,
    pub temporal: bool,
    pub parasite: bool,
    pub poison: bool,
    pub radiation: bool,
    pub psychic_damage: bool,
    pub psychedelic: bool,
    pub wall: bool,
    pub wall_absolute_destroyer: bool,
    pub wood: bool,
    pub conventional: bool,
    pub sonic: bool,
    pub rocker: bool,
    pub culling: bool,
    pub makes_disguise: bool,
    pub bomb_disarm: bool,
    pub ivan_bomb: bool,
    pub electric_assault: bool,
    pub em_effect: bool,
    pub airstrike: bool,
    pub nuke_maker: bool,
    pub penetrates_bunker: bool,
    pub is_locomotor: bool,
    pub causes_delay_kill: bool,
    /// CellSpread in 1/256 cells.
    pub spread_256: u16,
    /// PercentAtMax as millipercent 0..=65535; default 1000.
    pub edge_1000: u16,
    pub percent_at_max_1000: u16,
    pub prone_damage_1000: u16,
    pub paralyzes: u16,
    pub delay_kill_frames: u16,
    /// DelayKillAtMax as millipercent; default 0.
    pub delay_kill_at_max_1000: u16,
}

/// Dense WeaponTypes-style row: damage + warhead key for action-42 detonation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WeaponOrdinal {
    damage: i32,
    /// Lowercased warhead id; empty when the weapon section has no Warhead.
    warhead: String,
}

#[derive(Debug)]
enum FlashSize {
    Off,
    ByDamage,
    Fixed(u8),
}

#[derive(Debug)]
struct ImpactArt {
    fragments: Option<String>,
    frames: Box<[[u8; 16]]>,
    flash: FlashSize,
    conventional: bool,
    demolition: bool,
    electromagnetic: bool,
}

impl ImpactArt {
    fn selector<T: Default>(&self) -> ImpactTiming<T> {
        ImpactTiming {
            conventional: self.conventional,
            demolition: self.demolition,
            electromagnetic: self.electromagnetic,
            ..ImpactTiming::default()
        }
    }

    fn read(lookup: &SectionIndex<'_>, id: &str) -> Self {
        let flash = if !parse_bool(lookup.value(id, "Bright").unwrap_or(""), false) {
            FlashSize::Off
        } else {
            match lookup.value(id, "CombatLightSize").and_then(parse_number) {
                Some(size) if size > 0.0 => FlashSize::Fixed(((size as f32).min(1.0) * 63.0) as u8),
                _ => FlashSize::ByDamage,
            }
        };
        Self {
            fragments: (lookup.value(id, "Verses").is_some()
                && ["MinDebris", "MaxDebris"].iter().any(|key| {
                    lookup
                        .value(id, key)
                        .and_then(parse_number)
                        .is_some_and(|v| v > 0.0)
                }))
            .then(|| id.to_owned()),
            frames: super::anim_stems(lookup.value(id, "AnimList").unwrap_or("")).collect(),
            flash,
            conventional: parse_bool(lookup.value(id, "Conventional").unwrap_or(""), false),
            demolition: eq_key(
                id,
                lookup
                    .value("CombatDamage", "C4Warhead")
                    .unwrap_or("")
                    .trim(),
            ),
            electromagnetic: parse_bool(lookup.value(id, "EMEffect").unwrap_or(""), false),
        }
    }
}

/// Pre-indexed warhead table filled while building [`super::Rules`].
#[derive(Debug, Default)]
pub struct WeaponIndex {
    pub(crate) lasers: Vec<rera21_sim::battle::LaserProfile>,
    pub(crate) payloads: Vec<rera21_sim::battle::WarheadEffects>,
    /// Lowercased warhead id → profile.
    warheads: BTreeMap<String, WarheadProfile>,
    /// Lowercased weapon id → flags (only entries that appear on indexed technos / lists).
    flags: BTreeMap<String, WeaponFlags>,
    /// Discovery-order ordinals (baseline `weaponTypes` Set insertion order).
    ordinals: Vec<WeaponOrdinal>,
    impact_art: Vec<ImpactArt>,
    muzzle_art: Vec<Box<[[u8; 16]]>>,
    splash: Box<[[u8; 16]]>,
    nullified: [u8; 16],
}

impl WeaponIndex {
    pub(crate) fn impact_debris(&self) -> impl Iterator<Item = (u32, &str)> {
        self.impact_art
            .iter()
            .enumerate()
            .filter_map(|(i, art)| Some((i as u32 + 1, art.fragments.as_deref()?)))
    }

    pub(crate) fn impact_debris_name(&self, id: u32) -> Option<&str> {
        self.impact_art
            .get(id.checked_sub(1)? as usize)?
            .fragments
            .as_deref()
    }

    pub(crate) fn water_impact_count(&self) -> usize {
        self.splash.len()
    }

    /// Scan Warheads list plus every Primary/Secondary/Occupy/Death weapon name seen on technos.
    pub(super) fn build(lookup: &SectionIndex<'_>) -> Self {
        let muzzle = |entry: &str| {
            if eq_key(entry.trim(), "none") || eq_key(entry.trim(), "null") {
                [0; 16]
            } else {
                super::parse_anim_list_first(entry)
            }
        };
        let mut index = Self {
            lasers: laser_table(lookup),
            impact_art: lookup
                .impact_ids
                .keys()
                .map(|id| ImpactArt::read(lookup, id))
                .collect(),
            muzzle_art: lookup
                .muzzle_ids
                .keys()
                .map(|id| {
                    let names = lookup.value(id, "Anim").unwrap_or("");
                    names.split(',').map(muzzle).collect::<Box<[_]>>()
                })
                .chain(lookup.occupant_ids.keys().map(|id| {
                    let name = lookup
                        .value(id, "OccupantAnim")
                        .and_then(super::occupant_anim);
                    std::iter::once(name.map(super::parse_anim_list_first).unwrap_or_default())
                        .collect()
                }))
                .collect(),
            splash: super::anim_stems(lookup.value("CombatDamage", "SplashList").unwrap_or(""))
                .collect(),
            nullified: super::parse_anim_list_first(
                lookup
                    .value("AudioVisual", "WeaponNullifyAnim")
                    .or_else(|| lookup.value("General", "WeaponNullifyAnim"))
                    .unwrap_or(""),
            ),
            ..Self::default()
        };
        ingest_warhead_list(lookup, &mut index.warheads);
        ingest_weapon_flags_from_lists(lookup, &mut index);
        index.payloads = lookup
            .payload_ids
            .keys()
            .map(|name| {
                if let Some(profile) = index.warheads.get(name) {
                    crate::battle::warhead_effects(profile)
                } else {
                    crate::battle::warhead_effects(&parse_warhead(lookup, name))
                }
            })
            .collect();
        index
    }

    /// A missing direction has no animation. A named but unread animation
    /// still owns a logical visit, represented by a zero image lifetime.
    pub fn muzzle_timing(&self, mut lifetime: impl FnMut(&str) -> u32) -> Vec<Box<[Option<u32>]>> {
        let mut seen = BTreeMap::new();
        self.muzzle_art
            .iter()
            .map(|list| {
                list.iter()
                    .map(|stem| {
                        let mut key = *stem;
                        key.make_ascii_lowercase();
                        *seen.entry(key).or_insert_with(|| {
                            let name = std::str::from_utf8(stem)
                                .unwrap_or("")
                                .trim_end_matches('\0');
                            (!name.is_empty()).then(|| lifetime(name))
                        })
                    })
                    .collect()
            })
            .collect()
    }

    /// Profile IDs start at one. Keep duplicate and unavailable animation entries
    /// in their original damage bands, but only read each asset once per scenario.
    pub fn impact_timing<T: Default + Copy>(
        &self,
        mut lifetime: impl FnMut(&str) -> T,
    ) -> Vec<ImpactTiming<T>> {
        let mut seen = BTreeMap::new();
        let mut ticks = |stem: &[u8; 16]| {
            let mut key = *stem;
            key.make_ascii_lowercase();
            *seen.entry(key).or_insert_with(|| {
                std::str::from_utf8(stem)
                    .ok()
                    .map(|name| name.trim_end_matches('\0'))
                    .filter(|name| !name.is_empty())
                    .map_or_else(T::default, &mut lifetime)
            })
        };
        self.impact_art
            .iter()
            .map(|art| {
                let mut timing = art.selector::<T>();
                timing.land = art.frames.iter().map(&mut ticks).collect();
                if timing.conventional {
                    timing.water = self.splash.iter().map(&mut ticks).collect();
                }
                timing
            })
            .collect()
    }

    /// Resolve once per reported event. A shot in flight can outlive its weapon or its owner.
    pub(crate) fn shot_art(&self, shot: &Shot) -> ([u8; 16], Option<u8>) {
        let effect = shot.effect;
        if effect.contact == ShotContact::Nullified
            && (self.nullified[0] != 0 || effect.profile != 0)
        {
            return (self.nullified, None);
        }
        let Some(art) = effect
            .profile
            .checked_sub(1)
            .and_then(|i| self.impact_art.get(i as usize))
        else {
            return (shot.anim, None);
        };
        let damage = effect.damage.max(0) as usize;
        let flash = match &art.flash {
            _ if effect.contact.is_launch() => None,
            FlashSize::Off => None,
            FlashSize::ByDamage => Some((damage / 4).clamp(21, 63) as u8),
            FlashSize::Fixed(size) => (*size != 0).then_some(*size),
        };
        let water = art.conventional && effect.contact == ShotContact::Water;
        let frames = if water { &self.splash } else { &art.frames };
        let anim = art
            .selector::<u32>()
            .index(shot, frames.len())
            .map_or([0; 16], |i| frames[i]);
        (anim, flash)
    }

    /// Case-insensitive warhead lookup.
    pub fn warhead(&self, name: &str) -> Option<&WarheadProfile> {
        map_get(&self.warheads, name)
    }

    /// Case-insensitive weapon-flag lookup.
    pub fn flags(&self, name: &str) -> Option<&WeaponFlags> {
        map_get(&self.flags, name)
    }

    /// Stable iteration over indexed warheads (sorted by lowercased id).
    pub fn warheads(&self) -> impl Iterator<Item = &WarheadProfile> {
        self.warheads.values()
    }

    /// WeaponTypes ordinal → `(damage, warhead profile)`.
    /// Unknown id or missing warhead section → `None`.
    pub fn by_ordinal(&self, ordinal: i32) -> Option<(i32, &WarheadProfile)> {
        if ordinal < 0 {
            return None;
        }
        let row = self.ordinals.get(ordinal as usize)?;
        if row.warhead.is_empty() {
            return None;
        }
        let wh = self.warheads.get(&row.warhead)?;
        Some((row.damage, wh))
    }
}

fn map_get<'a, V>(map: &'a BTreeMap<String, V>, name: &str) -> Option<&'a V> {
    let mut buf = [0u8; MAX_NAME];
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME {
        return None;
    }
    let mut len = 0usize;
    for b in trimmed.bytes() {
        buf[len] = b.to_ascii_lowercase();
        len += 1;
    }
    map.get(std::str::from_utf8(&buf[..len]).ok()?)
}

fn ingest_warhead_list(lookup: &SectionIndex<'_>, out: &mut BTreeMap<String, WarheadProfile>) {
    let Some(list) = lookup.get("Warheads") else {
        return;
    };
    for (_idx, name) in list {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_NAME {
            continue;
        }
        let id = clamp_name(trimmed);
        if id.is_empty() {
            continue;
        }
        let key = normalize_key(&id);
        if out.contains_key(&key) {
            continue;
        }
        out.insert(key, parse_warhead(lookup, &id));
    }
}

fn ingest_weapon_flags_from_lists(lookup: &SectionIndex<'_>, index: &mut WeaponIndex) {
    // Baseline Rules.buildWeaponsList insertion order:
    // DropPodWeapon → SuperWeaponTypes.WeaponType → NukePayload →
    // Building / Aircraft / Vehicle / Infantry weapon slots.
    record_weapon(
        lookup,
        index,
        lookup.value("General", "DropPodWeapon").unwrap_or(""),
    );
    if let Some(list) = lookup.get("SuperWeaponTypes") {
        for (_idx, sw_name) in list {
            let section = sw_name.trim();
            if section.is_empty() {
                continue;
            }
            record_weapon(
                lookup,
                index,
                lookup.value(section, "WeaponType").unwrap_or(""),
            );
        }
    }
    record_weapon(lookup, index, "NukePayload");
    const LISTS: [&str; 4] = [
        "BuildingTypes",
        "AircraftTypes",
        "VehicleTypes",
        "InfantryTypes",
    ];
    const KEYS: [&str; 7] = [
        "DeathWeapon",
        "Primary",
        "Secondary",
        "ElitePrimary",
        "EliteSecondary",
        "OccupyWeapon",
        "EliteOccupyWeapon",
    ];
    for list_name in LISTS {
        let Some(list) = lookup.get(list_name) else {
            continue;
        };
        for (_idx, type_name) in list {
            let section = type_name.trim();
            if section.is_empty() {
                continue;
            }
            for key in KEYS {
                let raw = lookup.value(section, key).unwrap_or("").trim();
                record_weapon(lookup, index, raw);
            }
            // Gattling / multi Weapon1..N (WeaponCount or up to 16).
            let count = parse_number(lookup.value(section, "WeaponCount").unwrap_or(""))
                .map(|n| n.trunc() as i64)
                .unwrap_or(0)
                .clamp(0, i64::from(u8::MAX) + 1) as u16;
            let stages = if count == 0 { 16 } else { count };
            for n in 1..=stages {
                let key = format!("Weapon{n}");
                let raw = lookup.value(section, &key).unwrap_or("").trim();
                record_weapon(lookup, index, raw);
                let elite_key = format!("EliteWeapon{n}");
                let elite_raw = lookup.value(section, &elite_key).unwrap_or("").trim();
                record_weapon(lookup, index, elite_raw);
            }
        }
    }
    // CombatDamage global death / crush / ivan warheads ensure flag rows exist.
    for key in ["DeathWeapon", "C4Warhead", "CrushWarhead", "IvanWarhead"] {
        let raw = lookup.value("CombatDamage", key).unwrap_or("").trim();
        if key.ends_with("Warhead") {
            ensure_warhead(lookup, &mut index.warheads, raw);
        } else {
            record_weapon(lookup, index, raw);
        }
    }
}

fn record_weapon(lookup: &SectionIndex<'_>, index: &mut WeaponIndex, raw: &str) {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return;
    }
    let id = clamp_name(name);
    if id.is_empty() {
        return;
    }
    let key = normalize_key(&id);
    if index.flags.contains_key(&key) {
        return;
    }
    let warhead = clamp_name(lookup.value(&id, "Warhead").unwrap_or("").trim());
    ensure_warhead(lookup, &mut index.warheads, &warhead);
    let damage = parse_i32_floor(lookup.value(&id, "Damage").unwrap_or("")).unwrap_or(0);
    let warhead_key = if warhead.is_empty() {
        String::new()
    } else {
        normalize_key(&warhead)
    };
    index.ordinals.push(WeaponOrdinal {
        damage,
        warhead: warhead_key,
    });
    index.flags.insert(key, parse_weapon_flags(lookup, &id));
}

fn ensure_warhead(
    lookup: &SectionIndex<'_>,
    out: &mut BTreeMap<String, WarheadProfile>,
    raw: &str,
) {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return;
    }
    let id = clamp_name(name);
    if id.is_empty() {
        return;
    }
    let key = normalize_key(&id);
    if out.contains_key(&key) {
        return;
    }
    out.insert(key, parse_warhead(lookup, &id));
}

fn parse_weapon_flags(lookup: &SectionIndex<'_>, weapon: &str) -> WeaponFlags {
    WeaponFlags {
        area_fire: parse_bool(lookup.value(weapon, "AreaFire").unwrap_or(""), false),
        spawner: parse_bool(lookup.value(weapon, "Spawner").unwrap_or(""), false),
        omni_fire: parse_bool(lookup.value(weapon, "OmniFire").unwrap_or(""), false),
        never_use: parse_bool(lookup.value(weapon, "NeverUse").unwrap_or(""), false),
        fire_once: parse_bool(lookup.value(weapon, "FireOnce").unwrap_or(""), false),
        suicide: parse_bool(lookup.value(weapon, "Suicide").unwrap_or(""), false),
        drain_weapon: parse_bool(lookup.value(weapon, "DrainWeapon").unwrap_or(""), false),
        infinite_mind_control: parse_bool(
            lookup.value(weapon, "InfiniteMindControl").unwrap_or(""),
            false,
        ),
        limbo_launch: parse_bool(lookup.value(weapon, "LimboLaunch").unwrap_or(""), false),
        fire_in_transport: parse_bool(
            lookup.value(weapon, "FireInTransport").unwrap_or("yes"),
            true,
        ),
        decloak_to_fire: parse_bool(lookup.value(weapon, "DecloakToFire").unwrap_or("yes"), true),
        cell_rangefinding: parse_bool(
            lookup.value(weapon, "CellRangefinding").unwrap_or(""),
            false,
        ),
        is_rad_beam: parse_bool(lookup.value(weapon, "IsRadBeam").unwrap_or(""), false),
        burst: parse_u8_range(lookup.value(weapon, "Burst").unwrap_or(""), 0, 0, u8::MAX),
        minimum_256: missiles::minimum_range_256(
            lookup.value(weapon, "MinimumRange").unwrap_or(""),
        ),
    }
}

pub(super) fn cell_spread_256(lookup: &SectionIndex<'_>, id: &str) -> u16 {
    let cells = lookup
        .value(id, "CellSpread")
        .and_then(parse_number)
        .unwrap_or(0.0);
    if cells.is_finite() && cells > 0.0 {
        (cells * 256.0).trunc() as u16
    } else {
        0
    }
}

fn parse_warhead(lookup: &SectionIndex<'_>, id: &str) -> WarheadProfile {
    let verses = parse_verses(lookup.value(id, "Verses").unwrap_or(""));
    let spread_256 = cell_spread_256(lookup, id);
    let edge_raw = lookup.value(id, "PercentAtMax").unwrap_or("").trim();
    let edge = if edge_raw.is_empty() {
        1000
    } else {
        parse_millipercent(edge_raw).unwrap_or(1000)
    };
    let edge_1000 = edge.clamp(0, i32::from(u16::MAX)) as u16;
    let prone = parse_millipercent(lookup.value(id, "ProneDamage").unwrap_or(""))
        .unwrap_or(1000)
        .clamp(0, i32::from(u16::MAX)) as u16;
    WarheadProfile {
        infantry_death: lookup
            .value(id, "InfDeath")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0),
        impact_anim: super::parse_anim_list_first(lookup.value(id, "AnimList").unwrap_or("")),
        name: id.to_string(),
        verses,
        affects_allies: parse_bool(lookup.value(id, "AffectsAllies").unwrap_or("yes"), true),
        mind_control: parse_bool(lookup.value(id, "MindControl").unwrap_or(""), false),
        temporal: parse_bool(lookup.value(id, "Temporal").unwrap_or(""), false),
        parasite: parse_bool(lookup.value(id, "Parasite").unwrap_or(""), false),
        poison: parse_bool(lookup.value(id, "Poison").unwrap_or(""), false),
        radiation: parse_bool(lookup.value(id, "Radiation").unwrap_or(""), false),
        psychedelic: parse_bool(lookup.value(id, "Psychedelic").unwrap_or(""), false),
        psychic_damage: parse_bool(lookup.value(id, "PsychicDamage").unwrap_or(""), false),
        wall: parse_bool(lookup.value(id, "Wall").unwrap_or(""), false),
        wall_absolute_destroyer: parse_bool(
            lookup.value(id, "WallAbsoluteDestroyer").unwrap_or(""),
            false,
        ),
        wood: parse_bool(lookup.value(id, "Wood").unwrap_or(""), false),
        conventional: parse_bool(lookup.value(id, "Conventional").unwrap_or(""), false),
        sonic: parse_bool(lookup.value(id, "Sonic").unwrap_or(""), false),
        rocker: parse_bool(lookup.value(id, "Rocker").unwrap_or(""), false),
        culling: parse_bool(lookup.value(id, "Culling").unwrap_or(""), false),
        makes_disguise: parse_bool(lookup.value(id, "MakesDisguise").unwrap_or(""), false),
        bomb_disarm: parse_bool(lookup.value(id, "BombDisarm").unwrap_or(""), false),
        ivan_bomb: parse_bool(lookup.value(id, "IvanBomb").unwrap_or(""), false),
        electric_assault: parse_bool(lookup.value(id, "ElectricAssault").unwrap_or(""), false),
        em_effect: parse_bool(lookup.value(id, "EMEffect").unwrap_or(""), false),
        airstrike: parse_bool(lookup.value(id, "Airstrike").unwrap_or(""), false),
        nuke_maker: parse_bool(lookup.value(id, "NukeMaker").unwrap_or(""), false),
        penetrates_bunker: parse_bool(lookup.value(id, "PenetratesBunker").unwrap_or(""), false),
        is_locomotor: parse_bool(lookup.value(id, "IsLocomotor").unwrap_or(""), false),
        causes_delay_kill: parse_bool(lookup.value(id, "CausesDelayKill").unwrap_or(""), false),
        spread_256,
        edge_1000,
        percent_at_max_1000: edge_1000,
        prone_damage_1000: prone,
        paralyzes: parse_u16_clamped(lookup.value(id, "Paralyzes").unwrap_or("")).unwrap_or(0),
        delay_kill_frames: parse_u16_clamped(lookup.value(id, "DelayKillFrames").unwrap_or(""))
            .unwrap_or(0),
        delay_kill_at_max_1000: parse_millipercent(lookup.value(id, "DelayKillAtMax").unwrap_or(""))
            .unwrap_or(0)
            .clamp(0, i32::from(u16::MAX)) as u16,
    }
}

/// Convert a resolved rules [`super::Weapon`] into sim [`WeaponSpec`] (verses pad to 11).
pub fn weapon_to_spec(weapon: &super::Weapon) -> WeaponSpec {
    let mut verses = [1000i32; 11];
    for (i, &v) in weapon.verses.iter().take(11).enumerate() {
        verses[i] = v;
    }
    WeaponSpec {
        targets: weapon.targets,
        range_256: weapon.range_256,
        damage: weapon.damage,
        rof: weapon.rof,
        verses,
    }
}

/// Zero-damage secondary placeholder used when an IFV mode has no Secondary slot.
pub fn empty_weapon_spec() -> WeaponSpec {
    WeaponSpec {
        targets: 0,
        range_256: 0,
        damage: 0,
        rof: 0,
        verses: [1000; 11],
    }
}

/// Pack primary (+ optional secondary) into a `configure_gunner` mode tuple.
pub fn gunner_mode_tuple(
    primary: &super::Weapon,
    secondary: Option<&super::Weapon>,
) -> (WeaponSpec, WeaponSpec, Ballistics, Ballistics) {
    let p = weapon_to_spec(primary);
    let pb = primary.ballistics;
    let (s, sb) = match secondary {
        Some(w) => (weapon_to_spec(w), w.ballistics),
        None => (empty_weapon_spec(), Ballistics::default()),
    };
    (p, s, pb, sb)
}

/// FireInTransport pair for rider bind: missing flags default to true (baseline WeaponRules).
pub fn fire_in_transport_pair(
    index: &WeaponIndex,
    primary_name: &str,
    secondary_name: &str,
) -> (bool, bool) {
    let primary = index
        .flags(primary_name)
        .map(|f| f.fire_in_transport)
        .unwrap_or(true);
    let secondary = if secondary_name.trim().is_empty() || eq_key(secondary_name, "none") {
        true
    } else {
        index
            .flags(secondary_name)
            .map(|f| f.fire_in_transport)
            .unwrap_or(true)
    };
    (primary, secondary)
}

/// ElitePrimary / EliteSecondary pair for promotion swap; falls back to rook when elite unset.
pub fn elite_weapon_pair(
    elite_primary: Option<&super::Weapon>,
    elite_secondary: Option<&super::Weapon>,
    rook_primary: Option<&super::Weapon>,
    rook_secondary: Option<&super::Weapon>,
) -> Option<(WeaponSpec, Option<WeaponSpec>, Ballistics, Ballistics)> {
    let primary = elite_primary.or(rook_primary)?;
    let secondary = elite_secondary.or(rook_secondary);
    let (p, s, mut pb, mut sb) = gunner_mode_tuple(primary, secondary);
    // The field of a promoted emitter still starts at the socket of the unit.
    for (gun, rook) in [(&mut pb, rook_primary), (&mut sb, rook_secondary)] {
        if gun.magnetic
            && let Some(rook) = rook
        {
            gun.mount = rook.ballistics.mount;
        }
    }
    Some((p, if secondary.is_some() { Some(s) } else { None }, pb, sb))
}

/// Select the rank-specific occupied weapon. An empty slot uses the
/// infantryman's own primary weapon at that rank.
pub fn crew_occupy_weapon_name(
    occupy: &str,
    elite_occupy: &str,
    primary: &str,
    elite_primary: &str,
    elite: bool,
) -> Option<String> {
    let pick = |raw: &str| -> Option<String> {
        let t = raw.trim();
        if t.is_empty() || eq_key(t, "none") {
            None
        } else {
            let id = clamp_name(t);
            if id.is_empty() { None } else { Some(id) }
        }
    };
    if elite {
        pick(elite_occupy)
            .or_else(|| pick(elite_primary))
            .or_else(|| pick(primary))
    } else {
        pick(occupy).or_else(|| pick(primary))
    }
}

/// Freeze both ranks of the current mount before a casualty can remove the source.
pub(super) fn death_payloads(
    lookup: &SectionIndex<'_>,
    index: &WeaponIndex,
    unit: &super::Techno,
    current: [Option<&str>; 2],
) -> [Option<rera21_sim::battle::CrashPayload>; 2] {
    let name = &unit.id;
    let modifier = lookup
        .value(name, "DeathWeaponDamageModifier")
        .and_then(parse_number)
        .unwrap_or(1.0) as f32;
    let resolve = |weapon: &str| resolve_weapon(lookup, weapon, &[0; MAX_BURST_DELAYS], None);
    let specific = lookup.value(name, "DeathWeapon").and_then(resolve);
    let [regular, elite] = current.map(|raw| raw.and_then(resolve));
    let default = lookup
        .value("CombatDamage", "DeathWeapon")
        .and_then(resolve);
    [false, true].map(|promoted| {
        let active = specific
            .as_ref()
            .or_else(|| elite.as_ref().filter(|_| promoted))
            .or(regular.as_ref());
        let weapon = active.or(default.as_ref())?;
        let damage = if active.is_some() {
            (f64::from(weapon.damage) * f64::from(modifier)) as i32
        } else {
            unit.strength / 2
        };
        let wh = index.warhead(&weapon.warhead)?;
        let travel = &weapon.ballistics;
        Some(rera21_sim::battle::CrashPayload {
            effects: crate::battle::warhead_effects(wh),
            radiation: weapon.radiation.map(|site| (site.level, site.radius_256)),
            inviso: travel.inviso,
            impact_id: travel.impact_id,
            anim: travel.anim,
            blast: rera21_sim::combat::debris::Blast {
                damage,
                verses: weapon_to_spec(weapon).verses,
                spread_256: travel.spread_256,
                edge_1000: travel.edge_1000,
                infantry_death: wh.infantry_death,
                affects_allies: travel.affects_allies,
                wall: travel.wall,
                wall_absolute: travel.wall_absolute,
                wood: wh.wood,
            },
        })
    })
}

/// Attached charges share one explosion, whoever planted them. The bomber's
/// weapon only arms the charge, so its own damage and warhead play no part.
pub(super) fn charge_payload(
    lookup: &SectionIndex<'_>,
    index: &WeaponIndex,
    combat: &super::general::CombatGlobals,
) -> Option<rera21_sim::battle::CrashPayload> {
    let wh = index.warhead(&combat.ivan_warhead)?;
    let mut verses = [1000; 11];
    for (out, &value) in verses.iter_mut().zip(&wh.verses) {
        *out = value;
    }
    Some(rera21_sim::battle::CrashPayload {
        effects: crate::battle::warhead_effects(wh),
        radiation: None,
        inviso: false,
        impact_id: super::map_get_normalized(&lookup.impact_ids, &combat.ivan_warhead)
            .copied()
            .unwrap_or_default(),
        anim: wh.impact_anim,
        blast: rera21_sim::combat::debris::Blast {
            damage: combat.ivan_damage,
            verses,
            spread_256: wh.spread_256,
            edge_1000: wh.edge_1000,
            infantry_death: wh.infantry_death,
            affects_allies: wh.affects_allies,
            wall: wh.wall,
            wall_absolute: wh.wall_absolute_destroyer,
            wood: wh.wood,
        },
    })
}

pub(crate) fn resolve_weapon(
    lookup: &SectionIndex<'_>,
    raw: &str,
    burst_delays: &[u8; MAX_BURST_DELAYS],
    host: Option<&str>,
) -> Option<Weapon> {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return None;
    }
    let name = clamp_name(name);
    let damage = parse_i32_floor(lookup.value(&name, "Damage").unwrap_or("")).unwrap_or(0);
    let range = parse_number(lookup.value(&name, "Range").unwrap_or("")).unwrap_or(0.0);
    let range_256 = if (range + 2.0).abs() < f64::EPSILON {
        i32::MAX
    } else {
        clamp_i32((range * 256.0).trunc() as i64)
    };
    let rof = parse_u16_clamped(lookup.value(&name, "ROF").unwrap_or("")).unwrap_or(0);
    let warhead = clamp_name(lookup.value(&name, "Warhead").unwrap_or("").trim());
    let verses = if warhead.is_empty() {
        Vec::new()
    } else {
        parse_verses(lookup.value(&warhead, "Verses").unwrap_or(""))
    };
    let targets = projectile_targets(lookup, &name);
    let guided = projectile_rot_nonzero(lookup, &name);
    let omni = parse_bool(lookup.value(&name, "OmniFire").unwrap_or(""), false);
    let mut ballistics = parse_ballistics(lookup, &name, &warhead, burst_delays);
    ballistics.minimum_256 =
        missiles::minimum_range_256(lookup.value(&name, "MinimumRange").unwrap_or(""));
    let mut weapon = Weapon {
        radiation: super::parse_rad_hit(lookup, &name),
        flak_scatter_256: flak_scatter(lookup, &name, &ballistics),
        damage,
        range_256,
        rof,
        warhead,
        verses,
        targets,
        ballistics,
        guided,
        omni,
    };
    if let Some(host) = host {
        missiles::overlay_spawned_missile(lookup, host, &name, &mut weapon);
        wing::overlay_wing_launcher(lookup, host, &name, &mut weapon);
        // An aircraft launcher can inherit a payload while retaining its own trajectory.
        let impact_id = super::map_get_normalized(&lookup.impact_ids, &weapon.warhead)
            .copied()
            .unwrap_or_default();
        if impact_id != weapon.ballistics.impact_id {
            weapon.ballistics.impact_id = impact_id;
            weapon.ballistics.anim = super::parse_anim_list_first(
                lookup.value(&weapon.warhead, "AnimList").unwrap_or(""),
            );
        }
    }
    // A carrier may have replaced the payload without changing the projectile.
    weapon.ballistics.payload_id = super::map_get_normalized(&lookup.payload_ids, &weapon.warhead)
        .copied()
        .unwrap_or_default();
    let flag = |key| parse_bool(lookup.value(&weapon.warhead, key).unwrap_or(""), false);
    weapon.ballistics.wall = flag("Wall");
    weapon.ballistics.wood = flag("Wood");
    weapon.ballistics.wall_absolute = flag("WallAbsoluteDestroyer");
    // A scanner contributes its range to a patrol but cannot fire at any layer.
    if parse_bool(lookup.value(&name, "NeverUse").unwrap_or(""), false) {
        weapon.targets = 0;
    }
    Some(weapon)
}

fn flak_scatter(lookup: &SectionIndex<'_>, weapon: &str, rules: &Ballistics) -> u32 {
    let projectile = lookup.value(weapon, "Projectile").unwrap_or("").trim();
    let enabled = |key| parse_bool(lookup.value(projectile, key).unwrap_or(""), false);
    if rules.turn != 0 || rules.laser_id != 0 || !enabled("FlakScatter") {
        return 0;
    }
    let scale = if enabled("Inviso") {
        2
    } else if rules.style == 1 && enabled("Inaccurate") {
        1
    } else {
        return 0;
    };
    let cells = lookup
        .value("CombatDamage", "BallisticScatter")
        .and_then(parse_number)
        .unwrap_or(1.0);
    ((cells * 256.0) as u32).saturating_mul(scale)
}

/// The split payload comes from the fragment weapon, not the firing slot.
fn laser_table(lookup: &SectionIndex<'_>) -> Vec<rera21_sim::battle::LaserProfile> {
    use rera21_sim::battle::{LaserProfile, LaserSplit};
    let mut rows: Vec<_> = lookup
        .laser_ids
        .keys()
        .map(|name| {
            let projectile = lookup.value(name, "Projectile").unwrap_or("").trim();
            let split = (|| {
                let count = lookup
                    .value(projectile, "ShrapnelCount")
                    .and_then(parse_u16_clamped)?;
                let child_name = lookup.value(projectile, "ShrapnelWeapon")?.trim();
                let weapon = resolve_weapon(lookup, child_name, &[0; MAX_BURST_DELAYS], None)?;
                let child = weapon.ballistics.laser_id;
                if child == 0 || count == 0 || weapon.range_256 <= 0 || weapon.damage <= 0 {
                    return None;
                }
                let projectile = lookup.value(child_name, "Projectile").unwrap_or("").trim();
                Some(LaserSplit {
                    count,
                    inviso: weapon.ballistics.inviso,
                    cluster: weapon.ballistics.cluster,
                    weapon: weapon_to_spec(&weapon),
                    child,
                    minimum_256: weapon.ballistics.minimum_256,
                    impact_id: weapon.ballistics.impact_id,
                    anim: weapon.ballistics.anim,
                    payload_id: weapon.ballistics.payload_id,
                    infantry_death: parse_warhead(lookup, &weapon.warhead).infantry_death,
                    subject_to_walls: parse_bool(
                        lookup.value(projectile, "SubjectToWalls").unwrap_or(""),
                        false,
                    ),
                })
            })();
            LaserProfile {
                color: super::general::parse_rgb_triplet(
                    lookup.value(name, "LaserInnerColor").unwrap_or(""),
                    [255, 0, 0],
                ),
                duration: lookup
                    .value(name, "LaserDuration")
                    .and_then(parse_u16_clamped)
                    .unwrap_or(0),
                house_color: parse_bool(lookup.value(name, "IsHouseColor").unwrap_or(""), false),
                split,
            }
        })
        .collect();
    // Malformed circular weapon references must never regenerate indefinitely.
    let mut visited = vec![0; rows.len()];
    for start in 0..rows.len() {
        let mut current = start;
        while let Some(split) = rows[current].split {
            visited[current] = start + 1;
            let next = split.child as usize - 1;
            if visited[next] == start + 1 {
                rows[current].split = None;
                break;
            }
            current = next;
        }
    }
    rows
}

pub(super) fn parse_mount_flh(raw: &str) -> Option<[i16; 3]> {
    let mut fields = raw.split(',').map(|n| n.trim().parse::<i16>().ok());
    let values = [fields.next()??, fields.next()??, fields.next()??];
    fields.next().is_none().then_some(values)
}

pub(super) fn mount(
    lookup: &SectionIndex<'_>,
    id: &str,
    secondary: bool,
    building: bool,
) -> rera21_sim::battle::GunMount {
    socket(
        lookup,
        id,
        if secondary {
            ["SecondaryFireFLH", "Weapon2FLH"]
        } else {
            ["PrimaryFireFLH", "Weapon1FLH"]
        },
        building,
    )
}

/// A numbered armament fires from its own socket. The promoted weapon shares
/// it unless the art names a separate one.
pub(super) fn numbered_mount(
    lookup: &SectionIndex<'_>,
    id: &str,
    number: usize,
    elite: bool,
) -> rera21_sim::battle::GunMount {
    let regular = format!("Weapon{number}FLH");
    let promoted = format!("EliteWeapon{number}FLH");
    socket(
        lookup,
        id,
        [if elite { &promoted } else { &regular }, &regular],
        false,
    )
}

fn socket(
    lookup: &SectionIndex<'_>,
    id: &str,
    [first, other]: [&str; 2],
    building: bool,
) -> rera21_sim::battle::GunMount {
    let number = |key| {
        lookup
            .value(id, key)
            .and_then(|s| s.trim().parse::<i16>().ok())
            .unwrap_or_default()
    };
    let flh = lookup
        .value(id, first)
        .or_else(|| lookup.value(id, other))
        .and_then(parse_mount_flh)
        .unwrap_or_default();
    rera21_sim::battle::GunMount {
        flh,
        pivot: number("TurretOffset"),
        hull_fixed: false,
        building,
        voxel: building && parse_bool(lookup.value(id, "TurretAnimIsVoxel").unwrap_or(""), false),
        turret_xy: [number("TurretAnimX"), number("TurretAnimY")],
    }
}

/// Projectile / warhead → [`Ballistics`].
pub(crate) fn parse_ballistics(
    lookup: &SectionIndex<'_>,
    weapon: &str,
    warhead: &str,
    burst_delays: &[u8; MAX_BURST_DELAYS],
) -> Ballistics {
    let mut ballistics = Ballistics::default();
    ballistics.omni_fire = parse_bool(lookup.value(weapon, "OmniFire").unwrap_or(""), false);
    ballistics.concealed_fire =
        !parse_bool(lookup.value(weapon, "RevealOnFire").unwrap_or("yes"), true);
    ballistics.silent_fire =
        !parse_bool(lookup.value(weapon, "DecloakToFire").unwrap_or("yes"), true);
    if parse_bool(lookup.value(weapon, "IsSonic").unwrap_or(""), false) {
        let ambient = lookup
            .value(weapon, "AmbientDamage")
            .and_then(parse_i32_floor);
        ballistics.sonic_damage = Some(ambient.unwrap_or_default());
    }
    ballistics.particle_stream = ["UseSparkParticles", "UseFireParticles", "IsRailgun"]
        .iter()
        .any(|key| parse_bool(lookup.value(weapon, key).unwrap_or(""), false));
    ballistics.designate = parse_bool(lookup.value(warhead, "Airstrike").unwrap_or(""), false);
    ballistics.disguise_flash_ticks = lookup
        .value(weapon, "DisguiseFakeBlinkTime")
        .and_then(parse_u16_clamped)
        .unwrap_or_default();
    ballistics.terrain_fire = parse_bool(lookup.value(weapon, "TerrainFire").unwrap_or(""), false);
    ballistics.sabotage_cursor =
        parse_bool(lookup.value(weapon, "SabotageCursor").unwrap_or(""), false);
    ballistics.cell_rangefinding = parse_bool(
        lookup.value(weapon, "CellRangefinding").unwrap_or(""),
        false,
    );
    ballistics.laser_id = super::map_get_normalized(&lookup.laser_ids, weapon)
        .copied()
        .unwrap_or_default();

    let proj = lookup.value(weapon, "Projectile").unwrap_or("").trim();
    if !proj.is_empty() && !eq_key(proj, "none") {
        let arcing = parse_bool(lookup.value(proj, "Arcing").unwrap_or(""), false);
        let inviso = parse_bool(lookup.value(proj, "Inviso").unwrap_or(""), false);
        ballistics.inviso = inviso;
        if !parse_bool(lookup.value(proj, "Airburst").unwrap_or(""), false)
            && !parse_bool(lookup.value(proj, "Splits").unwrap_or(""), false)
            && lookup.map.contains_key(&proj.to_ascii_lowercase())
        {
            ballistics.cluster = Some(
                lookup
                    .value(proj, "Cluster")
                    .and_then(|v| v.trim().parse::<i32>().ok())
                    .unwrap_or(1)
                    .max(0) as u32,
            );
        }
        let inaccurate = parse_bool(lookup.value(proj, "Inaccurate").unwrap_or(""), false);
        let enabled = |key| parse_bool(lookup.value(proj, key).unwrap_or(""), false);
        ballistics.subject_to_cliffs = enabled("SubjectToCliffs");
        ballistics.subject_to_walls = enabled("SubjectToWalls");
        if inviso && !arcing && ballistics.laser_id == 0 && (inaccurate || enabled("FlakScatter")) {
            let arm = lookup
                .value(proj, "Arm")
                .and_then(parse_u16_clamped)
                .unwrap_or_default();
            ballistics.instant = if inaccurate {
                InstantAim::Inaccurate
            } else if enabled("Ranged") && !enabled("Airburst") && arm == 0 {
                InstantAim::ArmedProximity
            } else {
                InstantAim::Proximity
            };
        }
        // A level round launched alongside a wave also integrates gravity,
        // even though the sprite and damage belong to the wave itself.
        let wave_round = ballistics.sonic_damage.is_some() && enabled("Level") && !inviso;
        if arcing || wave_round || ballistics.instant != InstantAim::Direct {
            ballistics.gravity = lookup
                .value("AudioVisual", "Gravity")
                .and_then(parse_u16_clamped)
                .unwrap_or(6);
            if enabled("Floater") {
                ballistics.gravity = ballistics.gravity.div_ceil(2);
            }
        }
        if arcing {
            ballistics.style = 1;
        } else {
            let rot = parse_number(lookup.value(proj, "ROT").unwrap_or("")).unwrap_or(0.0);
            let is_laser = parse_bool(lookup.value(weapon, "IsLaser").unwrap_or(""), false);
            let is_bolt = parse_bool(lookup.value(weapon, "IsElectricBolt").unwrap_or(""), false);
            if rot > 0.0 && !inviso && !is_laser && !is_bolt {
                ballistics.style = 2;
                ballistics.turn = rot.clamp(1.0, 255.0) as u8;
                ballistics.level = enabled("Level");
                ballistics.arm = lookup
                    .value(proj, "Arm")
                    .and_then(parse_u16_clamped)
                    .unwrap_or(0);
                let accel = lookup
                    .value(proj, "Acceleration")
                    .and_then(parse_number)
                    .unwrap_or(3.0);
                ballistics.acceleration_q8 = (accel * 256.0).clamp(0.0, f64::from(u16::MAX)) as u16;
                let speed =
                    parse_number(lookup.value(weapon, "Speed").unwrap_or("")).unwrap_or(0.0);
                let raw = (256.0 * speed / 100.0).trunc() as i64;
                ballistics.speed_256 = raw.clamp(1, 256) as u16;
            }
        }
    }

    if !warhead.is_empty() {
        ballistics.spread_256 = cell_spread_256(lookup, warhead);

        let edge_raw = lookup.value(warhead, "PercentAtMax").unwrap_or("").trim();
        let edge = if edge_raw.is_empty() {
            1000
        } else {
            parse_millipercent(edge_raw).unwrap_or(1000)
        };
        ballistics.edge_1000 = edge.clamp(0, i32::from(u16::MAX)) as u16;

        ballistics.affects_allies =
            parse_bool(lookup.value(warhead, "AffectsAllies").unwrap_or(""), true);
        ballistics.anim =
            super::parse_anim_list_first(lookup.value(warhead, "AnimList").unwrap_or(""));
        ballistics.impact_id = super::map_get_normalized(&lookup.impact_ids, warhead)
            .copied()
            .unwrap_or_default();
    }

    ballistics.suicide = parse_bool(lookup.value(weapon, "Suicide").unwrap_or(""), false);
    ballistics.burst = parse_u8_range(lookup.value(weapon, "Burst").unwrap_or(""), 0, 0, u8::MAX);
    ballistics.burst_delays = *burst_delays;
    ballistics.limbo_launch = parse_bool(lookup.value(weapon, "LimboLaunch").unwrap_or(""), false);
    if !ballistics.limbo_launch {
        ballistics.muzzle_id = super::map_get_normalized(&lookup.muzzle_ids, weapon)
            .copied()
            .unwrap_or_default();
    }

    // `MagnaBeamColor` has no reader: the field tints the picture below it.
    ballistics.magnetic = parse_bool(lookup.value(weapon, "IsMagBeam").unwrap_or(""), false);
    // IsRadBeam reads the weapon slot itself — not unit name, not RadLevel.
    if parse_bool(lookup.value(weapon, "IsRadBeam").unwrap_or(""), false) {
        let temporal = !warhead.is_empty()
            && parse_bool(lookup.value(warhead, "Temporal").unwrap_or(""), false);
        ballistics.beam = Some(if temporal {
            // ChronoBeamColor stays on its own key + default.
            super::general::parse_rgb_triplet(
                lookup.value("AudioVisual", "ChronoBeamColor").unwrap_or(""),
                DEFAULT_CHRONO_BEAM,
            )
        } else {
            super::general::parse_rad_color(lookup.value("Radiation", "RadColor").unwrap_or(""))
        });
    }

    ballistics
}

/// Classic `[AudioVisual] ChronoBeamColor` default when the key is missing / unparsable.
const DEFAULT_CHRONO_BEAM: [u8; 3] = [128, 200, 255];

/// Projectile AA defaults false, AG defaults true → targets 0/1/2/3.
pub(super) fn projectile_targets(lookup: &SectionIndex<'_>, weapon: &str) -> u8 {
    let proj = lookup.value(weapon, "Projectile").unwrap_or("").trim();
    let (aa, ag) = if proj.is_empty() || eq_key(proj, "none") {
        (false, true)
    } else {
        let aa = parse_bool(lookup.value(proj, "AA").unwrap_or(""), false);
        let ag = parse_bool(lookup.value(proj, "AG").unwrap_or(""), true);
        (aa, ag)
    };
    match (ag, aa) {
        (true, true) => 3,
        (true, false) => 1,
        (false, true) => 2,
        (false, false) => 0,
    }
}

/// True when the weapon's Projectile has a nonzero ROT (style is not consulted).
pub(super) fn projectile_rot_nonzero(lookup: &SectionIndex<'_>, weapon: &str) -> bool {
    let proj = lookup.value(weapon, "Projectile").unwrap_or("").trim();
    if proj.is_empty() || eq_key(proj, "none") {
        return false;
    }
    match parse_number(lookup.value(proj, "ROT").unwrap_or("")) {
        Some(rot) => rot != 0.0,
        None => false,
    }
}

fn parse_u8_range(raw: &str, default: u8, min: u8, max: u8) -> u8 {
    match parse_number(raw) {
        None => default,
        Some(n) => {
            let v = n.trunc() as i64;
            v.clamp(i64::from(min), i64::from(max)) as u8
        }
    }
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::super::{Rules, Sections};
    use super::WeaponIndex;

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
    fn wave_emission_does_not_depend_on_a_positive_ambient_damage_or_warhead_name() {
        for ambient in [None, Some("0"), Some("15")] {
            let mut weapon = vec![
                ("Damage", "4"),
                ("Range", "6"),
                ("IsSonic", "yes"),
                ("Projectile", "Flat"),
            ];
            if let Some(value) = ambient {
                weapon.push(("AmbientDamage", value));
            }
            let rows = sections(&[
                ("VehicleTypes", &[("0", "Boat")]),
                ("Boat", &[("Primary", "A"), ("Secondary", "B")]),
                ("A", &weapon),
                ("Flat", &[("Level", "yes")]),
                ("AudioVisual", &[("Gravity", "12")]),
                (
                    "B",
                    &[
                        ("Damage", "3"),
                        ("Range", "5"),
                        ("AmbientDamage", "10"),
                        ("Warhead", "W"),
                    ],
                ),
                ("W", &[("Sonic", "yes")]),
            ]);
            let rules = Rules::new(&rows);
            let unit = rules.get("Boat").unwrap();
            let primary = unit.primary.as_ref().unwrap().ballistics;
            assert_eq!(
                primary.sonic_damage,
                Some(if ambient == Some("15") { 15 } else { 0 })
            );
            assert_eq!(primary.gravity, 12);
            assert_eq!(
                unit.secondary.as_ref().unwrap().ballistics.sonic_damage,
                None
            );
        }
    }

    #[test]
    fn a_magnetic_beam_opens_a_field_and_has_no_color_of_its_own() {
        for (value, magnetic) in [(Some("yes"), true), (Some("no"), false), (None, false)] {
            let mut weapon = vec![("Damage", "1"), ("Range", "12")];
            weapon.extend(value.map(|v| ("IsMagBeam", v)));
            let rows = sections(&[
                ("VehicleTypes", &[("0", "Emitter")]),
                ("Emitter", &[("Primary", "Pull")]),
                ("Pull", &weapon),
                ("AudioVisual", &[("MagnaBeamColor", "1,2,3")]),
            ]);
            let rules = Rules::new(&rows);
            let unit = rules.get("Emitter").unwrap();
            let gun = unit.primary.as_ref().unwrap().ballistics;
            assert_eq!((gun.magnetic, gun.beam), (magnetic, None));
        }
    }

    #[test]
    fn a_promoted_magnetic_beam_keeps_the_socket_of_the_unit() {
        let weapon = [("Damage", "1"), ("Range", "12"), ("IsMagBeam", "yes")];
        let rows = sections(&[
            ("VehicleTypes", &[("0", "Emitter")]),
            (
                "Emitter",
                &[
                    ("Primary", "Pull"),
                    ("Secondary", "Shake"),
                    ("ElitePrimary", "ElitePull"),
                    ("PrimaryFireFLH", "85,0,130"),
                    ("TurretOffset", "-100"),
                ],
            ),
            ("Pull", &weapon),
            ("Shake", &weapon),
            ("ElitePull", &weapon),
        ]);
        let rules = Rules::new(&rows);
        let unit = rules.get("Emitter").unwrap();
        let abilities = rules.abilities(unit.index).unwrap();
        let (_, _, first, second) = abilities
            .elite_weapon_pack(unit.primary.as_ref(), unit.secondary.as_ref())
            .unwrap();
        assert!(first.magnetic && second.magnetic);
        assert_eq!((first.mount.flh, first.mount.pivot), ([85, 0, 130], -100));
        assert_eq!(
            second.mount,
            unit.secondary.as_ref().unwrap().ballistics.mount
        );
    }

    #[test]
    fn guided_height_mode_is_a_projectile_setting() {
        let rows = sections(&[
            ("VehicleTypes", &[("0", "Carrier")]),
            ("Carrier", &[("Primary", "A"), ("Secondary", "B")]),
            (
                "A",
                &[
                    ("Damage", "1"),
                    ("Range", "7"),
                    ("Projectile", "Low"),
                    ("Speed", "25"),
                ],
            ),
            (
                "B",
                &[
                    ("Damage", "1"),
                    ("Range", "7"),
                    ("Projectile", "High"),
                    ("Level", "yes"),
                ],
            ),
            ("Low", &[("ROT", "12"), ("Level", "yes"), ("Arm", "2")]),
            ("High", &[("ROT", "12")]),
        ]);
        let rules = Rules::new(&rows);
        let unit = rules.get("Carrier").unwrap();
        let low = unit.primary.as_ref().unwrap().ballistics;
        assert!(low.level);
        assert_eq!((low.speed_256, low.turn, low.arm), (64, 12, 2));
        assert!(!unit.secondary.as_ref().unwrap().ballistics.level);
    }

    #[test]
    fn scanner_and_approach_are_read_independently_of_the_unit_name() {
        let rules = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "SENTRY"), ("1", "OTHER")]),
            (
                "SENTRY",
                &[
                    ("DefaultToGuardArea", "yes"),
                    ("CanApproachTarget", "no"),
                    ("CanRecalcApproachTarget", "no"),
                    ("Secondary", "Search"),
                ],
            ),
            (
                "Search",
                &[("Range", "5"), ("NeverUse", "yes"), ("Projectile", "Round")],
            ),
            ("Round", &[("AG", "yes")]),
            ("OTHER", &[("Strength", "80")]),
        ]));
        let sentry = rules.get("SENTRY").unwrap();
        let ability = rules.abilities(sentry.index).unwrap();
        assert!(ability.default_to_guard_area);
        assert!(!ability.can_approach_target && !ability.can_recalc_approach_target);
        let scanner = sentry.secondary.as_ref().unwrap();
        assert_eq!((scanner.targets, scanner.range_256), (0, 1280));
        let ordinary = rules.abilities(rules.get("OTHER").unwrap().index).unwrap();
        assert!(!ordinary.default_to_guard_area);
        assert!(ordinary.can_approach_target && ordinary.can_recalc_approach_target);
    }

    #[test]
    fn sabotage_cursor_belongs_to_each_weapon_and_defaults_off() {
        for (flag, expected) in [("yes", true), ("no", false)] {
            let rules = Rules::new(&sections(&[
                ("InfantryTypes", &[("0", "Scout")]),
                (
                    "Scout",
                    &[("Primary", "Rifle"), ("Secondary", "Charge"), ("C4", "yes")],
                ),
                (
                    "Rifle",
                    &[("Damage", "4"), ("Range", "6"), ("Projectile", "Shot")],
                ),
                (
                    "Charge",
                    &[
                        ("Damage", "80"),
                        ("Range", "1.5"),
                        ("Projectile", "Shot"),
                        ("SabotageCursor", flag),
                    ],
                ),
                ("Shot", &[("SabotageCursor", "yes")]),
            ]));
            let unit = rules.get("Scout").unwrap();
            assert!(!unit.primary.as_ref().unwrap().ballistics.sabotage_cursor);
            assert_eq!(
                unit.secondary.as_ref().unwrap().ballistics.sabotage_cursor,
                expected
            );
        }
    }

    #[test]
    fn instant_shot_gravity_is_independent_of_radial_scatter() {
        let rules = Rules::new(&sections(&[
            ("AudioVisual", &[("Gravity", "12")]),
            ("VehicleTypes", &[("0", "CAR")]),
            ("CAR", &[("Primary", "Loose"), ("Secondary", "Pin")]),
            ("Loose", &[("Projectile", "Miss")]),
            ("Pin", &[("Projectile", "Hit")]),
            (
                "Miss",
                &[
                    ("Inviso", "yes"),
                    ("Inaccurate", "yes"),
                    ("FlakScatter", "no"),
                ],
            ),
            ("Hit", &[("Inviso", "yes"), ("Inaccurate", "no")]),
        ]));
        let car = rules.get("CAR").unwrap();
        let loose = car.primary.as_ref().unwrap();
        assert_eq!(loose.flak_scatter_256, 0);
        assert_eq!((loose.ballistics.style, loose.ballistics.gravity), (0, 12));
        assert_eq!(car.secondary.as_ref().unwrap().ballistics.gravity, 0);
    }

    #[test]
    fn flak_scatter_respects_projectile_kind_and_combat_rules() {
        let build = |limit: &str| {
            Rules::new(&sections(&[
                ("CombatDamage", &[("BallisticScatter", limit)]),
                ("VehicleTypes", &[("0", "CAR"), ("1", "OTHER")]),
                ("CAR", &[("Primary", "Gun"), ("Secondary", "AirGun")]),
                ("OTHER", &[("Primary", "Rocket"), ("Secondary", "Shell")]),
                ("Gun", &[("Projectile", "Arc")]),
                ("AirGun", &[("Projectile", "Air")]),
                ("Rocket", &[("Projectile", "Guided")]),
                ("Shell", &[("Projectile", "Plain")]),
                (
                    "Arc",
                    &[
                        ("Arcing", "yes"),
                        ("Inaccurate", "yes"),
                        ("FlakScatter", "yes"),
                    ],
                ),
                ("Air", &[("Inviso", "yes"), ("FlakScatter", "yes")]),
                ("Guided", &[("ROT", "5"), ("FlakScatter", "yes")]),
                ("Plain", &[("Arcing", "yes")]),
            ]))
        };
        let rules = build("0.75");
        let car = rules.get("CAR").unwrap();
        assert_eq!(car.primary.as_ref().unwrap().flak_scatter_256, 192);
        assert_eq!(car.secondary.as_ref().unwrap().flak_scatter_256, 384);
        let other = rules.get("OTHER").unwrap();
        assert_eq!(other.primary.as_ref().unwrap().flak_scatter_256, 0);
        assert_eq!(other.secondary.as_ref().unwrap().flak_scatter_256, 0);
        assert_eq!(
            build("0")
                .get("CAR")
                .unwrap()
                .secondary
                .as_ref()
                .unwrap()
                .flak_scatter_256,
            0
        );
    }

    #[test]
    fn one_numbered_weapon_binds_laser_and_resolves_split_only_once() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "CAR")]),
            (
                "CAR",
                &[
                    ("WeaponCount", "1"),
                    ("Weapon1", "Ray"),
                    ("EliteWeapon1", "Elite"),
                ],
            ),
            (
                "Ray",
                &[
                    ("IsLaser", "yes"),
                    ("LaserDuration", "15"),
                    ("IsHouseColor", "yes"),
                    ("Range", "10"),
                    ("Projectile", "Splitter"),
                    ("Damage", "100"),
                    ("Warhead", "Payload"),
                ],
            ),
            (
                "Splitter",
                &[("ShrapnelCount", "3"), ("ShrapnelWeapon", "Shard")],
            ),
            (
                "Shard",
                &[
                    ("IsLaser", "true"),
                    ("LaserDuration", "8"),
                    ("Range", "3"),
                    ("Projectile", "Single"),
                    ("Damage", "30"),
                    ("Warhead", "Payload"),
                ],
            ),
            ("Single", &[("Inviso", "yes")]),
            ("Payload", &[("Verses", "50%"), ("AnimList", "FLASH")]),
        ]);
        let lookup = super::super::SectionIndex::build(&ini);
        assert_eq!(lookup.primary_name("CAR", true), "Elite");
        let rules = Rules::new(&ini);
        let primary = rules.get("CAR").unwrap().primary.as_ref().unwrap();
        let profile = rules.weapons.lasers[primary.ballistics.laser_id as usize - 1];
        assert!(profile.house_color);
        assert_eq!(profile.duration, 15);
        let split = profile.split.unwrap();
        assert_eq!(
            (split.count, split.weapon.damage, split.weapon.verses[0]),
            (3, 30, 500)
        );
        let fragment = rules.weapons.lasers[split.child as usize - 1];
        assert!(fragment.split.is_none());
        assert_eq!(fragment.duration, 8);
    }

    #[test]
    fn muzzle_timing_keeps_a_missing_image_distinct_from_an_empty_direction() {
        let ini = sections(&[
            ("VehicleTypes", &[("0", "CAR")]),
            ("CAR", &[("Primary", "Twin"), ("Secondary", "Drop")]),
            ("Twin", &[("Anim", "Fire,fire,,Blank,Fire,Fire,None,fire")]),
            ("Drop", &[("Anim", "Fire"), ("LimboLaunch", "yes")]),
        ]);
        let rules = Rules::new(&ini);
        let mut reads = 0;
        let times = rules.weapons.muzzle_timing(|name| {
            reads += 1;
            if name.eq_ignore_ascii_case("fire") {
                4
            } else {
                0
            }
        });
        let car = rules.get("CAR").unwrap();
        let primary = car.primary.as_ref().unwrap().ballistics;
        assert_eq!(reads, 2);
        assert_eq!(
            times[primary.muzzle_id as usize - 1].as_ref(),
            &[
                Some(4),
                Some(4),
                None,
                Some(0),
                Some(4),
                Some(4),
                None,
                Some(4)
            ],
        );
        let secondary = car.secondary.as_ref().unwrap().ballistics;
        assert_eq!(secondary.muzzle_id, 0);
        assert!(!primary.limbo_launch);
        assert!(secondary.limbo_launch);
    }

    #[test]
    fn shelter_flash_is_one_name_or_absent() {
        let read = super::super::occupant_anim;
        assert_eq!(read("  Window  "), Some("Window"));
        for raw in [
            "",
            "none",
            "<none>",
            "NULL",
            "Left,Right",
            "Left,",
            ",Right",
        ] {
            assert_eq!(read(raw), None, "{raw}");
        }
    }

    #[test]
    fn garrison_payload_uses_rank_specific_warhead_even_without_impact_art() {
        let rules = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "Crew"), ("1", "Guard")]),
            (
                "Crew",
                &[
                    ("Primary", "Sidearm"),
                    ("Occupier", "yes"),
                    ("OccupyWeapon", "Rifle"),
                    ("EliteOccupyWeapon", "Flame"),
                ],
            ),
            ("Guard", &[("Primary", "Sidearm"), ("Occupier", "yes")]),
            ("Sidearm", &[("Warhead", "Silent")]),
            ("Rifle", &[("Warhead", "burst")]),
            ("Flame", &[("Warhead", "Burn")]),
            ("Silent", &[("InfDeath", "0")]),
            ("Burst", &[("InfDeath", "1"), ("ProneDamage", "50%")]),
            ("Burn", &[("InfDeath", "4"), ("ProneDamage", "75%")]),
        ]));
        let crew = rules.get("Crew").unwrap();
        let elite = rules
            .abilities(crew.index)
            .unwrap()
            .elite_occupant
            .as_ref()
            .unwrap();
        let payload = |gun: super::Ballistics| {
            assert_eq!(gun.impact_id, 0);
            let wh = rules.weapons.payloads[gun.payload_id as usize - 1];
            (wh.infantry_death, wh.prone_damage_1000)
        };
        assert_eq!(payload(crew.quarters.ballistics), (1, Some(500)));
        assert_eq!(payload(elite.1), (4, Some(750)));
        assert_eq!(
            payload(rules.get("Guard").unwrap().quarters.ballistics),
            (0, Some(1000))
        );
    }

    #[test]
    fn garrison_flash_timing_is_independent_of_directional_fire() {
        let rules = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "Crew"), ("1", "Guard")]),
            ("Crew", &[("Primary", "Gun"), ("Occupier", "yes")]),
            ("Guard", &[("Primary", "Quiet"), ("Occupier", "yes")]),
            ("Gun", &[("Anim", "Front,Back"), ("OccupantAnim", "Window")]),
            ("Quiet", &[("Anim", "Front"), ("OccupantAnim", "None")]),
        ]));
        let times = rules.weapons.muzzle_timing(|name| match name {
            "Front" => 2,
            "Back" => 3,
            "Window" => 7,
            _ => panic!("unexpected image {name}"),
        });
        let crew = rules.get("Crew").unwrap();
        let ordinary = crew.primary.as_ref().unwrap().ballistics.muzzle_id;
        let occupied = crew.quarters.ballistics.muzzle_id;
        let silent = rules.get("Guard").unwrap().quarters.ballistics.muzzle_id;
        assert_eq!(times[ordinary as usize - 1].as_ref(), &[Some(2), Some(3)]);
        assert_eq!(times[occupied as usize - 1].as_ref(), &[Some(7)]);
        assert_eq!(times[silent as usize - 1].as_ref(), &[None]);
    }

    #[test]
    fn impact_timing_preserves_profile_slots_and_reads_each_clip_once() {
        let ini = sections(&[
            (
                "CombatDamage",
                &[("SplashList", "Foam,Big"), ("C4Warhead", "Breach")],
            ),
            ("Bullet", &[("AnimList", "Puff,puff")]),
            (
                "Splash",
                &[("Conventional", "yes"), ("AnimList", "Puff,Missing,Big")],
            ),
            ("Breach", &[("AnimList", "Puff,Big")]),
            ("Pulse", &[("EMEffect", "yes"), ("AnimList", "Foam,Puff")]),
            ("Light", &[("Bright", "yes")]),
        ]);
        let lookup = super::super::SectionIndex::build(&ini);
        let mut reads = 0;
        let timings = WeaponIndex::build(&lookup).impact_timing(|name| {
            reads += 1;
            match name {
                "Puff" => 12,
                "Big" => 14,
                "Foam" => 4,
                "Missing" => 0,
                _ => panic!("unexpected animation {name}"),
            }
        });
        let profile = |id: &str| &timings[lookup.impact_ids[id] as usize - 1];
        assert_eq!(reads, 4);
        assert_eq!(profile("bullet").land, [12, 12]);
        assert_eq!(profile("splash").land, [12, 0, 14]);
        assert_eq!(profile("splash").water, [4, 14]);
        assert!(profile("splash").conventional);
        assert!(profile("breach").demolition);
        assert!(profile("pulse").electromagnetic);
        assert!(profile("light").land.is_empty());
        assert!(profile("light").water.is_empty());

        let clocks = WeaponIndex::build(&lookup).impact_timing(|name| match name {
            "Puff" => (12, 2),
            "Big" => (14, 1),
            "Foam" => (4, 4),
            _ => (0, 0),
        });
        let splash = &clocks[lookup.impact_ids["splash"] as usize - 1];
        assert_eq!(splash.land, [(12, 2), (0, 0), (14, 1)]);
        assert_eq!(splash.water, [(4, 4), (14, 1)]);
    }

    #[test]
    fn invisibility_is_independent_of_flight_style_and_scatter() {
        let ini = sections(&[
            ("Gun", &[("Projectile", "Direct")]),
            ("Beam", &[("IsLaser", "yes"), ("Projectile", "Direct")]),
            ("Flak", &[("Projectile", "Scatter")]),
            ("Launcher", &[("Projectile", "Rocket")]),
            ("Direct", &[("Inviso", "yes")]),
            ("Scatter", &[("Inviso", "yes"), ("FlakScatter", "yes")]),
            ("Rocket", &[("ROT", "5")]),
        ]);
        let lookup = super::super::SectionIndex::build(&ini);
        let ballistic = |name| super::parse_ballistics(&lookup, name, "", &[0; 7]);
        for name in ["Gun", "Beam", "Flak"] {
            assert!(ballistic(name).inviso);
        }
        assert!(!ballistic("Launcher").inviso);
        assert!(!ballistic("Missing").inviso);
    }

    #[test]
    fn impact_art_selects_stems_flash_strength_and_special_contacts() {
        use rera21_sim::battle::{Shot, ShotContact, ShotEffect};
        let ini = sections(&[
            (
                "CombatDamage",
                &[("SplashList", "FOAM,WAVE"), ("C4Warhead", "Demolition")],
            ),
            ("General", &[("WeaponNullifyAnim", "SHIELD")]),
            ("Shell", &[("Bright", "yes")]),
            (
                "Payload",
                &[
                    ("Bright", "yes"),
                    ("Conventional", "yes"),
                    ("AnimList", "A,../../bad,B,C"),
                ],
            ),
            (
                "Demolition",
                &[
                    ("AnimList", "D1,D2"),
                    ("Bright", "yes"),
                    ("CombatLightSize", "40%"),
                ],
            ),
            ("Plain", &[("AnimList", "PING")]),
            ("Dim", &[("Bright", "yes"), ("CombatLightSize", "0.1%")]),
            ("Large", &[("Bright", "yes"), ("CombatLightSize", "200%")]),
        ]);
        let lookup = super::super::SectionIndex::build(&ini);
        let index = WeaponIndex::build(&lookup);
        let cue = |name, damage, contact| {
            let b = super::parse_ballistics(&lookup, "Shell", name, &[0; 7]);
            let shot = Shot {
                from: 1,
                to: 2,
                x: 0,
                y: 0,
                tx: 4,
                ty: 0,
                tick: 4,
                flight: 0,
                style: 0,
                anim: b.anim,
                beam: None,
                slot: 0,
                yaw32: 0,
                hull_yaw32: 0,
                effect: ShotEffect {
                    profile: b.impact_id,
                    damage,
                    contact,
                    ..ShotEffect::default()
                },
            };
            index.shot_art(&shot)
        };
        let stem = super::super::parse_anim_list_first;
        use ShotContact::*;
        assert_eq!(cue("Payload", 24, Impact), (stem("A"), Some(21)));
        assert_eq!(cue("payload", 25, Impact), (stem("B"), Some(21)));
        assert_eq!(cue("Payload", 200, Impact), (stem("C"), Some(50)));
        assert_eq!(cue("Payload", 600, Impact), (stem("C"), Some(63)));
        assert_eq!(cue("Payload", 50, Fired), (stem("C"), None));
        assert_eq!(cue("Payload", 50, Water), (stem("WAVE"), Some(21)));
        assert_eq!(cue("Payload", 50, Nullified), (stem("SHIELD"), None));
        assert_eq!(cue("Demolition", 1, Impact), (stem("D2"), Some(25)));
        assert_eq!(cue("Plain", 65, Impact), (stem("PING"), None));
        assert_eq!(cue("Dim", 65, Impact), ([0; 16], None));
        assert_eq!(cue("Large", 65, Impact), ([0; 16], Some(63)));
        assert_eq!(cue("Absent", 65, Impact), ([0; 16], None));
    }

    #[test]
    fn death_and_impact_are_selected_by_warhead() {
        let ini = sections(&[
            (
                "Warheads",
                &[("0", "Site"), ("1", "Charge"), ("2", "Plain")],
            ),
            ("Site", &[("InfDeath", "7")]),
            ("Charge", &[("InfDeath", "6"), ("AnimList", "FLASH,SMOKE")]),
            ("Plain", &[("Verses", "100%")]),
        ]);
        let rules = Rules::new(&ini);
        assert_eq!(rules.weapons.warhead("Site").unwrap().infantry_death, 7);
        assert_eq!(rules.weapons.warhead("Plain").unwrap().infantry_death, 0);
        let charge = rules.weapons.warhead("Charge").unwrap();
        assert_eq!(charge.infantry_death, 6);
        assert!(charge.impact_anim[..5].eq_ignore_ascii_case(b"FLASH"));
    }

    #[test]
    fn area_and_drain_roles_survive_rules_ingestion() {
        let rules = Rules::new(&sections(&[
            ("VehicleTypes", &[("0", "Emitter"), ("1", "Siphon")]),
            (
                "Emitter",
                &[
                    ("Primary", "Cloud"),
                    ("Deployer", "yes"),
                    ("DeployFire", "yes"),
                ],
            ),
            ("Siphon", &[("Primary", "Beam"), ("Secondary", "Draw")]),
            ("Warheads", &[("0", "Gas"), ("1", "Pulse")]),
            ("Gas", &[("Psychedelic", "yes"), ("CellSpread", "3")]),
            ("Pulse", &[("PsychicDamage", "yes"), ("CellSpread", "3")]),
            (
                "Cloud",
                &[
                    ("AreaFire", "yes"),
                    ("Warhead", "Gas"),
                    ("Damage", "10"),
                    ("Range", "3"),
                ],
            ),
            (
                "Beam",
                &[
                    ("DiskLaser", "yes"),
                    ("Warhead", "Pulse"),
                    ("Damage", "12"),
                    ("Range", "6"),
                ],
            ),
            (
                "Draw",
                &[
                    ("DrainWeapon", "yes"),
                    ("Warhead", "Pulse"),
                    ("Damage", "1"),
                    ("Range", "2"),
                ],
            ),
        ]));
        let gas = rules.warhead("Gas").unwrap();
        let pulse = rules.warhead("Pulse").unwrap();
        assert!(gas.psychedelic && !gas.psychic_damage);
        assert!(!pulse.psychedelic && pulse.psychic_damage);
        assert_eq!(
            rules
                .abilities(rules.get("Emitter").unwrap().index)
                .unwrap()
                .area_deploy,
            Some(0)
        );
        assert!(rules.weapon_flags("Draw").unwrap().drain_weapon);
        assert_ne!(
            rules
                .get("Siphon")
                .unwrap()
                .primary
                .as_ref()
                .unwrap()
                .ballistics
                .laser_id,
            0
        );
    }

    #[test]
    fn indexes_warheads_and_weapon_flags() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            ("Warheads", &[("0", "SA"), ("1", "Controller")]),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Primary", "M1Carbine"),
                    ("Secondary", "none"),
                ],
            ),
            (
                "M1Carbine",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("Burst", "2"),
                    ("AreaFire", "yes"),
                ],
            ),
            (
                "SA",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("CellSpread", "0.3"),
                    ("AffectsAllies", "no"),
                ],
            ),
            (
                "Controller",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("MindControl", "yes"),
                    ("Temporal", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let sa = rules.weapons.warhead("SA").expect("SA");
        assert!(!sa.affects_allies);
        assert_eq!(sa.spread_256, 76);
        let mc = rules.weapons.warhead("Controller").expect("Controller");
        assert!(mc.mind_control);
        assert!(mc.temporal);
        let flags = rules.weapons.flags("M1Carbine").expect("flags");
        assert!(flags.area_fire);
        assert_eq!(flags.burst, 2);
        // resolve_weapon still fills combat payload.
        let e1 = rules.get("E1").unwrap();
        let primary = e1.primary.as_ref().unwrap();
        assert_eq!(primary.damage, 25);
        assert_eq!(primary.ballistics.burst, 2);
        // Empty index builds cleanly.
        let _ = WeaponIndex::build(&super::super::SectionIndex::build(&Sections::new()));
    }

    #[test]
    fn crew_occupy_weapon_swaps_on_elite() {
        assert_eq!(
            super::crew_occupy_weapon_name("OccupyGun", "", "M1", "", true).as_deref(),
            Some("M1")
        );
        assert_eq!(
            super::crew_occupy_weapon_name("OccupyGun", "EliteGun", "M1", "EliteM1", false)
                .as_deref(),
            Some("OccupyGun")
        );
        assert_eq!(
            super::crew_occupy_weapon_name("OccupyGun", "EliteGun", "M1", "EliteM1", true)
                .as_deref(),
            Some("EliteGun")
        );
        assert_eq!(
            super::crew_occupy_weapon_name("", "", "M1", "EliteM1", true).as_deref(),
            Some("EliteM1")
        );
        assert_eq!(
            super::crew_occupy_weapon_name("none", "", "M1", "", false).as_deref(),
            Some("M1")
        );
    }

    #[test]
    fn elite_weapon_pair_and_fire_in_transport_resolve() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            (
                "E1",
                &[
                    ("Strength", "125"),
                    ("Primary", "M1Carbine"),
                    ("Secondary", "none"),
                    ("ElitePrimary", "EliteCarbine"),
                ],
            ),
            (
                "M1Carbine",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "SA"),
                    ("FireInTransport", "no"),
                ],
            ),
            (
                "EliteCarbine",
                &[
                    ("Damage", "40"),
                    ("Range", "6"),
                    ("ROF", "15"),
                    ("Warhead", "SA"),
                ],
            ),
            (
                "SA",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
        ]);
        let rules = Rules::new(&ini);
        let e1 = rules.get("E1").unwrap();
        let ab = rules.abilities(e1.index).unwrap();
        let elite = ab.elite_primary_weapon.as_ref().unwrap();
        assert_eq!(elite.damage, 40);
        let pack = super::elite_weapon_pair(
            ab.elite_primary_weapon.as_ref(),
            ab.elite_secondary_weapon.as_ref(),
            e1.primary.as_ref(),
            e1.secondary.as_ref(),
        )
        .expect("elite pack");
        assert_eq!(pack.0.damage, 40);
        assert!(pack.1.is_none());
        let (fp, fs) =
            super::fire_in_transport_pair(&rules.weapons, &ab.primary_weapon, &ab.secondary_weapon);
        assert!(!fp);
        assert!(fs);
        let spec = super::weapon_to_spec(elite);
        assert_eq!(spec.damage, 40);
        assert_eq!(spec.range_256, 6 * 256);
    }

    #[test]
    fn rad_beam_reads_weapon_slot_colors_not_unit_or_rad_level() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "Desolator"), ("1", "Chrono")]),
            ("Radiation", &[("RadColor", "17, 190, 224")]),
            ("AudioVisual", &[("ChronoBeamColor", "9, 8, 7")]),
            (
                "Desolator",
                &[
                    ("Strength", "150"),
                    ("Primary", "RadBeamGun"),
                    ("Secondary", "PlainGun"),
                ],
            ),
            (
                "Chrono",
                &[
                    ("Strength", "100"),
                    ("Primary", "TemporalBeam"),
                    ("Secondary", "CustomBeam"),
                ],
            ),
            (
                "RadBeamGun",
                &[
                    ("Damage", "30"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "RadWH"),
                    ("IsRadBeam", "yes"),
                    // RadLevel absent — beam must still resolve.
                ],
            ),
            (
                "PlainGun",
                &[
                    ("Damage", "10"),
                    ("Range", "4"),
                    ("ROF", "15"),
                    ("Warhead", "RadWH"),
                    ("RadLevel", "200"),
                ],
            ),
            (
                "TemporalBeam",
                &[
                    ("Damage", "25"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "ChronoWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "CustomBeam",
                &[
                    ("Damage", "15"),
                    ("Range", "5"),
                    ("ROF", "20"),
                    ("Warhead", "RadWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "RadWH",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("CellSpread", "1"),
                ],
            ),
            (
                "ChronoWH",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("Temporal", "yes"),
                ],
            ),
        ]);
        // Override CustomBeam colour via a second Radiation parse path: rebuild with custom
        // RadColor only for the custom case by checking Temporal vs default separately.
        let rules = Rules::new(&ini);
        let flags_primary = rules.weapons.flags("RadBeamGun").expect("flags");
        assert!(flags_primary.is_rad_beam);
        let flags_plain = rules.weapons.flags("PlainGun").expect("plain");
        assert!(!flags_plain.is_rad_beam);

        let des = rules.get("Desolator").unwrap();
        let primary = des.primary.as_ref().unwrap();
        assert_eq!(primary.ballistics.beam, Some([17, 190, 224]));
        let secondary = des.secondary.as_ref().unwrap();
        assert_eq!(secondary.ballistics.beam, None);
        // PlainGun carries RadLevel site data but no beam.
        assert!(secondary.radiation.is_some());
        assert!(primary.radiation.is_none());

        let chrono = rules.get("Chrono").unwrap();
        let temporal = chrono.primary.as_ref().unwrap();
        assert_eq!(temporal.ballistics.beam, Some([9, 8, 7]));
        let custom = chrono.secondary.as_ref().unwrap();
        // Non-temporal IsRadBeam still uses Radiation.RadColor (shared section).
        assert_eq!(custom.ballistics.beam, Some([17, 190, 224]));
    }

    #[test]
    fn rad_beam_falls_back_to_classic_defaults_when_colors_missing() {
        let ini = sections(&[
            ("InfantryTypes", &[("0", "A")]),
            (
                "A",
                &[
                    ("Strength", "100"),
                    ("Primary", "BeamA"),
                    ("Secondary", "BeamB"),
                ],
            ),
            (
                "BeamA",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "WH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "BeamB",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "TWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "WH",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            (
                "TWH",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("Temporal", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let unit = rules.get("A").unwrap();
        assert_eq!(
            unit.primary.as_ref().unwrap().ballistics.beam,
            Some(super::super::general::DEFAULT_RAD_COLOR)
        );
        assert_eq!(
            unit.secondary.as_ref().unwrap().ballistics.beam,
            Some([128, 200, 255])
        );
    }

    #[test]
    fn rad_color_beam_and_ground_paths_agree_custom_and_illegal() {
        let custom = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "D")]),
            ("Radiation", &[("RadColor", "11, 22, 33")]),
            ("AudioVisual", &[("ChronoBeamColor", "9, 8, 7")]),
            (
                "D",
                &[
                    ("Strength", "100"),
                    ("Primary", "RadBeam"),
                    ("Secondary", "ChronoBeam"),
                ],
            ),
            (
                "RadBeam",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "RadWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "ChronoBeam",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "ChronoWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "RadWH",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            (
                "ChronoWH",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("Temporal", "yes"),
                ],
            ),
        ]));
        assert_eq!(custom.general.radiation.color, [11, 22, 33]);
        let d = custom.get("D").unwrap();
        assert_eq!(
            d.primary.as_ref().unwrap().ballistics.beam,
            Some([11, 22, 33])
        );
        // ChronoBeamColor remains independent of RadColor.
        assert_eq!(
            d.secondary.as_ref().unwrap().ballistics.beam,
            Some([9, 8, 7])
        );

        let illegal = Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "E")]),
            ("Radiation", &[("RadColor", "nope")]),
            ("AudioVisual", &[("ChronoBeamColor", "1,2")]),
            (
                "E",
                &[
                    ("Strength", "100"),
                    ("Primary", "RadBeam"),
                    ("Secondary", "ChronoBeam"),
                ],
            ),
            (
                "RadBeam",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "RadWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "ChronoBeam",
                &[
                    ("Damage", "10"),
                    ("Range", "3"),
                    ("ROF", "10"),
                    ("Warhead", "ChronoWH"),
                    ("IsRadBeam", "yes"),
                ],
            ),
            (
                "RadWH",
                &[(
                    "Verses",
                    "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                )],
            ),
            (
                "ChronoWH",
                &[
                    (
                        "Verses",
                        "100%,100%,100%,100%,100%,100%,100%,100%,100%,100%,100%",
                    ),
                    ("Temporal", "yes"),
                ],
            ),
        ]));
        let expected = super::super::general::DEFAULT_RAD_COLOR;
        assert_eq!(illegal.general.radiation.color, expected);
        let e = illegal.get("E").unwrap();
        assert_eq!(e.primary.as_ref().unwrap().ballistics.beam, Some(expected));
        assert_eq!(
            e.secondary.as_ref().unwrap().ballistics.beam,
            Some(super::DEFAULT_CHRONO_BEAM)
        );
    }
}
