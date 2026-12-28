//! A ranged attack chooses a firing cell on a ring around the target.
//! The weapon checks the chosen cell; the pathfinder still owns every step.
use super::super::{
    Battle,
    motion::{bearing, displacement},
};

const SWEEP: [i16; 25] = [
    0, 1, -1, 2, -2, 3, -3, 4, -4, 5, -5, 6, -6, 8, -8, 16, -16, 24, -24, 32, -32, 48, -48, 64, -64,
];

impl Battle {
    /// Cell-measured infantry weapon with at least two tiles of reach.
    /// Start half a tile inside weapon range, add the foundation allowance,
    /// then subtract the infantry margin (1.1 tiles) before truncating.
    pub(in crate::battle) fn infantry_firing_cell(
        &mut self,
        ui: usize,
        ti: usize,
        slot: u8,
        range: i32,
        held: Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let u = self.units[ui];
        let t = self.units[ti];
        let (w, h) = self.footprint(t.id).map_or((1, 1), |f| (f.w, f.h));
        let gun = &self.agents[ui].ballistics[usize::from(slot)];
        let (minimum, arc) = (gun.minimum_256, gun.arcing_range());
        let mode = self.agents[ui].mobility;
        let start = self.cell_index(u.x, u.y)?;
        let usable = |b: &mut Self, (x, y): (i32, i32)| {
            if !b.cell_playable(x, y)
                || ((t.x..t.x + w).contains(&x) && (t.y..t.y + h).contains(&y))
            {
                return false;
            }
            let Some((cell, deck)) = b.move_surface(x, y, mode, Some(u.id)) else {
                return false;
            };
            let mark = b.deck_mark(cell, deck && b.high_deck_at(cell));
            if mark != 0 && mark != ui as u32 + 1 {
                return false;
            }
            let z = b
                .terrain_grid()
                .and_then(|g| g.get(x, y))
                .map_or(0, |c| c.surface_z(deck, 0, 0));
            b.vehicle_reach_from(ui, ti, [x * 256, y * 256, z])
                .allows(range, minimum, arc)
                && (start == cell
                    || b.monotone_step((u.x, u.y), (x, y), u.id).is_some()
                    || !b.sealed_goal(start, cell, u.id))
        };
        if let Some(cell) = held
            && usable(self, cell)
        {
            return Some(cell);
        }
        // Positions are relative to the center of cell (0,0). Preserve a
        // half-cell center on even axes until the final grid conversion.
        let cx = t.x * 256 + (w - 1) * 128;
        let cy = t.y * 256 + (h - 1) * 128;
        let ([sx, sy, _], _) = self.surface_position_at(ui);
        let heading = bearing(sx - cx, sy - cy).wrapping_add(128) >> 8;
        let mut radius = range
            .saturating_add((w + h) * 64)
            .saturating_sub(128 + 282)
            .max(256);
        // Skip rings entirely outside the map while preserving the phase.
        let limit = (self.width + self.height) * 256;
        if radius > limit {
            radius = limit - (limit - radius).rem_euclid(256);
        }
        while radius > 204 {
            let mut previous = None;
            for offset in SWEEP {
                let dir = heading.wrapping_add_signed(offset) << 8;
                let (dx, dy) = displacement(dir, radius);
                let cell = (
                    (cx + dx + 128).div_euclid(256),
                    (cy + dy + 128).div_euclid(256),
                );
                if previous == Some(cell) {
                    continue;
                }
                previous = Some(cell);
                if usable(self, cell) {
                    return Some(cell);
                }
            }
            radius -= 256;
        }
        None
    }
}
