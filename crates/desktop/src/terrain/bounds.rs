//! Playable cell bounds and camera pan limits from map local size + cutoff.

/// Raw local size after map-file clamps: `x=max(2,local.x)`, `w=min(W-2-x,local.w)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RawLocal {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Camera tile rectangle `L` in display-tile space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CamRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Buildable / playable rectangle `B` in display-tile space (inclusive query).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlayRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl PlayRect {
    /// Inclusive on both ends: `x ∈ [bx, bx+bw]`, `y ∈ [by, by+bh]`.
    #[inline]
    pub(super) fn contains(&self, dx: i32, qy: i32) -> bool {
        dx >= self.x
            && qy >= self.y
            && dx <= self.x.saturating_add(self.w)
            && qy <= self.y.saturating_add(self.h)
    }
}

/// Clamp map `LocalSize` against full `W×H` (logical cells).
pub(super) fn clamp_raw_local(map_w: i32, local: [i32; 4]) -> RawLocal {
    let x = local[0].max(2);
    let y = local[1];
    let w_cap = map_w.saturating_sub(2).saturating_sub(x);
    let w = local[2].min(w_cap);
    let h = local[3];
    RawLocal { x, y, w, h }
}

/// `cut = max(9, bottom non-empty display-row max z)` for `1 <= dx < (2W-1)-3`.
///
/// Does not use the full-map height peak. Empty maps yield `9`.
pub(super) fn cutoff_from_tiles<I>(map_w: i32, tiles: I) -> i32
where
    I: IntoIterator<Item = (i32, i32, u8)>,
{
    let dx_hi = map_w.saturating_mul(2).saturating_sub(1).saturating_sub(3); // (2W-1)-3
    let mut best_dy: Option<i32> = None;
    let mut best_z: i32 = 0;
    for (dx, dy, z) in tiles {
        if dx < 1 || dx >= dx_hi {
            continue;
        }
        let z = i32::from(z);
        match best_dy {
            None => {
                best_dy = Some(dy);
                best_z = z;
            }
            Some(bd) if dy > bd => {
                best_dy = Some(dy);
                best_z = z;
            }
            Some(bd) if dy == bd && z > best_z => {
                best_z = z;
            }
            _ => {}
        }
    }
    best_z.max(9)
}

/// Camera rectangle `L = (2x, 2y-4, 2w, min(2h+9, 2H-2(y-3)-cut))`.
pub(super) fn cam_rect(raw: RawLocal, map_h: i32, cut: i32) -> CamRect {
    let x = raw.x.saturating_mul(2);
    let y = raw.y.saturating_mul(2).saturating_sub(4);
    let w = raw.w.saturating_mul(2);
    let from_h = raw.h.saturating_mul(2).saturating_add(9);
    let from_map = map_h
        .saturating_mul(2)
        .saturating_sub(raw.y.saturating_sub(3).saturating_mul(2))
        .saturating_sub(cut);
    let h = from_h.min(from_map);
    CamRect { x, y, w, h }
}

/// Playable `B = (L.x, L.y+4, L.w-2, L.h-8)`.
pub(super) fn play_rect(l: CamRect) -> PlayRect {
    PlayRect {
        x: l.x,
        y: l.y.saturating_add(4),
        w: l.w.saturating_sub(2),
        h: l.h.saturating_sub(8),
    }
}

/// World-pixel origin and span of camera rect `L` for map width `W`.
///
/// `x0=30*(L.x-W)`, `y0=15*(L.y+W)-15`, `bw=30*L.w`, `bh=15*(L.h-1)`.
pub(super) fn cam_world(l: CamRect, map_w: i32) -> (i32, i32, i32, i32) {
    let x0 = 30i32.saturating_mul(l.x.saturating_sub(map_w));
    let y0 = 15i32
        .saturating_mul(l.y.saturating_add(map_w))
        .saturating_sub(15);
    let bw = 30i32.saturating_mul(l.w);
    let bh = 15i32.saturating_mul(l.h.saturating_sub(1));
    (x0, y0, bw, bh)
}

/// Camera center min/max for viewport `(view_w, view_h)`.
///
/// `minCam=(ceil(x0+Vw/2), ceil(y0+Vh/2-1))`, `maxCam=minCam+(bw-Vw-1,bh-Vh-1)`.
/// When an axis span is negative (map smaller than view), that axis locks to its
/// midpoint (per-axis center).
pub(super) fn camera_center_limits(
    l: CamRect,
    map_w: i32,
    view_w: i32,
    view_h: i32,
) -> ((i32, i32), (i32, i32)) {
    let view_w = view_w.max(1);
    let view_h = view_h.max(1);
    let (x0, y0, bw, bh) = cam_world(l, map_w);
    let min_x = ceil_add_half(x0, view_w);
    let min_y = ceil_add_half(y0.saturating_sub(1), view_h);
    let span_x = bw.saturating_sub(view_w).saturating_sub(1);
    let span_y = bh.saturating_sub(view_h).saturating_sub(1);
    let max_x = min_x.saturating_add(span_x);
    let max_y = min_y.saturating_add(span_y);
    let (min_x, max_x) = axis_center_if_inverted(min_x, max_x);
    let (min_y, max_y) = axis_center_if_inverted(min_y, max_y);
    ((min_x, min_y), (max_x, max_y))
}

/// The mission viewport can reach both edges of the full camera rectangle.
/// Our world coordinates use cell centres, one half-tile above corner coordinates.
pub(super) fn campaign_center_limits(
    l: CamRect,
    map_w: i32,
    view_w: i32,
    view_h: i32,
) -> ((i32, i32), (i32, i32)) {
    let (left, top, width, _) = cam_world(l, map_w);
    let axis = |start: i32, span: i32, view: i32| {
        let min = start.saturating_add(view / 2);
        let max = min.saturating_add(span.saturating_sub(view));
        axis_center_if_inverted(min, max)
    };
    let (x0, x1) = axis(left, width, view_w);
    let (y0, y1) = axis(
        top.saturating_sub(super::HALF_H),
        l.h.saturating_mul(super::HALF_H),
        view_h,
    );
    ((x0, y0), (x1, y1))
}

/// `ceil(base + view/2)` as integer arithmetic on `2*base+view`.
fn ceil_add_half(base: i32, view: i32) -> i32 {
    let n = (i64::from(base) * 2).saturating_add(i64::from(view));
    // ceil(n/2): positive uses (n+1)/2; negative Rust `/` already matches ceil for odd n.
    let q = if n >= 0 { (n + 1) / 2 } else { n / 2 };
    i32::try_from(q).unwrap_or(if q < 0 { i32::MIN } else { i32::MAX })
}

fn axis_center_if_inverted(min_v: i32, max_v: i32) -> (i32, i32) {
    if max_v >= min_v {
        (min_v, max_v)
    } else {
        let mid = (i64::from(min_v) + i64::from(max_v)) / 2;
        let mid = i32::try_from(mid).unwrap_or(min_v);
        (mid, mid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_raw_local_raises_x_and_shrinks_w() {
        let raw = clamp_raw_local(50, [1, 4, 48, 40]);
        assert_eq!(
            raw,
            RawLocal {
                x: 2,
                y: 4,
                w: 46,
                h: 40
            }
        ); // min(50-2-2,48)=46
        let raw2 = clamp_raw_local(20, [5, 3, 100, 10]);
        assert_eq!(raw2.x, 5);
        assert_eq!(raw2.w, 20 - 2 - 5); // 13
        assert_eq!(raw2.y, 3);
        assert_eq!(raw2.h, 10);
    }

    #[test]
    fn cutoff_uses_bottom_row_not_global_peak() {
        // Global peak z=20 is above the bottom non-empty band; bottom row z=3.
        let cut = cutoff_from_tiles(
            10,
            [
                (2, 5, 20u8), // higher on map, ignored for bottom pick once lower row exists
                (2, 18, 3u8),
                (3, 18, 2u8),
                (0, 18, 9u8), // dx=0 out of band
            ],
        );
        assert_eq!(cut, 9); // max(9, 3)
        let cut2 = cutoff_from_tiles(10, [(2, 18, 12u8), (4, 18, 14u8)]);
        assert_eq!(cut2, 14);
    }

    #[test]
    fn cam_and_play_rect_match_card_formulas() {
        let raw = RawLocal {
            x: 2,
            y: 4,
            w: 10,
            h: 8,
        };
        let l = cam_rect(raw, 50, 9);
        assert_eq!(l.x, 4);
        assert_eq!(l.y, 4); // 2*4-4
        assert_eq!(l.w, 20);
        // min(2*8+9, 2*50-2*(4-3)-9)=min(25,100-2-9)=25
        assert_eq!(l.h, 25);
        let b = play_rect(l);
        assert_eq!(
            b,
            PlayRect {
                x: 4,
                y: 8,
                w: 18,
                h: 17
            }
        );
    }

    #[test]
    fn cam_world_applies_engine_y_offset() {
        let l = CamRect {
            x: 4,
            y: 4,
            w: 20,
            h: 25,
        };
        let (x0, y0, bw, bh) = cam_world(l, 50);
        assert_eq!(x0, 30 * (4 - 50));
        assert_eq!(y0, 15 * (4 + 50) - 15);
        assert_eq!(bw, 30 * 20);
        assert_eq!(bh, 15 * (25 - 1));
    }

    #[test]
    fn camera_limits_center_narrow_axis() {
        let l = CamRect {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        };
        let ((min_x, min_y), (max_x, max_y)) = camera_center_limits(l, 10, 1112, 960);
        assert_eq!(min_x, max_x);
        assert_eq!(min_y, max_y);
    }

    #[test]
    fn play_rect_contains_inclusive_ends() {
        let b = PlayRect {
            x: 4,
            y: 8,
            w: 2,
            h: 2,
        };
        assert!(b.contains(4, 8));
        assert!(b.contains(6, 10)); // x+w, y+h
        assert!(!b.contains(3, 8));
        assert!(!b.contains(7, 8));
        assert!(!b.contains(4, 7));
        assert!(!b.contains(4, 11));
    }
}
