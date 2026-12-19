//! Independent vehicle / building turret aim and fire gating for [`Battle`].
//! Parent owns `Agent::turret`, aims before `resolve_combat`, turns after, and
//! updates body yaw on cell steps. Callers bind via [`Battle::configure_turret`] /
//! [`Battle::seed_turret`]; units without a turret keep legacy fire behaviour.

use super::{Battle, Order};

/// Full circle in 1/32-degree units (360° × 32).
pub(super) const YAW_CIRCLE: u16 = 11_520;
/// Ordinary aim gate: strictly less than 11.25°.
const GATE_NORMAL: u16 = 360;
/// Guided (projectile ROT ≠ 0) aim gate: strictly less than 45°.
const GATE_GUIDED: u16 = 1_440;
/// Degrees → yaw32.
const YAW_PER_DEG: u16 = 32;

/// Live turret state for one agent. Absent ⇒ no facing gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Turret {
    /// Hull facing; only advances on displacement (or seed).
    pub body_yaw32: u16,
    /// Current barrel / turret facing.
    pub yaw32: u16,
    /// Aim target for this tick (body when idle / no valid foe).
    pub desired_yaw32: u16,
    /// Max turn per tick in yaw32; `0` snaps instantly after the fire check.
    pub step32: u16,
    /// Per weapon slot: projectile ROT ≠ 0 ⇒ guided gate.
    pub guided: [bool; 2],
    /// Per weapon slot: omni-fire skips the aim gate.
    pub omni: [bool; 2],
}

impl Battle {
    /// Bind independent turret turn / gate flags on a living unit.
    /// Does not change HP, weapons, or `Unit` / `UnitSpec`. Default facing is north (0)
    /// until [`Battle::seed_turret`] or a move updates the hull.
    pub fn configure_turret(
        &mut self,
        id: u32,
        step32: u16,
        guided: [bool; 2],
        omni: [bool; 2],
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        match self.agents[i].turret.as_mut() {
            Some(tur) => {
                tur.step32 = step32;
                tur.guided = guided;
                tur.omni = omni;
            }
            None => {
                self.agents[i].turret = Some(Turret {
                    body_yaw32: 0,
                    yaw32: 0,
                    desired_yaw32: 0,
                    step32,
                    guided,
                    omni,
                });
            }
        }
        true
    }

    /// Tick-0 only: set hull and turret from map facing byte `0..=255`.
    /// That byte is a 256-step full circle (not degrees, not octants): `yaw32 = raw × 45`.
    /// Requires a prior [`Battle::configure_turret`].
    pub fn seed_turret(&mut self, id: u32, raw: u8) -> bool {
        if self.tick != 0 {
            return false;
        }
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        let Some(tur) = self.agents[i].turret.as_mut() else {
            return false;
        };
        let yaw = yaw32_from_raw_facing(raw);
        tur.body_yaw32 = yaw;
        tur.yaw32 = yaw;
        tur.desired_yaw32 = yaw;
        true
    }

    /// Absolute turret facing in yaw32 (`0` north; west/south/east = `90°/180°/270° × 32`).
    pub fn turret_yaw32(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        self.agents.get(i)?.turret.map(|t| t.yaw32)
    }

    /// Set desired facing from Attack/Guard target, or return to hull when idle / invalid.
    /// Runs once per tick before combat so the fire gate sees pre-turn facing.
    pub(super) fn aim_turrets(&mut self) {
        for ui in 0..self.units.len() {
            if self.agents[ui].turret.is_none() {
                continue;
            }
            if self.units[ui].hp <= 0 {
                continue;
            }
            let body = self.agents[ui].turret.map(|t| t.body_yaw32).unwrap_or(0);
            let next = match self.agents[ui].order {
                Order::Attack { target } | Order::Guard { target } => match self.index_of(target) {
                    Some(ti)
                        if self.units[ti].hp > 0
                            && self.hostile(self.units[ui].side, self.units[ti].side) =>
                    {
                        let dx = self.units[ti].x - self.units[ui].x;
                        let dy = self.units[ti].y - self.units[ui].y;
                        if dx == 0 && dy == 0 {
                            None
                        } else {
                            Some(yaw32_from_delta(dx, dy))
                        }
                    }
                    _ => Some(body),
                },
                Order::Idle | Order::Move { .. } => Some(body),
            };
            if let (Some(yaw), Some(tur)) = (next, self.agents[ui].turret.as_mut()) {
                tur.desired_yaw32 = yaw;
            }
        }
    }

    /// One shortest-arc step (or instant snap when `step32 == 0`) after the fire check.
    pub(super) fn turn_turrets(&mut self) {
        for ui in 0..self.units.len() {
            let Some(tur) = self.agents[ui].turret.as_mut() else {
                continue;
            };
            if self.units[ui].hp <= 0 {
                continue;
            }
            tur.yaw32 = turn_toward(tur.yaw32, tur.desired_yaw32, tur.step32);
        }
    }

    /// Update hull facing after a successful cell step (`dx`,`dy` of that step).
    pub(super) fn note_turret_body_step(&mut self, ui: usize, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        let Some(tur) = self.agents[ui].turret.as_mut() else {
            return;
        };
        // TODO(compat): hull yaw updates on cell commit only; replace when
        // sub-cell locomotor facing is part of the battle kernel.
        tur.body_yaw32 = yaw32_from_delta(dx, dy);
    }

    /// Fire-aim gate for a selected engage pair. No turret / omni ⇒ allow.
    /// Uses plain absolute yaw difference (not modular arc). Cooldown still tracks aim.
    pub(super) fn turret_may_fire(&self, ui: usize, ti: usize) -> bool {
        let Some(tur) = self.agents[ui].turret else {
            return true;
        };
        let Some((slot, _)) = self.select_engage_weapon(ui, ti) else {
            return true;
        };
        let slot = usize::from(slot.min(1));
        if tur.omni[slot] {
            return true;
        }
        let gate = if tur.guided[slot] {
            GATE_GUIDED
        } else {
            GATE_NORMAL
        };
        plain_abs_yaw(tur.desired_yaw32, tur.yaw32) < gate
    }
}

/// Map facing `0..=255` → yaw32. Full 256-step circle: `yaw32 = raw × 45` (not `× 32`).
fn yaw32_from_raw_facing(raw: u8) -> u16 {
    u16::from(raw) * 45
}

/// Target / step facing: `(-round(atan2(dy,dx)°) - 90)` normalized, in yaw32.
pub(super) fn yaw32_from_delta(dx: i32, dy: i32) -> u16 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    let world = atan2_deg_rounded(dy, dx);
    let facing = (-world - 90).rem_euclid(360) as u16;
    facing.wrapping_mul(YAW_PER_DEG) % YAW_CIRCLE
}

fn plain_abs_yaw(a: u16, b: u16) -> u16 {
    a.abs_diff(b)
}

/// Shortest-arc turn: snap when arc `< step`; 180° ties go positive; `step == 0` snaps.
fn turn_toward(facing: u16, desired: u16, step32: u16) -> u16 {
    let facing = facing % YAW_CIRCLE;
    let desired = desired % YAW_CIRCLE;
    if facing == desired {
        return facing;
    }
    if step32 == 0 {
        return desired;
    }
    let cw = (desired + YAW_CIRCLE - facing) % YAW_CIRCLE;
    let ccw = (facing + YAW_CIRCLE - desired) % YAW_CIRCLE;
    let min_arc = cw.min(ccw);
    if min_arc < step32 {
        return desired;
    }
    if cw <= ccw {
        (facing + step32) % YAW_CIRCLE
    } else {
        (facing + YAW_CIRCLE - step32) % YAW_CIRCLE
    }
}

/// `round(atan2(y,x)` in degrees) matching ECMAScript `Math.round` on the degree value.
fn atan2_deg_rounded(y: i32, x: i32) -> i32 {
    if x == 0 && y == 0 {
        return 0;
    }
    let ax = i64::from(x.unsigned_abs());
    let ay = i64::from(y.unsigned_abs());
    let a = if ax == 0 {
        90
    } else {
        // Half-degree gate for rounded degree `n`: tan((2n−1)/2°) ≤ ay/ax < tan((2n+1)/2°).
        // Binary-search the smallest `n` whose upper half-boundary exceeds ay/ax.
        let mut lo = 0i32;
        let mut hi = 90i32;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if mid < 90 && ratio_ge(ay, ax, (2 * mid + 1) as usize) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    };
    if x > 0 {
        if y >= 0 { a } else { -a }
    } else if x < 0 {
        if y >= 0 { 180 - a } else { -180 + a }
    } else if y > 0 {
        90
    } else {
        -90
    }
}

/// cos(k/2°) via complementary sin: cos θ = sin(90° − θ) ⇒ index `180 − half`.
#[inline]
fn cos_half(half: usize) -> i64 {
    SIN_HALF[180 - half]
}

/// `ay/ax >= tan(half_deg_index / 2)` using only [`SIN_HALF`].
fn ratio_ge(ay: i64, ax: i64, half: usize) -> bool {
    let s = SIN_HALF[half];
    let c = cos_half(half);
    i128::from(ay) * i128::from(c) >= i128::from(ax) * i128::from(s)
}

/// sin(k/2 °) × 10^12 for k = 0..=180 (half-degree samples for round(atan2) gates).
const SIN_HALF: [i64; 181] = [
    0,
    8_726_535_498,
    17_452_406_437,
    26_176_948_308,
    34_899_496_703,
    43_619_387_365,
    52_335_956_243,
    61_048_539_535,
    69_756_473_744,
    78_459_095_728,
    87_155_742_748,
    95_845_752_520,
    104_528_463_268,
    113_203_213_768,
    121_869_343_405,
    130_526_192_220,
    139_173_100_960,
    147_809_411_130,
    156_434_465_040,
    165_047_605_861,
    173_648_177_667,
    182_235_525_492,
    190_808_995_377,
    199_367_934_417,
    207_911_690_818,
    216_439_613_938,
    224_951_054_344,
    233_445_363_856,
    241_921_895_600,
    250_380_004_054,
    258_819_045_103,
    267_238_376_078,
    275_637_355_817,
    284_015_344_704,
    292_371_704_723,
    300_705_799_504,
    309_016_994_375,
    317_304_656_405,
    325_568_154_457,
    333_806_859_234,
    342_020_143_326,
    350_207_381_259,
    358_367_949_545,
    366_501_226_724,
    374_606_593_416,
    382_683_432_365,
    390_731_128_489,
    398_749_068_925,
    406_736_643_076,
    414_693_242_656,
    422_618_261_741,
    430_511_096_808,
    438_371_146_789,
    446_197_813_110,
    453_990_499_740,
    461_748_613_235,
    469_471_562_786,
    477_158_760_260,
    484_809_620_246,
    492_423_560_103,
    500_000_000_000,
    507_538_362_961,
    515_038_074_910,
    522_498_564_716,
    529_919_264_233,
    537_299_608_347,
    544_639_035_015,
    551_936_985_312,
    559_192_903_471,
    566_406_236_925,
    573_576_436_351,
    580_702_955_711,
    587_785_252_292,
    594_822_786_751,
    601_815_023_152,
    608_761_429_009,
    615_661_475_326,
    622_514_636_638,
    629_320_391_050,
    636_078_220_278,
    642_787_609_687,
    649_448_048_330,
    656_059_028_991,
    662_620_048_216,
    669_130_606_359,
    675_590_207_616,
    681_998_360_062,
    688_354_575_694,
    694_658_370_459,
    700_909_264_300,
    707_106_781_187,
    713_250_449_154,
    719_339_800_339,
    725_374_371_012,
    731_353_701_619,
    737_277_336_810,
    743_144_825_477,
    748_955_720_789,
    754_709_580_223,
    760_405_965_600,
    766_044_443_119,
    771_624_583_388,
    777_145_961_457,
    782_608_156_852,
    788_010_753_607,
    793_353_340_291,
    798_635_510_047,
    803_856_860_617,
    809_016_994_375,
    814_115_518_356,
    819_152_044_289,
    824_126_188_622,
    829_037_572_555,
    833_885_822_067,
    838_670_567_945,
    843_391_445_813,
    848_048_096_156,
    852_640_164_354,
    857_167_300_702,
    861_629_160_442,
    866_025_403_784,
    870_355_695_940,
    874_619_707_139,
    878_817_112_662,
    882_947_592_859,
    887_010_833_178,
    891_006_524_188,
    894_934_361_602,
    898_794_046_299,
    902_585_284_350,
    906_307_787_037,
    909_961_270_877,
    913_545_457_643,
    917_060_074_385,
    920_504_853_452,
    923_879_532_511,
    927_183_854_567,
    930_417_567_982,
    933_580_426_497,
    936_672_189_248,
    939_692_620_786,
    942_641_491_092,
    945_518_575_599,
    948_323_655_206,
    951_056_516_295,
    953_716_950_748,
    956_304_755_963,
    958_819_734_868,
    961_261_695_938,
    963_630_453_209,
    965_925_826_289,
    968_147_640_378,
    970_295_726_276,
    972_369_920_398,
    974_370_064_785,
    976_296_007_120,
    978_147_600_734,
    979_924_704_621,
    981_627_183_448,
    983_254_907_564,
    984_807_753_012,
    986_285_601_537,
    987_688_340_595,
    989_015_863_362,
    990_268_068_742,
    991_444_861_374,
    992_546_151_641,
    993_571_855_677,
    994_521_895_368,
    995_396_198_367,
    996_194_698_092,
    996_917_333_733,
    997_564_050_260,
    998_134_798_422,
    998_629_534_755,
    999_048_221_582,
    999_390_827_019,
    999_657_324_976,
    999_847_695_156,
    999_961_923_064,
    1_000_000_000_000,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, MOBILITY_FLY, SIDE_ENEMY, SIDE_PLAYER, TARGETS_AIR,
        TARGETS_GROUND, Unit, UnitSpec, WeaponSpec, default_hp,
    };
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn armed(range_cells: i32, damage: i32, rof: u16) -> UnitSpec {
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_GROUND,
            range_256: range_cells * 256,
            damage,
            rof,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    fn dual_ground_air() -> UnitSpec {
        UnitSpec {
            max_hp: 240,
            targets: TARGETS_GROUND,
            range_256: 6 * 256,
            damage: 10,
            rof: 20,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: Some(WeaponSpec {
                targets: TARGETS_AIR,
                range_256: 6 * 256,
                damage: 10,
                rof: 20,
                verses: [1000; 11],
            }),
        }
    }

    fn unarmed() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: TARGETS_GROUND,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    /// ROT 8 → step32 = 8 × 45 = 360 (11.25° per tick).
    const STEP_ROT8: u16 = 8 * 45;

    #[test]
    fn ordinary_rot8_south_fires_on_t17() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);

        b.tick();
        assert_eq!(b.turret_yaw32(1), Some(360), "T1 end 11.25°");
        assert!(b.shots().is_empty());

        for _ in 0..7 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(8 * 360), "T8 end 90°");
        assert!(b.shots().is_empty());

        for _ in 0..8 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(16 * 360), "T16 end 180°");
        assert!(b.shots().is_empty(), "T16 aimed but must not fire yet");

        b.tick();
        assert_eq!(b.turret_yaw32(1), Some(16 * 360));
        assert_eq!(b.shots().len(), 1, "T17 ordinary first shot");
        assert_eq!(b.shots()[0].from, 1);
        assert_eq!(b.shots()[0].to, 2);
    }

    #[test]
    fn guided_rot8_south_fires_on_t14() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [true, false], [false, false]));
        b.attack(&[1], 2);

        for _ in 0..13 {
            b.tick();
            assert!(b.shots().is_empty());
        }
        b.tick();
        assert_eq!(b.shots().len(), 1, "guided T14 may fire");
        assert_eq!(b.turret_yaw32(1), Some(14 * 360));
    }

    #[test]
    fn non_octant_delta_sets_exact_desired_yaw() {
        assert_eq!(yaw32_from_delta(0, 1), 180 * 32);
        assert_eq!(yaw32_from_delta(2, 1), 243 * 32);
        assert_eq!(yaw32_from_delta(5, 2), 248 * 32);
        assert_eq!(yaw32_from_delta(1, 0), 270 * 32);
        assert_eq!(yaw32_from_delta(-1, 0), 90 * 32);

        let mut b = Battle::new(
            8,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 3, 2),
            ],
            open_map(8, 4),
        );
        assert!(b.configure(1, armed(6, 1, 40)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);
        // Aim only: desired 243°; short arc from 0 is negative → first step 11160.
        b.aim_turrets();
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.desired_yaw32, 243 * 32);
        b.turn_turrets();
        assert_eq!(b.turret_yaw32(1), Some(11_160));
    }

    #[test]
    fn raw_facing_byte_is_256_circle_not_octant() {
        assert_eq!(yaw32_from_raw_facing(0), 0);
        assert_eq!(yaw32_from_raw_facing(64), 64 * 45); // 2880 = 90°
        assert_eq!(yaw32_from_raw_facing(128), 128 * 45); // 5760 = 180°
        assert_eq!(yaw32_from_raw_facing(192), 192 * 45); // 8640 = 270°
        assert_eq!(yaw32_from_raw_facing(255), 11_475);
        // Octant mistake would map raw 2 → 90°; correct map is 90 yaw32 only.
        assert_eq!(yaw32_from_raw_facing(2), 90);
        assert_ne!(yaw32_from_raw_facing(2), 90u16 * 32);
    }

    #[test]
    fn short_arc_across_zero_is_continuous() {
        // From 11160 toward 360°, short arc is +720 and crosses 0.
        assert_eq!(turn_toward(11_160, 360, STEP_ROT8), 0);
        assert_eq!(turn_toward(0, 360, STEP_ROT8), 360);
        // Negative short arc from east-of-north toward west-of-north crosses 0.
        let desired = YAW_CIRCLE - 100;
        assert_eq!(turn_toward(400, desired, STEP_ROT8), 40);
        assert_eq!(turn_toward(40, desired, STEP_ROT8), desired);
    }

    #[test]
    fn dual_weapon_omni_secondary_skips_gate() {
        let mut b = Battle::new(
            6,
            4,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 3),
            ],
            open_map(6, 4),
        );
        assert!(b.configure(1, dual_ground_air()));
        assert!(b.configure(2, unarmed()));
        assert!(b.set_mobility(2, MOBILITY_FLY));
        // Primary needs aim; secondary (AA) is omni.
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, true]));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1, "omni secondary fires without waiting");
        assert_eq!(b.turret_yaw32(1), Some(360), "still turns after the check");
    }

    #[test]
    fn cooldown_still_tracks_new_bearing() {
        let mut b = Battle::new(
            5,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 2, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 4),
            ],
            open_map(5, 6),
        );
        assert!(b.configure(1, armed(6, 10, 20)));
        assert!(b.configure(2, unarmed()));
        // Instant snap so the first shot lands on T2 (judge then snap).
        assert!(b.configure_turret(1, 0, [false, false], [false, false]));
        b.attack(&[1], 2);
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.turret_yaw32(1), Some(180 * 32));
        b.tick();
        assert_eq!(b.shots().len(), 1);
        let ai = b.index_of(1).unwrap();
        assert!(b.agents[ai].cooldown > 0);

        // Shift target east while cooling; turret must keep tracking.
        let ti = b.index_of(2).unwrap();
        b.units[ti].x = 4;
        b.tick();
        assert!(b.shots().is_empty(), "cooldown must block fire");
        assert_eq!(
            b.turret_yaw32(1),
            Some(yaw32_from_delta(2, 3)),
            "cooldown still tracks"
        );
    }

    #[test]
    fn idle_returns_turret_to_body() {
        // Unarmed foe stays present; base_ai off so Idle player tanks do not re-Guard.
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.attack(&[1], 2);
        for _ in 0..8 {
            b.tick();
        }
        assert_eq!(b.turret_yaw32(1), Some(90 * 32));
        b.stop(&[1]);
        assert!(b.order_idle(1));
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        // Body still north; shortest arc from 90° is negative.
        b.tick();
        assert!(b.order_idle(1), "must stay idle without auto re-lock");
        assert_eq!(b.turret_yaw32(1), Some(7 * 360));
        for _ in 0..7 {
            b.tick();
        }
        assert!(b.order_idle(1));
        assert!(b.units().iter().any(|u| u.id == 2 && u.hp > 0));
        assert_eq!(b.turret_yaw32(1), Some(0));
    }

    #[test]
    fn zero_step_snaps_after_gate() {
        let mut b = Battle::new(
            3,
            6,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 5),
            ],
            open_map(3, 6),
        );
        assert!(b.configure(1, armed(6, 10, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, 0, [false, false], [false, false]));
        b.attack(&[1], 2);
        b.tick();
        assert!(b.shots().is_empty());
        assert_eq!(b.turret_yaw32(1), Some(180 * 32), "0 ROT snaps after check");
        b.tick();
        assert_eq!(b.shots().len(), 1);
    }

    #[test]
    fn seed_turret_tick0_sets_body_and_barrel() {
        // A second living side is required: one-side Battle::new auto-wins and
        // tick() would not advance, so the post-tick seed gate could not be tested.
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 2, 2),
            ],
            open_map(3, 3),
        );
        assert!(
            b.configure(2, unarmed()),
            "foe present only to keep the match open"
        );
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        // Raw 128 → 180° south (not octant index 4).
        assert!(b.seed_turret(1, 128));
        assert_eq!(b.turret_yaw32(1), Some(128 * 45));
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, 180 * 32);
        assert_eq!(b.tick_count(), 0);
        assert_eq!(b.winner(), None);
        b.tick();
        assert_eq!(b.tick_count(), 1);
        assert!(!b.seed_turret(1, 64), "seed only on tick 0");
        assert_eq!(
            b.turret_yaw32(1),
            Some(128 * 45),
            "idle seed facing must hold"
        );
    }

    #[test]
    fn without_turret_fires_immediately() {
        let mut b = Battle::new(
            3,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(3, 3),
        );
        assert!(b.configure(1, armed(4, 10, 30)));
        assert!(b.configure(2, unarmed()));
        b.attack(&[1], 2);
        b.tick();
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.turret_yaw32(1), None);
    }

    #[test]
    fn body_follows_displacement_only() {
        let mut b = Battle::new(
            6,
            3,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 1, 1),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 5, 1),
            ],
            open_map(6, 3),
        );
        assert!(b.configure(1, armed(1, 0, 30)));
        assert!(b.configure(2, unarmed()));
        assert!(b.configure_turret(1, STEP_ROT8, [false, false], [false, false]));
        b.move_to(&[1], 3, 1);
        b.tick();
        let tur = b.agents[b.index_of(1).unwrap()].turret.unwrap();
        assert_eq!(tur.body_yaw32, 270 * 32, "step east faces east");
    }
}
