//! Per-tile light contribution and timed charges from the mounted library.

use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;
use rera21_match::battle::BattleSession;

use crate::art::Art;
use crate::canvas::{Canvas, Image};
use crate::library::Library;
use crate::motion::Pose;
use super::{Snapshot, unit_by_id, unit_in_view};

/// Bomb SHP from the mounted player archive (cursor / charge pip).
const BOMB_SHP: &str = "bombcurs.shp";
const BOMB_PAL: &str = "anim.pal";
/// Lift the charge pip above the footpoint (pips sit near the foot).
const CHARGE_LIFT: i32 = 28;
pub(super) fn draw_charges(
    c: &mut Canvas,
    lib: &Library,
    art: &Art,
    snap: &Snapshot<'_>,
    poses: &[Pose],
    session: &BattleSession,
) {
    for pose in poses {
        let Some(left) = session.charge_ticks(pose.id) else {
            continue;
        };
        let Some(unit) = unit_by_id(snap.units, pose.id) else {
            continue;
        };
        if unit.hp <= 0 || !unit_in_view(unit, pose.x, pose.y, art) {
            continue;
        }
        let frames = art.charge_frames.get_or_init(|| load_bomb_shp(lib).unwrap_or_default());
        if frames.is_empty() { return; }
        let duration = session.charge_duration().max(1);
        let elapsed = duration.saturating_sub(left);
        let offset = (frames.len().saturating_sub(2) as u64 * u64::from(elapsed) / u64::from(duration)) as usize;
        let phase = usize::from(!charge_blink_on(snap.tick, left));
        let bomb = &frames[(offset + phase).min(frames.len() - 1)];
        let x = pose.x - bomb.w as i32 / 2;
        let y = pose.y - bomb.h as i32 - CHARGE_LIFT;
        c.blit(bomb, x, y);
    }
}

/// Fuse blink: slower early, faster near detonation (engine 15 Hz feel).
fn charge_blink_on(tick: u32, left: u32) -> bool {
    let period = charge_blink_period(left);
    (tick / period) % 2 == 0
}

fn charge_blink_period(left: u32) -> u32 {
    if left <= 15 {
        2
    } else if left <= 45 {
        4
    } else if left <= 90 {
        6
    } else {
        8
    }
}

fn load_bomb_shp(lib: &Library) -> Option<Vec<Image>> {
    let pal = Palette::parse(&lib.read(BOMB_PAL).ok()?).ok()?;
    let bytes = lib.read(BOMB_SHP).ok()?;
    let shp = Shp::parse(&bytes).ok()?;
    let (w, h) = (shp.width, shp.height);
    if w == 0 || h == 0 || w > 128 || h > 128 || shp.frame_count() > 128 {
        return None;
    }
    let mut frames = Vec::with_capacity(shp.frame_count());
    for index in 0..shp.frame_count() {
        let fr = shp.frame(index).ok()?;
        let mut pixels = vec![0u8; w * h * 4];
        for row in 0..fr.height {
            let Ok(y) = usize::try_from(fr.y + row as i32) else { continue; };
            if y >= h { break; }
            for col in 0..fr.width {
                let Ok(x) = usize::try_from(fr.x + col as i32) else { continue; };
                if x >= w { break; }
                let idx = fr.pixels[row * fr.width + col];
                if idx == 0 { continue; }
                let di = (y * w + x) * 4;
                pixels[di..di + 4].copy_from_slice(&pal.rgba(idx, None));
            }
        }
        frames.push(Image::new(w, h, pixels));
    }
    Some(frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_blink_speeds_up_near_detonation() {
        assert_eq!(charge_blink_period(200), 8);
        assert_eq!(charge_blink_period(60), 6);
        assert_eq!(charge_blink_period(30), 4);
        assert_eq!(charge_blink_period(10), 2);
        assert_eq!(charge_blink_period(0), 2);
        // Same period: even phase on, odd phase off.
        assert!(charge_blink_on(0, 200));
        assert!(!charge_blink_on(8, 200));
        assert!(charge_blink_on(0, 10));
        assert!(!charge_blink_on(2, 10));
    }

    #[test]
    fn idle_session_skips_radiation_and_charges_without_art() {
        // No battle → radiation_active false, charge_ticks None, explored false.
        let session = BattleSession::new();
        assert!(!session.radiation_active());
        assert_eq!(session.radiation_at(0, 0), 0);
        assert_eq!(session.charge_ticks(1), None);
    }
}
