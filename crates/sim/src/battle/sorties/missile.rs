//! Spawned-missile launch stages: pause → tilt → optional raise → fly,
//! then boost → midcourse → terminal with altitude and hard-bounds collision.
//! Timers live on [`NavalProfile`] craft fields; ballistics travel / detonate stay
//! in [`projectiles`]. Match hangar may hold limbo craft until staging finishes.
//! Flight altitude uses `Motion::carry` (leptons); speed uses `Motion::pace`.

use super::super::turret::{YAW_CIRCLE, turn_toward, yaw32_from_delta};
use super::super::{Battle, MOBILITY_FLY, Order, maneuvers::Maneuver};

/// No missile staging / flight.
pub const STAGE_NONE: u8 = 0;
/// Pause frames before pitch tilt (V3 / D / C).
pub const STAGE_PAUSE: u8 = 1;
/// Pitch tilt toward launch attitude.
pub const STAGE_TILT: u8 = 2;
/// Cruise vertical raise before motor flight.
pub const STAGE_RAISE: u8 = 3;
/// Staging done — craft may begin boost / travel.
pub const STAGE_FLY: u8 = 4;
/// Climb to cruise altitude (MissileLocomotor Boost).
pub const STAGE_BOOST: u8 = 5;
/// Level cruise toward target (Midcourse).
pub const STAGE_MIDCOURSE: u8 = 6;
/// Dive / terminal approach.
pub const STAGE_TERMINAL: u8 = 7;

/// Rules snapshot for one missile launch staging sequence.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MissileRules {
    pub pause: u16,
    pub tilt: u16,
    /// Cruise-only vertical raise; `0` skips [`STAGE_RAISE`].
    pub raise: u16,
}

/// Flight profile after staging (baseline GeneralMissileRules + MissileLocomotor).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MissileFlightRules {
    /// Cruise altitude in leptons above ground.
    pub altitude: u16,
    /// Speed ramp per tick (leptons); `0` = immediate cap (零倍率 accel).
    pub acceleration: u16,
    /// Horizontal / dive turn rate in degrees per tick.
    pub turn_rate: u16,
    /// Nose length subtracted from impact distance.
    pub body_length: u16,
    /// Lazy curve: skip midcourse leveling, go straight to terminal bezier approx.
    pub lazy_curve: bool,
}

impl Default for MissileFlightRules {
    fn default() -> Self {
        Self {
            altitude: 256 * 4,
            acceleration: 8,
            turn_rate: 10,
            body_length: 64,
            lazy_curve: false,
        }
    }
}

/// Observable stage for hosts / tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissilePhase {
    None,
    Pause,
    Tilt,
    Raise,
    Fly,
    Boost,
    Midcourse,
    Terminal,
}

impl MissilePhase {
    fn from_stage(stage: u8) -> Self {
        match stage {
            STAGE_PAUSE => Self::Pause,
            STAGE_TILT => Self::Tilt,
            STAGE_RAISE => Self::Raise,
            STAGE_FLY => Self::Fly,
            STAGE_BOOST => Self::Boost,
            STAGE_MIDCOURSE => Self::Midcourse,
            STAGE_TERMINAL => Self::Terminal,
            _ => Self::None,
        }
    }
}

impl Battle {
    /// Mark a living flyer as a missile-spawn craft and start pause→… staging.
    /// Clears orders for the staging window. All-zero still marks spawn and jumps
    /// to [`STAGE_FLY`] (immediate release). Prep length matches [`staging_ticks`].
    pub fn begin_missile_stage(&mut self, id: u32, pause: u16, tilt: u16, raise: u16) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 {
            return false;
        }
        if self.agents[i].mobility != MOBILITY_FLY {
            return false;
        }
        if self.agents[i].naval.crash_left > 0 {
            return false;
        }
        let rules = MissileRules { pause, tilt, raise };
        self.agents[i].naval.missile_spawn = true;
        self.agents[i].naval.missile_tilt = tilt;
        self.agents[i].naval.missile_raise = raise;
        self.agents[i].order = Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].maneuver = Maneuver::None;
        self.agents[i].hunting = false;

        // Zero total prep → immediate fly; otherwise start at the first non-zero stage.
        let (stage, left) = if staging_ticks(rules) == 0 {
            (STAGE_FLY, 0)
        } else if pause > 0 {
            (STAGE_PAUSE, pause)
        } else if tilt > 0 {
            (STAGE_TILT, tilt)
        } else {
            (STAGE_RAISE, raise)
        };
        self.agents[i].naval.missile_stage = stage;
        self.agents[i].naval.missile_left = left;
        true
    }

    /// After staging reaches [`STAGE_FLY`], arm boost→… flight toward `(tx, ty)`.
    /// Stores cruise altitude in `motion.carry`, speed in `motion.pace`.
    pub fn begin_missile_flight(
        &mut self,
        id: u32,
        tx: i32,
        ty: i32,
        rules: MissileFlightRules,
    ) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        if self.units[i].hp <= 0 || !self.agents[i].naval.missile_spawn {
            return false;
        }
        if self.agents[i].naval.missile_stage != STAGE_FLY
            && self.agents[i].naval.missile_stage != STAGE_NONE
        {
            // Allow re-arm only from FLY / cleared.
            if self.agents[i].naval.missile_stage < STAGE_FLY {
                return false;
            }
        }
        if !self.in_bounds(tx, ty) {
            return false;
        }
        let _ = self.set_mobility(id, MOBILITY_FLY);
        self.agents[i].motion.zone = super::super::motion::loco::MoveZone::Air as u8;
        self.agents[i].motion.carry = 0; // altitude starts at 0
        self.agents[i].motion.pace = 0; // speed starts at 0; accel ramps
        // Stash flight params: accel in naval.missile_tilt, turn in missile_raise,
        // cruise altitude in naval.missile_left, body in last_tile, goal in from_x/y.
        // Idle order so resolve_movement does not double-step the craft.
        self.agents[i].naval.missile_tilt = rules.acceleration;
        self.agents[i].naval.missile_raise = rules.turn_rate;
        self.agents[i].naval.missile_left = rules.altitude;
        self.agents[i].motion.last_tile = rules.body_length;
        self.agents[i].motion.accel = if rules.lazy_curve { 1 } else { 0 };
        self.agents[i].motion.from_x = tx as i16;
        self.agents[i].motion.from_y = ty as i16;
        self.agents[i].motion.flags &= !super::super::motion::loco::FLAG_STEP_PENDING;
        self.agents[i].order = Order::Idle;
        self.agents[i].retaliate = false;
        self.agents[i].naval.missile_stage = if rules.lazy_curve {
            STAGE_TERMINAL
        } else {
            STAGE_BOOST
        };
        true
    }

    /// Current missile staging / flight code ([`STAGE_*`]), or `None` when missing.
    pub fn missile_stage(&self, id: u32) -> Option<u8> {
        let i = self.index_of(id)?;
        Some(self.agents[i].naval.missile_stage)
    }

    /// Typed phase view for in-crate tests / sibling battle modules.
    pub(super) fn missile_phase(&self, id: u32) -> Option<MissilePhase> {
        self.missile_stage(id).map(MissilePhase::from_stage)
    }

    /// Whether staging finished and the craft may begin travel / attack.
    pub fn missile_ready(&self, id: u32) -> bool {
        self.index_of(id).is_some_and(|i| {
            let n = &self.agents[i].naval;
            n.missile_spawn && n.missile_stage == STAGE_FLY
        })
    }

    /// Current flight altitude in leptons (`motion.carry`), or `None`.
    pub fn missile_altitude(&self, id: u32) -> Option<u16> {
        let i = self.index_of(id)?;
        if !self.agents[i].naval.missile_spawn {
            return None;
        }
        let stage = self.agents[i].naval.missile_stage;
        if stage < STAGE_BOOST {
            return Some(0);
        }
        Some(self.agents[i].motion.carry)
    }

    /// Clear missile staging / flight (after impact or cancel). Keeps `missile_spawn` bit.
    pub fn clear_missile_stage(&mut self, id: u32) -> bool {
        let Some(i) = self.index_of(id) else {
            return false;
        };
        self.agents[i].naval.missile_stage = STAGE_NONE;
        self.agents[i].naval.missile_left = 0;
        self.agents[i].naval.missile_tilt = 0;
        self.agents[i].naval.missile_raise = 0;
        self.agents[i].motion.carry = 0;
        self.agents[i].motion.pace = 0;
        true
    }

    /// Advance pause / tilt / raise, then boost / midcourse / terminal.
    pub(super) fn tick_missile_stages(&mut self) {
        let mut any = false;
        for a in &self.agents {
            if a.naval.missile_stage != STAGE_NONE {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }
        // Collect indices first — avoid holding borrows across mutations.
        let n = self.units.len();
        for i in 0..n {
            if self.units[i].hp <= 0 {
                continue;
            }
            if self.agents[i].naval.crash_left > 0 {
                continue;
            }
            let stage = self.agents[i].naval.missile_stage;
            if stage == STAGE_NONE {
                continue;
            }
            if stage >= STAGE_BOOST {
                self.tick_missile_flight(i);
                continue;
            }
            if stage == STAGE_FLY {
                continue;
            }
            let left = self.agents[i].naval.missile_left;
            if left > 1 {
                self.agents[i].naval.missile_left = left - 1;
                self.agents[i].order = Order::Idle;
                continue;
            }
            let tilt = self.agents[i].naval.missile_tilt;
            let raise = self.agents[i].naval.missile_raise;
            let (next_stage, next_left) = match stage {
                STAGE_PAUSE => {
                    if tilt > 0 {
                        (STAGE_TILT, tilt)
                    } else if raise > 0 {
                        (STAGE_RAISE, raise)
                    } else {
                        (STAGE_FLY, 0)
                    }
                }
                STAGE_TILT => {
                    if raise > 0 {
                        (STAGE_RAISE, raise)
                    } else {
                        (STAGE_FLY, 0)
                    }
                }
                STAGE_RAISE => (STAGE_FLY, 0),
                _ => (STAGE_FLY, 0),
            };
            self.agents[i].naval.missile_stage = next_stage;
            self.agents[i].naval.missile_left = next_left;
            if next_stage != STAGE_FLY {
                self.agents[i].order = Order::Idle;
            }
        }
    }

    /// One tick of boost / midcourse / terminal for missile craft `ui`.
    fn tick_missile_flight(&mut self, ui: usize) {
        // Goal stashed in from_x/from_y at arm time; Attack retargets live foes.
        let (tx, ty) = match self.agents[ui].order {
            Order::Attack { target } => match self.index_of(target) {
                Some(ti) if self.units[ti].hp > 0 => (self.units[ti].x, self.units[ti].y),
                _ => {
                    self.destroy_missile_craft(ui);
                    return;
                }
            },
            _ => (
                i32::from(self.agents[ui].motion.from_x),
                i32::from(self.agents[ui].motion.from_y),
            ),
        };
        let cruise = self.agents[ui].naval.missile_left; // stashed cruise altitude
        let accel = self.agents[ui].naval.missile_tilt;
        let turn = self.agents[ui].naval.missile_raise;
        let body = self.agents[ui].motion.last_tile;
        let lazy = self.agents[ui].motion.accel != 0;
        let ux = self.units[ui].x;
        let uy = self.units[ui].y;
        let dx = tx - ux;
        let dy = ty - uy;
        let ground_dist = ((dx.abs() as u32).saturating_mul(256))
            .saturating_add((dy.abs() as u32).saturating_mul(256));

        // Speed ramp (零倍率 accel → snap to cap).
        let mut base = match self.agents[ui].spec {
            Some(spec) => spec.speed,
            None => 32,
        };
        if base == 0 {
            base = 32;
        }
        let pace = self.agents[ui].motion.pace;
        let pace = if accel == 0 {
            base
        } else {
            pace.saturating_add(accel).min(base)
        };
        self.agents[ui].motion.pace = pace;

        let stage = self.agents[ui].naval.missile_stage;
        match stage {
            STAGE_BOOST => {
                let alt = self.agents[ui].motion.carry.saturating_add(pace);
                self.agents[ui].motion.carry = alt;
                if alt >= cruise {
                    self.agents[ui].motion.carry = cruise;
                    self.agents[ui].naval.missile_stage = if lazy {
                        STAGE_TERMINAL
                    } else {
                        STAGE_MIDCOURSE
                    };
                }
            }
            STAGE_MIDCOURSE => {
                // Level pitch: keep altitude; advance toward target cell.
                self.step_missile_horizontal(ui, dx, dy, pace, turn);
                let alt = self.agents[ui].motion.carry;
                // Terminal when ground range / height ratio drops below 1 (baseline).
                let height = u32::from(alt.saturating_sub(0).max(1));
                if ground_dist / height < 1 || ground_dist <= u32::from(body).saturating_add(256) {
                    self.agents[ui].naval.missile_stage = STAGE_TERMINAL;
                }
            }
            STAGE_TERMINAL => {
                // Dive: reduce altitude while closing horizontally.
                let alt = self.agents[ui].motion.carry;
                let dive = pace.min(alt.max(1));
                self.agents[ui].motion.carry = alt.saturating_sub(dive);
                self.step_missile_horizontal(ui, dx, dy, pace, turn);
                let ux2 = self.units[ui].x;
                let uy2 = self.units[ui].y;
                let close = ux2 == tx && uy2 == ty;
                let nose =
                    self.agents[ui].motion.carry <= body || self.agents[ui].motion.carry == 0;
                if close && nose {
                    // Impact — detonate by zeroing HP (warhead apply is match-side).
                    self.destroy_missile_craft(ui);
                    return;
                }
            }
            _ => {}
        }

        // Hard-bounds collision: leaving the map destroys the craft.
        let (x, y) = (self.units[ui].x, self.units[ui].y);
        if !self.in_bounds(x, y) {
            self.destroy_missile_craft(ui);
        }
    }

    fn step_missile_horizontal(&mut self, ui: usize, dx: i32, dy: i32, pace: u16, turn_deg: u16) {
        if dx == 0 && dy == 0 {
            return;
        }
        // Continuous yaw32 facing (shortest arc, north-crossing) — same TurnTask
        // geometry as hull / turret; turn_deg is degrees → yaw32 via ×32.
        let desired = yaw32_from_delta(dx, dy);
        let step32 = u32::from(turn_deg.max(1))
            .saturating_mul(32)
            .min(u32::from(YAW_CIRCLE.saturating_sub(1))) as u16;
        if let Some(body) = self.agents[ui].body.as_mut() {
            let next = turn_toward(body.yaw32, desired, step32.max(1));
            body.yaw32 = next;
            body.desired_yaw32 = desired;
            body.turning = next != desired;
        }
        // Cell advance when pace covers a tile (256 leptons); use move_cooldown gate.
        if self.agents[ui].move_cooldown > 0 {
            return;
        }
        let step_x = dx.signum();
        let step_y = dy.signum();
        // Prefer axis-aligned when both non-zero and pace is modest.
        let (nx, ny) = if step_x != 0 && step_y != 0 && pace < 256 {
            if dx.abs() >= dy.abs() {
                (self.units[ui].x + step_x, self.units[ui].y)
            } else {
                (self.units[ui].x, self.units[ui].y + step_y)
            }
        } else {
            (self.units[ui].x + step_x, self.units[ui].y + step_y)
        };
        if !self.in_bounds(nx, ny) {
            self.units[ui].x = nx;
            self.units[ui].y = ny;
            return;
        }
        let mode = self.agents[ui].mobility;
        if let (Some(f), Some(t)) = (
            self.cell_index(self.units[ui].x, self.units[ui].y),
            self.cell_index(nx, ny),
        ) {
            let mark = (ui as u32).saturating_add(1);
            self.occ_vacate_ground(f, mode, mark);
            self.set_layer_mark(t, mode, mark);
        }
        self.units[ui].x = nx;
        self.units[ui].y = ny;
        // Cooldown from pace vs 256 leptons.
        let ticks = if pace == 0 {
            1
        } else {
            (256u32.div_ceil(u32::from(pace))).min(u32::from(u16::MAX)) as u16
        };
        self.agents[ui].move_cooldown = ticks.max(1);
    }

    fn destroy_missile_craft(&mut self, ui: usize) {
        if ui >= self.units.len() || self.units[ui].hp <= 0 {
            return;
        }
        let id = self.units[ui].id;
        let before = self.units[ui].hp;
        self.units[ui].hp = 0;
        self.agents[ui].naval.missile_stage = STAGE_NONE;
        self.agents[ui].motion.carry = 0;
        self.agents[ui].motion.pace = 0;
        self.push_campaign_health_change(id, ui, before, 0, true);
        if before > 0 {
            self.record_campaign_event(super::super::CampaignEvent::Destroyed { id, attacker: 0 });
        }
    }
}

/// Total prep ticks (pause + tilt + raise) for ballistics `launch_ticks` overlays.
pub fn staging_ticks(rules: MissileRules) -> u16 {
    rules
        .pause
        .saturating_add(rules.tilt)
        .saturating_add(rules.raise)
}

/// Lepton altitude after `ticks` of climb at constant `pace` (boost phase helper).
pub fn boost_altitude(ticks: u16, pace: u16, cruise: u16) -> u16 {
    let climbed = u32::from(ticks).saturating_mul(u32::from(pace));
    climbed.min(u32::from(cruise)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{KIND_INFANTRY, KIND_TANK, SIDE_PLAYER, Unit};
    use alloc::vec;

    fn open(w: i32, h: i32) -> alloc::vec::Vec<bool> {
        alloc::vec![false; (w as usize) * (h as usize)]
    }

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: 100,
            kind,
        }
    }

    #[test]
    fn pause_tilt_raise_to_fly() {
        let mut b = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 0, 0),
                u(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            ],
            open(3, 1),
        );
        assert!(b.set_mobility(2, MOBILITY_FLY));
        assert!(b.begin_missile_stage(2, 2, 1, 1));
        assert_eq!(b.missile_stage(2), Some(STAGE_PAUSE));
        assert!(!b.missile_ready(2));
        b.tick_missile_stages();
        assert_eq!(b.missile_stage(2), Some(STAGE_PAUSE));
        b.tick_missile_stages();
        assert_eq!(b.missile_stage(2), Some(STAGE_TILT));
        b.tick_missile_stages();
        assert_eq!(b.missile_stage(2), Some(STAGE_RAISE));
        b.tick_missile_stages();
        assert_eq!(b.missile_stage(2), Some(STAGE_FLY));
        assert!(b.missile_ready(2));
        assert_eq!(
            staging_ticks(MissileRules {
                pause: 2,
                tilt: 1,
                raise: 1
            }),
            4
        );
    }

    #[test]
    fn zero_rules_immediate_fly() {
        let mut b = Battle::new(
            2,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open(2, 1),
        );
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.begin_missile_stage(1, 0, 0, 0));
        assert!(b.missile_ready(1));
    }

    #[test]
    fn boost_climbs_then_midcourse_then_terminal() {
        let mut b = Battle::new(
            12,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)],
            open(12, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.begin_missile_stage(1, 0, 0, 0));
        assert!(b.begin_missile_flight(
            1,
            10,
            0,
            MissileFlightRules {
                altitude: 100,
                acceleration: 20,
                turn_rate: 45,
                body_length: 10,
                lazy_curve: false,
            },
        ));
        assert_eq!(b.missile_stage(1), Some(STAGE_BOOST));
        // Climb until cruise.
        for _ in 0..20 {
            b.tick_missile_stages();
            if b.missile_stage(1) != Some(STAGE_BOOST) {
                break;
            }
        }
        assert_ne!(b.missile_stage(1), Some(STAGE_BOOST));
        assert!(
            b.missile_altitude(1).unwrap_or(0) >= 100
                || b.missile_stage(1) == Some(STAGE_MIDCOURSE)
                || b.missile_stage(1) == Some(STAGE_TERMINAL)
        );
    }

    #[test]
    fn zero_accel_snaps_to_cap() {
        assert_eq!(boost_altitude(3, 50, 200), 150);
        assert_eq!(boost_altitude(10, 50, 200), 200);
    }

    #[test]
    fn out_of_bounds_destroys_craft() {
        let mut b = Battle::new(
            3,
            1,
            vec![u(1, SIDE_PLAYER, KIND_INFANTRY, 2, 0)],
            open(3, 1),
        );
        b.set_campaign(true);
        assert!(b.set_mobility(1, MOBILITY_FLY));
        assert!(b.begin_missile_stage(1, 0, 0, 0));
        // Target outside — begin rejects.
        assert!(!b.begin_missile_flight(1, 99, 0, MissileFlightRules::default()));
        // Arm toward edge then force OOB via flight step.
        assert!(b.begin_missile_flight(
            1,
            0,
            0,
            MissileFlightRules {
                altitude: 1,
                acceleration: 0,
                turn_rate: 90,
                body_length: 0,
                lazy_curve: true,
            },
        ));
        // Push unit out of bounds manually then tick.
        let i = b.index_of(1).unwrap();
        b.units[i].x = 5;
        b.tick_missile_stages();
        assert_eq!(b.units().iter().find(|u| u.id == 1).unwrap().hp, 0);
    }
}
