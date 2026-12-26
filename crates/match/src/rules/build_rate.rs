//! Pre-parsed production charge cadence: General build-speed tables plus
//! per-type BuildTimeMultiplier / Wall, evaluated with fixed-width integers.

use std::collections::{BTreeMap, BTreeSet};

use super::{MAX_NAME, SectionIndex, clamp_name, normalize_key, parse_bool, parse_number};

/// Binary fractional bits for once-parsed General / per-type rate scalars.
const Q16: i64 = 1 << 16;
const Q16_BITS: u32 = 16;
/// MultipleFactory power base after Q16: floor to 6 decimal places (1e-6 units).
const MICRO: i64 = 1_000_000;
const CHARGE_STEP: u32 = BuildRate::STAGES;
use super::MAX_TECHNOS;
const TYPE_LISTS: [&str; 4] = [
    "InfantryTypes",
    "VehicleTypes",
    "AircraftTypes",
    "BuildingTypes",
];

/// Global build-rate knobs and per-type multipliers / wall flags.
#[derive(Debug)]
pub struct BuildRate {
    /// General.BuildSpeed as Q16 (truncated on read).
    build_speed: i64,
    /// MultipleFactory as 1e-6 units after Q16 truncate then floor-to-6dp.
    multiple_factory: i64,
    /// WallBuildSpeedCoefficient as Q16.
    wall_coeff: i64,
    /// LowPowerPenaltyModifier as Q16.
    low_power_penalty: i64,
    /// MinLowPowerProductionSpeed as Q16.
    min_low_power: i64,
    /// MaxLowPowerProductionSpeed as Q16.
    max_low_power: i64,
    /// Lowercased type id → BuildTimeMultiplier Q16 (absent → 1.0).
    multipliers: BTreeMap<String, i64>,
    /// Lowercased type ids with Wall=yes.
    walls: BTreeSet<String>,
}

impl BuildRate {
    pub(crate) const STAGES: u32 = 54;

    /// `Some` only when General.BuildSpeed parses to a finite value `> 0`.
    pub(super) fn new(lookup: &SectionIndex<'_>) -> Option<Self> {
        let speed_raw = lookup.value("General", "BuildSpeed").unwrap_or("");
        let speed = parse_number(speed_raw).filter(|n| *n > 0.0)?;
        let build_speed = trunc_q16(speed);

        // Absent General knobs: MultipleFactory=1, penalty=1, min=.5, max=1.
        let multiple_factory = lookup
            .value("General", "MultipleFactory")
            .and_then(parse_mf_micro)
            .unwrap_or(MICRO);
        let wall_coeff = lookup
            .value("General", "WallBuildSpeedCoefficient")
            .and_then(parse_q16)
            .unwrap_or(Q16);
        let low_power_penalty = lookup
            .value("General", "LowPowerPenaltyModifier")
            .and_then(parse_q16)
            .unwrap_or(Q16);
        let min_low_power = lookup
            .value("General", "MinLowPowerProductionSpeed")
            .and_then(parse_q16)
            .unwrap_or(Q16 / 2);
        let max_low_power = lookup
            .value("General", "MaxLowPowerProductionSpeed")
            .and_then(parse_q16)
            .unwrap_or(Q16);

        let mut multipliers = BTreeMap::new();
        let mut walls = BTreeSet::new();
        ingest_type_rates(lookup, &mut multipliers, &mut walls);

        Some(Self {
            build_speed,
            multiple_factory,
            wall_coeff,
            low_power_penalty,
            min_low_power,
            max_low_power,
            multipliers,
            walls,
        })
    }

    /// Queue-head charge period T in simulation ticks.
    ///
    /// `T = 54 · clamp(floor(cost·0.9·BuildSpeed·BuildTimeMultiplier·MultipleFactory^(n−1)·wall / M / 54), 1, 255)`.
    /// Free (`cost == 0`) items always take 54 ticks. `factories` is clamped to at least 1.
    pub fn charge_ticks(
        &self,
        type_id: &str,
        cost: u32,
        factories: u32,
        output: i32,
        drain: i32,
    ) -> u32 {
        if cost == 0 {
            return CHARGE_STEP;
        }

        let n = factories.max(1);
        let btm = self.multiplier_q16(type_id);
        let wall = if self.is_wall(type_id) {
            self.wall_coeff
        } else {
            Q16
        };
        let m = self.power_factor_q16(output, drain);
        let mf_pow = self.factory_power_micro(n);

        // floor(cost * 9/10 * bs * btm * wall * mf_micro / (m * 2^32 * MICRO * 54))
        let num = i128::from(cost)
            .saturating_mul(9)
            .saturating_mul(i128::from(self.build_speed))
            .saturating_mul(i128::from(btm))
            .saturating_mul(i128::from(wall))
            .saturating_mul(i128::from(mf_pow));
        let den = i128::from(m)
            .saturating_mul(1i128 << (Q16_BITS * 2))
            .saturating_mul(i128::from(MICRO))
            .saturating_mul(10)
            .saturating_mul(i128::from(CHARGE_STEP));

        if den <= 0 || num <= 0 {
            return CHARGE_STEP;
        }

        let max_segments = i128::from(u8::MAX);
        let segments = (num / den).clamp(0, max_segments) as u32;
        segments.saturating_mul(CHARGE_STEP).max(CHARGE_STEP)
    }

    fn multiplier_q16(&self, type_id: &str) -> i64 {
        match map_get_ci(&self.multipliers, type_id) {
            Some(&v) => v,
            None => Q16,
        }
    }

    fn is_wall(&self, type_id: &str) -> bool {
        set_contains_ci(&self.walls, type_id)
    }

    /// Enough power or no drain → 1.0 Q16; else clamp low-power factor into [min, max].
    ///
    /// `M = clamp(1 − 2·pen·(1 − output/drain), min, max)` with a single integer
    /// division by `drain` so the ratio is not truncated to Q16 before the rest.
    fn power_factor_q16(&self, output: i32, drain: i32) -> i64 {
        if drain <= 0 || output >= drain {
            return Q16;
        }
        let deficit = i128::from(drain) - i128::from(output);
        // (drain·Q16 − 2·pen·deficit) / drain
        let raw = (i128::from(drain) * i128::from(Q16)
            - i128::from(self.low_power_penalty)
                .saturating_mul(2)
                .saturating_mul(deficit))
            / i128::from(drain);
        let lo = i128::from(self.min_low_power.min(self.max_low_power));
        let hi = i128::from(self.min_low_power.max(self.max_low_power));
        raw.clamp(lo, hi) as i64
    }

    /// MultipleFactory^(n−1) in 1e-6 units via bounded O(log n) fixed-width pow.
    fn factory_power_micro(&self, n: u32) -> i64 {
        let exp = n.saturating_sub(1);
        if exp == 0 {
            return MICRO;
        }
        let base = i128::from(self.multiple_factory.max(0));
        if base == 0 {
            return 0;
        }
        if base == i128::from(MICRO) {
            return MICRO;
        }
        pow_micro(base, exp)
    }
}

/// `base^exp` in 1e-6 units; each multiply floors. Saturates at `i64::MAX`.
fn pow_micro(base: i128, exp: u32) -> i64 {
    let micro = i128::from(MICRO);
    let lim = i128::from(i64::MAX);
    let mut result = micro;
    let mut b = base;
    let mut e = exp;
    while e > 0 {
        if (e & 1) != 0 {
            result = mul_div_micro(result, b, micro);
            if result == 0 {
                return 0;
            }
            if result >= lim {
                return i64::MAX;
            }
        }
        e >>= 1;
        if e == 0 {
            break;
        }
        b = mul_div_micro(b, b, micro);
        if b == 0 {
            // Leftover exponent bits would multiply by further 0-powers.
            return 0;
        }
        if b >= lim {
            // e > 0 here; further odd steps saturate the product.
            return i64::MAX;
        }
    }
    result.min(lim) as i64
}

#[inline]
fn mul_div_micro(a: i128, b: i128, micro: i128) -> i128 {
    // floor(a * b / micro) with saturating multiply.
    a.saturating_mul(b) / micro
}

fn ingest_type_rates(
    lookup: &SectionIndex<'_>,
    multipliers: &mut BTreeMap<String, i64>,
    walls: &mut BTreeSet<String>,
) {
    let mut seen = BTreeSet::new();
    for list_name in TYPE_LISTS {
        let Some(list) = lookup.get(list_name) else {
            continue;
        };
        for (_idx, type_name) in list {
            if seen.len() >= MAX_TECHNOS {
                return;
            }
            let trimmed = type_name.trim();
            if trimmed.is_empty() || trimmed.len() > MAX_NAME {
                continue;
            }
            let id = clamp_name(trimmed);
            if id.is_empty() {
                continue;
            }
            let key = normalize_key(&id);
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(q) = lookup.value(&id, "BuildTimeMultiplier").and_then(parse_q16) {
                multipliers.insert(key.clone(), q);
            }
            if parse_bool(lookup.value(&id, "Wall").unwrap_or(""), false) {
                walls.insert(key);
            }
        }
    }
}

fn parse_q16(raw: &str) -> Option<i64> {
    let n = parse_number(raw)?;
    Some(trunc_q16(n))
}

fn parse_mf_micro(raw: &str) -> Option<i64> {
    let q = parse_q16(raw)?;
    if q <= 0 {
        return Some(0);
    }
    // floor(q16 / 2^16 * 1e6) for non-negative q.
    let micro = (i128::from(q) * i128::from(MICRO)) / i128::from(Q16);
    Some(micro.min(i128::from(i64::MAX)) as i64)
}

fn trunc_q16(n: f64) -> i64 {
    let scaled = n * 65536.0;
    if !scaled.is_finite() {
        return 0;
    }
    // Binary 16-fractional-bit truncate toward zero.
    scaled.trunc() as i64
}

/// Case-insensitive BTreeMap get without heap allocation (stack-lowercased key).
fn map_get_ci<'a, V>(map: &'a BTreeMap<String, V>, id: &str) -> Option<&'a V> {
    let mut buf = [0u8; MAX_NAME];
    let key = ascii_lower_trim(id, &mut buf)?;
    map.get(key)
}

fn set_contains_ci(set: &BTreeSet<String>, id: &str) -> bool {
    let mut buf = [0u8; MAX_NAME];
    match ascii_lower_trim(id, &mut buf) {
        Some(key) => set.contains(key),
        None => false,
    }
}

fn ascii_lower_trim<'a>(id: &str, buf: &'a mut [u8; MAX_NAME]) -> Option<&'a str> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_NAME {
        return None;
    }
    let mut len = 0;
    for b in trimmed.bytes() {
        buf[len] = b.to_ascii_lowercase();
        len += 1;
    }
    std::str::from_utf8(&buf[..len]).ok()
}

#[cfg(test)]
mod tests;
