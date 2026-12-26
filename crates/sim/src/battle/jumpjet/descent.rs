//! A casualty keeps the locomotor's final leg, independently of the removed
//! combatant. It cannot acquire targets, reserve cells or be killed twice.

use super::{
    Battle, FlightLeg, HoverStation, InfantryFall, JetHeading, JumpjetProfile, MOBILITY_FLY, Order,
    station::advance_speed,
};
use crate::battle::{airfield::steering::displacement, turret::DriveTurn};

impl Battle {
    pub(in crate::battle) fn begin_infantry_fall(&mut self, ui: usize) -> Option<InfantryFall> {
        // Retain the physical position, thrust and turn before releasing the
        // destination. A reservation can already be in the next cell.
        let mut fall = self.infantry_fall(ui)?;
        let cell = self.hover_cell_at(ui, fall.offset);
        self.disable_hover_orders(ui, cell);

        // Infantry stop before changing mission. This stop and the mission
        // change each ask the locomotor to hold over its present cell.
        self.stop_hover_stride(ui, cell);
        self.agents[ui].ground_guard = None;
        self.agents[ui].motion.parked_guard = false;
        self.disable_hover_orders(ui, cell);

        // The casualty's own blast precedes the weapon contact. Entering
        // the crash then releases the last mission before inertial motion.
        fall.blast_id = self.admit_animation(self.projectiles.infantry_blast_ticks);
        self.disable_hover_orders(ui, cell);
        self.agents[ui].motion.jet_leg = FlightLeg::default();
        Some(fall)
    }

    fn disable_hover_orders(&mut self, ui: usize, cell: (i32, i32)) {
        self.cancel_unit_orders(&[self.units[ui].id]);
        self.clear_maneuver(ui);
        self.set_hover_hold(ui, cell);
        self.stop_hover_stride(ui, cell);
        // Clearing the attack target releases its destination independently
        // of stopping locomotion, including when already hovering in place.
        self.agents[ui].order = Order::Idle;
        self.agents[ui].retaliate = false;
        self.set_hover_hold(ui, cell);
    }

    fn stop_hover_stride(&mut self, ui: usize, cell: (i32, i32)) {
        self.agents[ui].move_cooldown = 0;
        self.agents[ui].motion.stride = 0;
        self.set_hover_hold(ui, cell);
    }

    /// A stop resolves a fresh free infantry spot but cannot move the body
    /// between visits. Keep the final station until the roster is compacted.
    fn set_hover_hold(&mut self, ui: usize, (x, y): (i32, i32)) {
        if self.agents[ui].mobility != MOBILITY_FLY {
            return;
        }
        let unit = self.units[ui];
        let station = if self.cell_index(x, y).is_some_and(|cell| {
            let mark = self.layer_mark(cell, MOBILITY_FLY);
            mark == 0 || mark == ui as u32 + 1
        }) {
            self.hover_spot(x, y).map(|spot| HoverStation {
                dx: (x - unit.x) as i8,
                dy: (y - unit.y) as i8,
                spot,
                pending: false,
            })
        } else {
            self.open_hover_station(ui).map(|s| HoverStation {
                pending: false,
                ..s
            })
        };
        self.agents[ui].motion.guard_station = station;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Drift {
    heading: JetHeading,
    yaw: u16,
    rate: u16,
    velocity: u16,
    demand: u16,
    cruise: u16,
    acceleration: u16,
    elapsed: u32,
    x: i32,
    y: i32,
}

impl Drift {
    pub(super) fn new(leg: FlightLeg, jet: JumpjetProfile, yaw: u16) -> Self {
        let (heading, demand) = if leg.station_heading().is_some() {
            leg.station.flight_state()
        } else if let Some(turn) = leg.turn {
            (turn.heading, leg.cruise)
        } else {
            (JetHeading::new(DriveTurn::heading(yaw)), leg.cruise)
        };
        // A settled hover has no thrust. The approach can still contain its
        // last speed request and the speed used for the final subcell snap.
        let moving = leg.remaining != 0 || (leg.turn.is_some() && leg.velocity != 0);
        Self {
            heading,
            yaw,
            rate: jet.turn_rate,
            velocity: if moving { leg.velocity } else { 0 },
            demand: if moving { demand } else { 0 },
            cruise: leg.cruise,
            acceleration: jet.acceleration,
            elapsed: 0,
            x: 0,
            y: 0,
        }
    }
}

impl InfantryFall {
    /// Move this playback cursor forward to an absolute age in simulation
    /// ticks. Return the planar offset relative to the original cell and the
    /// current body yaw. Repainting the same step never repeats a movement.
    pub fn advance_to(&mut self, age: u32) -> (i32, i32, u16) {
        let touchdown = self.touchdown();
        let (x, y, yaw) = self.drift.advance_to(age, touchdown);
        (
            x.saturating_add(i32::from(self.offset.0)),
            y.saturating_add(i32::from(self.offset.1)),
            yaw,
        )
    }
}

impl Drift {
    pub(super) fn advance_to(&mut self, age: u32, touchdown: u32) -> (i32, i32, u16) {
        let d = self;
        while d.elapsed < age {
            d.elapsed += 1;
            let heading = d.heading.advance_turn();
            d.yaw = DriveTurn::yaw_from_raw(heading);
            d.velocity = advance_speed(d.velocity, d.demand, d.cruise, d.acceleration);
            let (dx, dy) = displacement(heading, i32::from(d.velocity));
            d.x = d.x.saturating_add(dx);
            d.y = d.y.saturating_add(dy);
            // The horizontal step precedes crash steering. Touchdown clears
            // the demand, so momentum is paid down on subsequent visits.
            if d.elapsed <= touchdown {
                d.heading.begin_spin(d.rate);
                if d.elapsed == touchdown {
                    d.demand = 0;
                }
            } else if d.velocity == 0 && d.heading.aligned() {
                d.elapsed = age;
            }
        }
        (d.x, d.y, d.yaw)
    }
}
