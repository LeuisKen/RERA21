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
mod tests {
    use super::super::{Rules, Sections};
    use super::{MICRO, pow_micro};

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

    fn rate_with(general: &[(&str, &str)], types: &[(&str, &[(&str, &str)])]) -> Rules {
        let mut map = Sections::new();
        map.insert(
            "General".into(),
            general
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        );
        map.insert(
            "BuildingTypes".into(),
            types
                .iter()
                .enumerate()
                .map(|(i, (id, _))| (i.to_string(), (*id).to_string()))
                .collect(),
        );
        for (id, pairs) in types {
            map.insert(
                (*id).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        Rules::new(&map)
    }

    #[test]
    fn build_rate_absent_without_valid_build_speed() {
        assert!(Rules::default().build_rate.is_none());
        assert!(Rules::new(&Sections::new()).build_rate.is_none());
        assert!(
            Rules::new(&sections(&[("General", &[("BuildSpeed", "0")])]))
                .build_rate
                .is_none()
        );
        assert!(
            Rules::new(&sections(&[("General", &[("BuildSpeed", "-1")])]))
                .build_rate
                .is_none()
        );
        assert!(
            Rules::new(&sections(&[("General", &[("BuildSpeed", "abc")])]))
                .build_rate
                .is_none()
        );
    }

    #[test]
    fn charge_ticks_material_cases() {
        let rules = rate_with(
            &[
                ("BuildSpeed", ".7"),
                ("MultipleFactory", ".8"),
                ("WallBuildSpeedCoefficient", "3"),
                ("LowPowerPenaltyModifier", "1"),
                ("MinLowPowerProductionSpeed", ".5"),
                ("MaxLowPowerProductionSpeed", ".8"),
            ],
            &[
                ("GACNST", &[("Cost", "800"), ("Strength", "800")]),
                (
                    "SLOW",
                    &[
                        ("Cost", "1750"),
                        ("Strength", "800"),
                        ("BuildTimeMultiplier", "1.15"),
                    ],
                ),
                (
                    "FAST",
                    &[
                        ("Cost", "1750"),
                        ("Strength", "800"),
                        ("BuildTimeMultiplier", ".8"),
                    ],
                ),
                ("CHEAP", &[("Cost", "200"), ("Strength", "800")]),
                ("FREE", &[("Cost", "0"), ("Strength", "800")]),
                (
                    "WALLX",
                    &[("Cost", "800"), ("Strength", "800"), ("Wall", "yes")],
                ),
            ],
        );
        let rate = rules.build_rate.as_ref().expect("BuildSpeed .7");

        // 800 single factory → 486; dual → 378.
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 100, 100), 486);
        assert_eq!(rate.charge_ticks("GACNST", 800, 2, 100, 100), 378);

        // Low power: 95/100 → 594; 80/100 → 810; 0/100 → 972.
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 95, 100), 594);
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 810);
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);

        // BuildTimeMultiplier 1.15 / .8 on 1750.
        assert_eq!(rate.charge_ticks("SLOW", 1750, 1, 100, 100), 1242);
        assert_eq!(rate.charge_ticks("FAST", 1750, 1, 100, 100), 864);

        // Cost 200 → 108; free → 54.
        assert_eq!(rate.charge_ticks("CHEAP", 200, 1, 100, 100), 108);
        assert_eq!(rate.charge_ticks("FREE", 0, 1, 100, 100), 54);

        // BuildSpeed=.7 → Q16 45875/65536. cost 800 × wall 3 → 1511.99.. → floor
        // segments ×54 = 1458 (not 1512 from float-rounded intermediate).
        assert_eq!(rate.charge_ticks("WALLX", 800, 1, 100, 100), 1458);

        // Unknown type keeps default multiplier 1 / non-wall.
        assert_eq!(rate.charge_ticks("missing", 800, 1, 100, 100), 486);

        // factories 0 treated as 1.
        assert_eq!(rate.charge_ticks("GACNST", 800, 0, 100, 100), 486);
    }

    #[test]
    fn wall_build_speed_exact_boundary_point_seven_five() {
        // BuildSpeed=.75 truncates to 49152/65536; cost 800 × wall 3 → exactly 1620.
        let rules = rate_with(
            &[
                ("BuildSpeed", ".75"),
                ("MultipleFactory", "1"),
                ("WallBuildSpeedCoefficient", "3"),
                ("LowPowerPenaltyModifier", "1"),
                ("MinLowPowerProductionSpeed", ".5"),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[(
                "WALLX",
                &[("Cost", "800"), ("Strength", "800"), ("Wall", "yes")],
            )],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        assert_eq!(rate.charge_ticks("WALLX", 800, 1, 100, 100), 1620);
    }

    #[test]
    fn general_defaults_penalty_min_max_and_multiple_factory() {
        // Only BuildSpeed set: penalty=1, min=.5, max=1, MultipleFactory=1.
        let rules = rate_with(
            &[("BuildSpeed", ".7")],
            &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        // Full power / MF=1 matches material single-factory cadence.
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 100, 100), 486);
        assert_eq!(rate.charge_ticks("GACNST", 800, 5, 100, 100), 486);
        // Low power with default max=1 (not .8): 80/100 → M=0.6 → 810.
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 810);
        // 0/100 → M=clamp(0, .5, 1)=.5 → same floor path as material min=.5 → 972.
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);
    }

    #[test]
    fn low_power_ratio_not_pre_truncated_to_q16() {
        // 80/100 must not introduce an early Q16 truncate of the ratio alone.
        // With pen=1, min=.5, max=1: M = (100·Q16 − 2·Q16·20)/100 = floor(39321.6)=39321.
        let rules = rate_with(
            &[
                ("BuildSpeed", ".7"),
                ("MultipleFactory", "1"),
                ("LowPowerPenaltyModifier", "1"),
                ("MinLowPowerProductionSpeed", ".5"),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 80, 100), 810);
        // 95/100, pen=1, max=1 → M=.9 (unclamped).
        // floor((0.9*800*.699997/.9)/54)*54 = 540 (not 594 from max=.8 clamp).
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 95, 100), 540);
        assert_eq!(rate.charge_ticks("GACNST", 800, 1, 0, 100), 972);
    }

    #[test]
    fn factory_power_near_one_beyond_sixty_four() {
        // MF≈.999 must not force-zero after 64 factories; O(log n) keeps a near-1 product.
        let rules = rate_with(
            &[
                ("BuildSpeed", ".7"),
                ("MultipleFactory", ".999"),
                ("LowPowerPenaltyModifier", "1"),
                ("MinLowPowerProductionSpeed", ".5"),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[("GACNST", &[("Cost", "800"), ("Strength", "800")])],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        let one = rate.charge_ticks("GACNST", 800, 1, 100, 100);
        let many = rate.charge_ticks("GACNST", 800, 80, 100, 100);
        assert_eq!(one, 486);
        // (.999)^79 ≈ 0.924 → T still on the 54 grid and strictly below single-factory.
        assert_eq!(many % 54, 0);
        assert!(many >= 54);
        assert!(many < one);
        // Direct pow: base micro for .999 after Q16 trunc + floor-6dp.
        let base = super::parse_mf_micro(".999").unwrap();
        assert!(base > 0 && base < MICRO);
        let p80 = pow_micro(i128::from(base), 79);
        assert!(p80 > MICRO * 9 / 10);
        assert!(p80 < MICRO);
    }

    #[test]
    fn factory_power_extreme_inputs() {
        let rules = rate_with(
            &[
                ("BuildSpeed", "1"),
                ("MultipleFactory", "2"),
                ("WallBuildSpeedCoefficient", "1"),
                ("LowPowerPenaltyModifier", "0"),
                ("MinLowPowerProductionSpeed", "1"),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[("Y", &[("Cost", "100"), ("Strength", "800")])],
        );
        let rate = rules.build_rate.as_ref().unwrap();
        let saturated = rate.charge_ticks("Y", 100, 10_000, 1, 1);
        assert_eq!(saturated % 54, 0);
        assert!(saturated >= 54);

        // MF=0 → power 0 for n>1 collapses to minimum 54.
        let zero_mf = rate_with(
            &[("BuildSpeed", ".7"), ("MultipleFactory", "0")],
            &[("Z", &[("Cost", "800"), ("Strength", "800")])],
        );
        let zr = zero_mf.build_rate.as_ref().unwrap();
        assert_eq!(zr.charge_ticks("Z", 800, 2, 100, 100), 54);

        // Tiny MF with huge n → 0 product → minimum step, no panic.
        let tiny = rate_with(
            &[("BuildSpeed", ".7"), ("MultipleFactory", ".001")],
            &[("Z", &[("Cost", "800"), ("Strength", "800")])],
        );
        let tr = tiny.build_rate.as_ref().unwrap();
        let t = tr.charge_ticks("Z", 800, u32::MAX, 100, 100);
        assert_eq!(t, 54);
    }

    #[test]
    fn charge_ticks_upper_bounds_saturate() {
        let rules = rate_with(
            &[
                ("BuildSpeed", ".7"),
                ("MultipleFactory", ".8"),
                ("WallBuildSpeedCoefficient", "3"),
                ("LowPowerPenaltyModifier", "1"),
                ("MinLowPowerProductionSpeed", ".5"),
                ("MaxLowPowerProductionSpeed", ".8"),
            ],
            &[("X", &[("Cost", "1"), ("Strength", "800")])],
        );
        let rate = rules.build_rate.as_ref().unwrap();

        // Extreme factory count / cost must not overflow; result stays a 54-multiple.
        let huge_factories = rate.charge_ticks("X", 800, u32::MAX, 100, 100);
        assert_eq!(huge_factories % 54, 0);
        assert!(huge_factories >= 54);

        let huge_cost = rate.charge_ticks("X", u32::MAX, 1, 100, 100);
        assert_eq!(huge_cost % 54, 0);
        assert!(huge_cost >= 54);
        assert_eq!(huge_cost, 54 * 255);

        // MultipleFactory > 1 with huge n saturates instead of panicking.
        let fast = rate_with(
            &[
                ("BuildSpeed", "1"),
                ("MultipleFactory", "2"),
                ("WallBuildSpeedCoefficient", "1"),
                ("LowPowerPenaltyModifier", "0"),
                ("MinLowPowerProductionSpeed", "1"),
                ("MaxLowPowerProductionSpeed", "1"),
            ],
            &[("Y", &[("Cost", "100"), ("Strength", "800")])],
        );
        let fast_rate = fast.build_rate.as_ref().unwrap();
        let saturated = fast_rate.charge_ticks("Y", 100, 10_000, 1, 1);
        assert_eq!(saturated % 54, 0);
        assert!(saturated >= 54);
    }
}
