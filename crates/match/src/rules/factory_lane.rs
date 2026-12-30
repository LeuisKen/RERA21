//! Ground war-factory exit lane knobs: ExitCoord cells, Bib apron, DeployTime delay.
//! Side tables keyed by [`Techno::index`]; no fields added to Techno.

use std::collections::{BTreeMap, BTreeSet};

use rera21_sim::battle::BarracksDoor;

use super::{
    SectionIndex, Techno, eq_key, parse_bool, parse_nonneg_minutes_ticks_900, parse_number,
};

/// Relative-cell exit start, Bib apron flag, and deploy wait for a ground weapons factory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FactoryLane {
    /// Relative start cell from ExitCoord; `None` → foundation center `(w/2, h/2)` floor.
    pub(crate) offset: Option<(i32, i32)>,
    /// Subcell displacement while waiting for the door, in leptons.
    pub(crate) rest: [i16; 3],
    /// `Bib=yes`: easternmost foundation column is the passable apron / door end.
    pub(crate) apron: bool,
    /// `floor(DeployTime × 900)` ticks before the vehicle may leave the factory.
    pub(crate) delay: u32,
    /// Producer mission polling interval, in simulation ticks.
    pub(crate) unload_rate: u32,
}

/// Sparse side tables filled once while building [`super::Rules`].
pub(super) struct FactoryTables {
    pub lanes: BTreeMap<u16, FactoryLane>,
    pub roof_levels: BTreeMap<u16, u8>,
    pub refinery_aprons: BTreeSet<u16>,
    pub barracks: BTreeMap<u16, BarracksDoor>,
    pub considered_aircraft: BTreeSet<u16>,
    /// Building `Techno.index` values with `BaseNormal=no` (default is yes).
    pub non_base_normal: BTreeSet<u16>,
}

/// Scan indexed technos: ground factories → lane map; ConsideredAircraft=yes → flag set.
pub(super) fn build_tables(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> FactoryTables {
    let mut lanes = BTreeMap::new();
    let mut roof_levels = BTreeMap::new();
    let mut refinery_aprons = BTreeSet::new();
    let mut barracks = BTreeMap::new();
    let mut considered_aircraft = BTreeSet::new();
    let mut non_base_normal = BTreeSet::new();
    for techno in by_id.values() {
        if parse_bool(
            lookup
                .value(techno.id.as_str(), "ConsideredAircraft")
                .unwrap_or(""),
            false,
        ) {
            considered_aircraft.insert(techno.index);
        }
        // Buildings only: BaseNormal defaults yes; explicit no → not a place anchor.
        if techno.kind == 2
            && !parse_bool(
                lookup.value(techno.id.as_str(), "BaseNormal").unwrap_or(""),
                true,
            )
        {
            non_base_normal.insert(techno.index);
        }
        if techno.kind == 2
            && let Some(door) = parse_barracks_door(lookup, &techno.id)
        {
            barracks.insert(techno.index, door);
        }
        if techno.kind == 2
            && techno.refinery
            && parse_bool(lookup.value(&techno.id, "Bib").unwrap_or(""), false)
        {
            refinery_aprons.insert(techno.index);
        }
        if techno.kind == 2
            && let Some(height) = lookup.value(&techno.id, "Height").and_then(parse_number)
        {
            roof_levels.insert(techno.index, height as u8);
        }
        if let Some(lane) = parse_ground_factory_lane(lookup, techno) {
            lanes.insert(techno.index, lane);
        }
    }
    FactoryTables {
        lanes,
        roof_levels,
        refinery_aprons,
        barracks,
        considered_aircraft,
        non_base_normal,
    }
}

/// Each family tag stands for one exit cell fixed by the engine. A cloning
/// facility has a tag without being a factory. `ExitCoord` only places the
/// recruit behind that exit. It does not move the exit itself.
fn parse_barracks_door(lookup: &SectionIndex<'_>, section: &str) -> Option<BarracksDoor> {
    let exit =
        |key, cell| parse_bool(lookup.value(section, key).unwrap_or(""), false).then_some(cell);
    let exits = [
        exit("GDIBarracks", (1, 2)),
        exit("NODBarracks", (2, 2)),
        exit("YuriBarracks", (2, 1)),
    ];
    exits.iter().any(Option::is_some).then(|| BarracksDoor {
        exits,
        stand: parse_exit_coord_cells(lookup.value(section, "ExitCoord").unwrap_or("")).map_or(
            (0, 0),
            |((x, y), [dx, dy, _])| {
                let point =
                    |cell: i32, rest| cell.saturating_mul(256).saturating_add(i32::from(rest));
                let bound = |n: i32| n.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                (bound(point(x, dx)), bound(point(y, dy)))
            },
        ),
    })
}

fn ground_factory(factory: &str, weapons_factory: Option<&str>, naval: bool) -> bool {
    eq_key(factory, "UnitType") && parse_bool(weapons_factory.unwrap_or(""), false) && !naval
}

/// Scenario placement runs before the indexed rules exist. A refinery or
/// ground weapons producer with a bib shares its outer column with traffic.
pub fn has_factory_bib(entries: &[(String, String)]) -> bool {
    let field = |key: &str| {
        entries
            .iter()
            .rev()
            .find(|(k, _)| eq_key(k, key))
            .map(|(_, v)| v.as_str())
    };
    parse_bool(field("Bib").unwrap_or(""), false)
        && (parse_bool(field("Refinery").unwrap_or(""), false)
            || ground_factory(
                field("Factory").unwrap_or(""),
                field("WeaponsFactory"),
                parse_bool(field("Naval").unwrap_or(""), false),
            ))
}

/// Factory=UnitType + WeaponsFactory=yes + Naval not true → ground war-factory lane.
fn parse_ground_factory_lane(lookup: &SectionIndex<'_>, techno: &Techno) -> Option<FactoryLane> {
    if !ground_factory(
        &techno.factory,
        lookup.value(&techno.id, "WeaponsFactory"),
        techno.naval.naval,
    ) {
        return None;
    }
    let section = techno.id.as_str();
    let apron = parse_bool(lookup.value(section, "Bib").unwrap_or(""), false);
    let (offset, rest) = parse_exit_coord_cells(lookup.value(section, "ExitCoord").unwrap_or(""))
        .map_or((None, [0; 3]), |(cell, pose)| (Some(cell), pose));
    let delay = parse_nonneg_minutes_ticks_900(lookup.value(section, "DeployTime").unwrap_or(""))
        .unwrap_or(0);
    Some(FactoryLane {
        offset,
        rest,
        apron,
        delay,
        unload_rate: lookup
            .value("Unload", "Rate")
            .and_then(super::mission_rate_ticks)
            .unwrap_or(0),
    })
}

/// ExitCoord triple → relative cells via `floor((128 + lepton) / 256)`.
/// Missing / wrong arity / non-finite / overflow → `None` (caller uses foundation center).
fn parse_exit_coord_cells(raw: &str) -> Option<((i32, i32), [i16; 3])> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    let mut parts = value.split(',');
    let x_raw = parts.next()?.trim();
    let y_raw = parts.next()?.trim();
    let z_raw = parts.next()?.trim();
    if parts.next().is_some() {
        return None;
    }
    if x_raw.is_empty() || y_raw.is_empty() || z_raw.is_empty() {
        return None;
    }
    let x = parse_number(x_raw).filter(|n| n.is_finite())?;
    let y = parse_number(y_raw).filter(|n| n.is_finite())?;
    let z = parse_number(z_raw).filter(|n| n.is_finite())?;
    let lx = floor_to_i64(x)?;
    let ly = floor_to_i64(y)?;
    let cx = leptons_to_rel_cell(lx)?;
    let cy = leptons_to_rel_cell(ly)?;
    let dx = lx - i64::from(cx) * 256;
    let dy = ly - i64::from(cy) * 256;
    let height = i16::try_from(floor_to_i64(z)?).ok()?;
    Some(((cx, cy), [dx as i16, dy as i16, height]))
}

/// `floor(n)` into i64; non-finite already filtered; out-of-range → None.
fn floor_to_i64(n: f64) -> Option<i64> {
    let f = n.floor();
    if !f.is_finite() {
        return None;
    }
    // Reject values outside i64 before cast.
    if f < i64::MIN as f64 || f > i64::MAX as f64 {
        return None;
    }
    Some(f as i64)
}

/// Relative cell: `floor((128 + leptons) / 256)` with checked add and Euclidean floor.
fn leptons_to_rel_cell(leptons: i64) -> Option<i32> {
    let sum = leptons.checked_add(128)?;
    let cell = sum.div_euclid(256);
    if cell < i64::from(i32::MIN) || cell > i64::from(i32::MAX) {
        return None;
    }
    Some(cell as i32)
}

#[cfg(test)]
mod tests;
