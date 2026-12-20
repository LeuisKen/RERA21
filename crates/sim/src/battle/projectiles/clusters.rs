//! Projectile contact, presentation offset and cluster placement share the
//! scenario stream. Only the contact coordinate participates in damage.
use super::{Battle, Flight, ImpactCollision, WAVE_SCALE, phase_wave};

impl Battle {
    fn radial_point(&self, point: [i32; 3], distance: i64, direction: u8) -> [i32; 3] {
        let phase = usize::from(direction) * 32;
        let (sin, cos) = phase_wave(phase);
        let x = point[0].saturating_add((sin * distance).div_euclid(WAVE_SCALE) as i32);
        let y = point[1].saturating_add((-cos * distance).div_euclid(WAVE_SCALE) as i32);
        if self
            .cell_index((x + 128).div_euclid(256), (y + 128).div_euclid(256))
            .is_some()
        {
            [x, y, point[2]]
        } else {
            point
        }
    }

    pub(super) fn resolve_clusters(&mut self, mut flight: Flight) {
        let count = flight.cluster.unwrap_or(1);
        let origin = if flight.inviso || count > 1 {
            flight
                .missile
                .map(|m| m.position)
                .or(flight.contact_point)
                .unwrap_or_else(|| {
                    let (x, y, _) = self.impact_cell(&flight);
                    let ti = self.index_of(flight.to_id).filter(|&i| {
                        self.unit_covers_cell(i, x, y) && flight.collision != ImpactCollision::Wall
                    });
                    self.missile_target(ti, x, y)
                })
        } else {
            [0; 3]
        };
        let mut point = origin;
        for cluster in 0..count {
            if cluster != 0 {
                // Each subsequent hit uses the original impact as its centre.
                flight.missile = None;
                flight.to_id = 0;
                flight.contact_point = Some(point);
                flight.aim_x = (point[0] + 128).div_euclid(256);
                flight.aim_y = (point[1] + 128).div_euclid(256);
                flight.collision = ImpactCollision::None;
            }
            let index = self.projectiles.impacts.len();
            let first = self.combat_visuals.len();
            self.detonate_flight(flight);
            // Record the actual insertion point before this cluster's impact
            // animation. Later detonations can remove more earlier vehicles.
            let p = &mut self.projectiles;
            for event in &self.combat_visuals[first..] {
                if event.kind == crate::battle::CombatVisualKind::VehicleDeath {
                    p.wreckage
                        .push((event.target, p.flights.len() + p.animations.len()));
                }
            }
            if flight.inviso {
                let direction = self.scenario_rng.next_u32() as u8;
                let position = self.radial_point(point, 32, direction);
                self.projectiles.impacts[index].effect.projectile_position = Some(position);
            }
            self.admit_impact(index);
            if flight.cluster.is_some() {
                // The loop rolls the next coordinate after every detonation,
                // including the final one. The direction uses a raw low byte.
                let distance = self.scenario_rng.range(256..=512);
                let direction = self.scenario_rng.next_u32() as u8;
                if cluster + 1 < count {
                    point = self.radial_point(origin, i64::from(distance), direction);
                }
            }
        }
    }
}
