//! Explored-cell shroud for one battle session (FogOfWar=no: explored stays lit).
//! Encodes only when revision changes; filters enemy visibility at the match boundary.

use base64::Engine;
use serde::Serialize;

use crate::mission::SightEffect;

const SIDE_PLAYER: u8 = 0;
const SIDE_ALLY: u8 = 2;
const DEFAULT_SIGHT: u16 = 1;

/// Wire DTO attached to every shroud-enabled battle response.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VisionDto {
    pub width: i32,
    pub height: i32,
    pub revision: u32,
    pub bits: String,
}

/// One living friendly (player / vision-sharing ally) that can uncover cells.
#[derive(Clone, Copy)]
pub struct SightSource {
    pub x: i32,
    pub y: i32,
    pub radius: i32,
    pub footprint_w: i32,
    pub footprint_h: i32,
}

/// Session-local explored map. Does not touch sim state.
#[derive(Clone)]
pub struct VisionState {
    width: i32,
    height: i32,
    explored: Vec<bool>,
    revision: u32,
    bits: String,
}

impl VisionState {
    pub fn new(width: i32, height: i32) -> Self {
        let cells = cells_len(width, height);
        let mut state = Self {
            width,
            height,
            explored: vec![false; cells],
            revision: 0,
            bits: String::new(),
        };
        state.reencode();
        state
    }

    #[cfg(test)]
    pub fn revision(&self) -> u32 {
        self.revision
    }

    pub fn is_explored(&self, x: i32, y: i32) -> bool {
        match self.index(x, y) {
            Some(i) => self.explored[i],
            None => false,
        }
    }

    pub fn dto(&self) -> VisionDto {
        VisionDto {
            width: self.width,
            height: self.height,
            revision: self.revision,
            bits: self.bits.clone(),
        }
    }

    /// Merge a campaign / script sight effect. Bumps revision only on change.
    pub fn apply_effect(&mut self, effect: SightEffect) {
        let changed = match effect {
            SightEffect::RevealAll => self.set_all(true),
            SightEffect::Reset => self.set_all(false),
            SightEffect::Reveal { x, y, radius } => self.paint_disk(x, y, radius, true),
            SightEffect::Hide { x, y, radius } => self.paint_disk(x, y, radius, false),
        };
        if changed {
            self.bump();
        }
    }

    /// Refresh live sight from side-0 and vision-sharing allies (footprint + radius).
    pub fn refresh_from(&mut self, sources: &[SightSource]) {
        let mut changed = false;
        for source in sources {
            let radius = source.radius.max(0);
            let fw = source.footprint_w.max(1);
            let fh = source.footprint_h.max(1);
            for oy in 0..fh {
                for ox in 0..fw {
                    let cx = source.x.saturating_add(ox);
                    let cy = source.y.saturating_add(oy);
                    if self.paint_disk(cx, cy, radius, true) {
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.bump();
        }
    }

    fn bump(&mut self) {
        self.revision = self.revision.saturating_add(1);
        self.reencode();
    }

    fn reencode(&mut self) {
        self.bits = encode_explored_bits(&self.explored);
    }

    fn set_all(&mut self, value: bool) -> bool {
        let mut changed = false;
        for cell in &mut self.explored {
            if *cell != value {
                *cell = value;
                changed = true;
            }
        }
        changed
    }

    fn paint_disk(&mut self, cx: i32, cy: i32, radius: i32, value: bool) -> bool {
        let radius = radius.max(0);
        let mut changed = false;
        // Bounding square first (r=0 → centre cell only), then Euclidean filter.
        let min_x = cx.saturating_sub(radius).max(0);
        let max_x = cx.saturating_add(radius).min(self.width.saturating_sub(1));
        let min_y = cy.saturating_sub(radius).max(0);
        let max_y = cy.saturating_add(radius).min(self.height.saturating_sub(1));
        if min_x > max_x || min_y > max_y {
            return false;
        }
        // dx²+dy² <= r²+1 (r=1 keeps the 8-neighbourhood). u64 avoids overflow on huge r.
        let r = u64::from(u32::try_from(radius).unwrap_or(0));
        let limit = r.saturating_mul(r).saturating_add(1);
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = u64::from(x.abs_diff(cx));
                let dy = u64::from(y.abs_diff(cy));
                let dist_sq = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
                if dist_sq > limit {
                    continue;
                }
                if let Some(i) = self.index(x, y) {
                    if self.explored[i] != value {
                        self.explored[i] = value;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        let width = self.width as usize;
        let x = x as usize;
        let y = y as usize;
        y.checked_mul(width).and_then(|row| row.checked_add(x))
    }
}

/// Whether this living unit contributes live sight under FogOfWar=no sharing rules.
pub fn shares_live_sight(side: u8) -> bool {
    side == SIDE_PLAYER || side == SIDE_ALLY
}

pub fn sight_radius(sight: Option<u16>) -> i32 {
    i32::from(sight.unwrap_or(DEFAULT_SIGHT))
}

/// STANDARD base64, row-major `y*width+x`, LSB-first within each byte, padded.
fn encode_explored_bits(explored: &[bool]) -> String {
    let bytes_len = explored.len().div_ceil(8);
    let mut raw = vec![0u8; bytes_len];
    for (i, &on) in explored.iter().enumerate() {
        if on {
            raw[i / 8] |= 1 << (i % 8);
        }
    }
    base64::engine::general_purpose::STANDARD.encode(raw)
}

fn cells_len(width: i32, height: i32) -> usize {
    let w = usize::try_from(width.max(0)).unwrap_or(0);
    let h = usize::try_from(height.max(0)).unwrap_or(0);
    w.saturating_mul(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{BattleResponse, BattleSession};
    use crate::mission::SightEffect;
    use serde_json::json;

    fn handle(session: &mut BattleSession, value: &serde_json::Value) -> BattleResponse {
        session.handle(&serde_json::to_vec(value).unwrap())
    }

    fn shroud_start(player: (i32, i32), enemy: (i32, i32), sight: u16) -> serde_json::Value {
        json!({
            "op": "start",
            "profileId": "ra2",
            "shroud": true,
            "width": 12,
            "height": 10,
            "blocked": [],
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": player.0, "y": player.1, "hp": 100, "sight": sight},
                {"id": 2, "side": 1, "kind": 0, "x": enemy.0, "y": enemy.1, "hp": 100}
            ]
        })
    }

    fn decode_bits(bits: &str, cells: usize) -> Vec<bool> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(bits.as_bytes())
            .expect("valid base64");
        assert_eq!(raw.len(), cells.div_ceil(8));
        let mut out = vec![false; cells];
        for (i, cell) in out.iter_mut().enumerate() {
            *cell = (raw[i / 8] >> (i % 8)) & 1 != 0;
        }
        out
    }

    #[test]
    fn shroud_hides_enemy_and_rejects_attack_until_revealed() {
        let mut session = BattleSession::new();
        // Sight 1 around (1,1) cannot reach enemy at (10,8).
        let started = handle(&mut session, &shroud_start((1, 1), (10, 8), 1));
        let BattleResponse::State { units, vision, .. } = &started else {
            panic!("expected state, got {started:?}");
        };
        assert!(vision.is_some());
        assert!(units.iter().any(|u| u.id == 1));
        assert!(units.iter().all(|u| u.id != 2));
        assert_eq!(
            handle(
                &mut session,
                &json!({"op": "attack", "ids": [1], "target": 2})
            ),
            BattleResponse::error("invalid_request")
        );

        // Walk into range: sight 2 from (8,7) covers (10,8) (dx²+dy²=5 <= 2²+1).
        assert!(matches!(
            handle(
                &mut session,
                &json!({"op": "move", "ids": [1], "x": 8, "y": 7})
            ),
            BattleResponse::State { .. }
        ));
        // Movement is async in sim; place a fresh session with player already adjacent.
        let mut near = BattleSession::new();
        let visible = handle(&mut near, &shroud_start((8, 7), (10, 8), 2));
        let BattleResponse::State { units, .. } = &visible else {
            panic!("expected state, got {visible:?}");
        };
        assert!(units.iter().any(|u| u.id == 2));
        assert!(matches!(
            handle(&mut near, &json!({"op": "attack", "ids": [1], "target": 2})),
            BattleResponse::State { .. }
        ));
    }

    #[test]
    fn paint_disk_radius_zero_is_centre_only() {
        let mut vision = VisionState::new(5, 5);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 0,
        });
        assert!(vision.is_explored(2, 2));
        for (x, y) in [
            (1, 2),
            (3, 2),
            (2, 1),
            (2, 3),
            (1, 1),
            (3, 3),
            (1, 3),
            (3, 1),
        ] {
            assert!(!vision.is_explored(x, y), "r=0 must not cover ({x},{y})");
        }
    }

    #[test]
    fn paint_disk_radius_one_keeps_eight_neighbours() {
        let mut vision = VisionState::new(5, 5);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 1,
        });
        for (x, y) in [
            (2, 2),
            (1, 2),
            (3, 2),
            (2, 1),
            (2, 3),
            (1, 1),
            (3, 1),
            (1, 3),
            (3, 3),
        ] {
            assert!(vision.is_explored(x, y), "r=1 must cover ({x},{y})");
        }
        assert!(!vision.is_explored(0, 2));
        assert!(!vision.is_explored(4, 2));
        assert!(!vision.is_explored(2, 0));
        assert!(!vision.is_explored(2, 4));
    }

    #[test]
    fn paint_disk_radius_four_is_round_not_square() {
        let mut vision = VisionState::new(11, 11);
        let cx = 5;
        let cy = 5;
        vision.apply_effect(SightEffect::Reveal {
            x: cx,
            y: cy,
            radius: 4,
        });
        // Orthogonal extent and soft corner stay in (r²+1=17).
        assert!(vision.is_explored(cx + 4, cy));
        assert!(vision.is_explored(cx + 4, cy + 1));
        assert!(vision.is_explored(cx + 3, cy + 2));
        // Bounding-box corner and (4,2) fall outside the Euclidean disk.
        assert!(!vision.is_explored(cx + 4, cy + 4));
        assert!(!vision.is_explored(cx + 4, cy + 2));
        assert!(!vision.is_explored(cx + 3, cy + 3));
    }

    #[test]
    fn paint_disk_clips_at_map_edge() {
        let mut vision = VisionState::new(4, 3);
        vision.apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 2,
        });
        assert!(vision.is_explored(0, 0));
        assert!(vision.is_explored(2, 0));
        assert!(vision.is_explored(0, 2));
        // (2,2): 4+4=8 > 2²+1=5 → outside disk even before clip.
        assert!(!vision.is_explored(2, 2));
        // Negative / beyond-map cells stay false via is_explored.
        assert!(!vision.is_explored(-1, 0));
        assert!(!vision.is_explored(0, -1));
        assert!(!vision.is_explored(4, 0));
        assert!(!vision.is_explored(0, 3));
    }

    #[test]
    fn paint_disk_off_map_negative_centre_still_covers_intersection() {
        let mut vision = VisionState::new(4, 4);
        vision.apply_effect(SightEffect::Reveal {
            x: -1,
            y: -1,
            radius: 1,
        });
        // Only (0,0) is on-map and inside r=1 (dx=dy=1 → 2 <= 2).
        assert!(vision.is_explored(0, 0));
        assert!(!vision.is_explored(1, 0));
        assert!(!vision.is_explored(0, 1));
        assert!(!vision.is_explored(1, 1));
    }

    #[test]
    fn paint_disk_multicell_building_uses_each_footprint_cell() {
        let mut vision = VisionState::new(12, 12);
        vision.refresh_from(&[SightSource {
            x: 3,
            y: 3,
            radius: 1,
            footprint_w: 2,
            footprint_h: 2,
        }]);
        // Footprint cells and their 8-neighbourhoods.
        assert!(vision.is_explored(3, 3));
        assert!(vision.is_explored(4, 4));
        assert!(vision.is_explored(5, 4));
        assert!(vision.is_explored(4, 5));
        // Outside the union of the four r=1 disks.
        assert!(!vision.is_explored(1, 3));
        assert!(!vision.is_explored(6, 3));
        assert!(!vision.is_explored(3, 6));
    }

    #[test]
    fn paint_disk_oversized_radius_does_not_panic_and_fills_map() {
        let mut vision = VisionState::new(3, 2);
        vision.apply_effect(SightEffect::Reveal {
            x: 1,
            y: 0,
            radius: i32::MAX,
        });
        assert!(vision.explored.iter().all(|&c| c));
        // Negative oversized radius clamps to 0 → centre only after reset.
        vision.apply_effect(SightEffect::Reset);
        assert!(vision.explored.iter().all(|&c| !c));
        vision.apply_effect(SightEffect::Reveal {
            x: 1,
            y: 1,
            radius: i32::MIN,
        });
        assert!(vision.is_explored(1, 1));
        assert!(!vision.is_explored(0, 1));
        assert!(!vision.is_explored(2, 1));
    }

    #[test]
    fn reveal_all_and_reset_still_toggle_whole_map() {
        let mut vision = VisionState::new(4, 3);
        vision.apply_effect(SightEffect::RevealAll);
        assert!(vision.explored.iter().all(|&c| c));
        let rev = vision.revision();
        vision.apply_effect(SightEffect::Reset);
        assert!(vision.explored.iter().all(|&c| !c));
        assert!(vision.revision() > rev);
    }

    #[test]
    fn explored_cells_persist_after_unit_leaves() {
        let mut vision = VisionState::new(8, 6);
        vision.refresh_from(&[SightSource {
            x: 2,
            y: 2,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        let rev = vision.revision();
        // "Leave": refresh from a far cell only — prior cells stay explored.
        vision.refresh_from(&[SightSource {
            x: 7,
            y: 5,
            radius: 0,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        assert!(vision.is_explored(7, 5));
        assert!(vision.revision() > rev);
    }

    #[test]
    fn story_reveal_and_hide_adjust_explored_and_revision() {
        let mut vision = VisionState::new(5, 5);
        assert_eq!(vision.revision(), 0);
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 2,
            radius: 1,
        });
        assert!(vision.is_explored(2, 2));
        assert!(vision.is_explored(3, 2));
        assert!(!vision.is_explored(0, 0));
        let after_reveal = vision.revision();
        assert!(after_reveal > 0);

        vision.apply_effect(SightEffect::Hide {
            x: 2,
            y: 2,
            radius: 1,
        });
        assert!(!vision.is_explored(2, 2));
        assert!(vision.revision() > after_reveal);

        vision.apply_effect(SightEffect::RevealAll);
        assert!(vision.explored.iter().all(|&c| c));
        vision.apply_effect(SightEffect::Reset);
        assert!(vision.explored.iter().all(|&c| !c));
    }

    #[test]
    fn bits_are_row_major_lsb_first_standard_base64() {
        let mut vision = VisionState::new(3, 2);
        // Explore only (0,0) and (2,1) → indices 0 and 5.
        vision.apply_effect(SightEffect::Reveal {
            x: 0,
            y: 0,
            radius: 0,
        });
        vision.apply_effect(SightEffect::Reveal {
            x: 2,
            y: 1,
            radius: 0,
        });
        let dto = vision.dto();
        let cells = decode_bits(&dto.bits, 6);
        assert!(cells[0]);
        assert!(!cells[1]);
        assert!(cells[5]);
        // 3×2 → 6 bits → 1 byte; rem=6 so high bits 6..7 must stay 0.
        let raw = base64::engine::general_purpose::STANDARD
            .decode(dto.bits.as_bytes())
            .unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0] & 0b1100_0000, 0);
    }

    #[test]
    fn building_footprint_extends_reveal() {
        let mut vision = VisionState::new(10, 10);
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 0,
            footprint_w: 3,
            footprint_h: 2,
        }]);
        assert!(vision.is_explored(1, 1));
        assert!(vision.is_explored(3, 2));
        assert!(!vision.is_explored(4, 1));
    }

    #[test]
    fn ally_side_shares_live_sight_enemy_does_not() {
        assert!(shares_live_sight(0));
        assert!(shares_live_sight(2));
        assert!(!shares_live_sight(1));
    }

    #[test]
    fn default_off_omits_vision_field() {
        let mut session = BattleSession::new();
        let started = handle(
            &mut session,
            &json!({
                "op": "start",
                "profileId": "ra2",
                "width": 8,
                "height": 6,
                "blocked": [],
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100},
                    {"id": 2, "side": 1, "kind": 0, "x": 6, "y": 4, "hp": 100}
                ]
            }),
        );
        let BattleResponse::State { vision, units, .. } = started else {
            panic!("expected state, got {started:?}");
        };
        assert!(vision.is_none());
        assert_eq!(units.len(), 2);
    }

    #[test]
    fn revision_stable_when_refresh_adds_nothing() {
        let mut vision = VisionState::new(4, 4);
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        let rev = vision.revision();
        let bits = vision.bits.clone();
        vision.refresh_from(&[SightSource {
            x: 1,
            y: 1,
            radius: 1,
            footprint_w: 1,
            footprint_h: 1,
        }]);
        assert_eq!(vision.revision(), rev);
        assert_eq!(vision.bits, bits);
        assert_eq!(vision.dto().revision, rev);
    }
}
