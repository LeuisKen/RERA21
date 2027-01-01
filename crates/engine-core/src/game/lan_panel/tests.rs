use super::*;
use crate::game::{BAR_Y0, BATTLE_W};
use crate::lan::NetRow;
use rera21_profiles::seats::ONLINE_MAX_SEATS;

fn monitor(count: usize) -> Monitor {
    Monitor {
        local: 0,
        host: 0,
        window: 3,
        migrating: false,
        rows: (0..count)
            .map(|row| NetRow {
                row,
                name: format!("玩家 {row}"),
                rtt_ms: row as u32 * 12,
                lag: row as u32,
                tx_bps: 1200 + row as u64,
                rx_bps: 500 + row as u64,
            })
            .collect(),
    }
}

#[test]
fn host_requires_a_distinct_confirmation_and_cannot_confirm_after_migration() {
    let mut m = monitor(2);
    let mut p = Panel::new(false);
    let click = |p: &mut Panel, m: &Monitor, x| {
        let hit = p.layout(m, BATTLE_W).hit((x, 28)).unwrap();
        p.activate(hit)
    };
    assert_eq!(p.layout(&m, BATTLE_W).hit((876, 28)), None);
    assert!(!click(&mut p, &m, 1040));
    assert!(!click(&mut p, &m, 876));
    assert!(!click(&mut p, &m, 876));
    assert!(!click(&mut p, &m, 694));
    assert!(!click(&mut p, &m, 876));
    assert!(click(&mut p, &m, 694));
    assert!(!click(&mut p, &m, 876));
    m.migrating = true;
    assert!(!click(&mut p, &m, 694));
    m.migrating = false;
    m.host = 1;
    assert!(!click(&mut p, &m, 876));
    assert!(!click(&mut p, &m, 694));
    assert!(!click(&mut p, &m, 1040));
    assert_eq!(p.layout(&m, BATTLE_W).hit((876, 28)), None);
}

#[test]
fn monitor_fits_every_human_above_the_command_bar_and_tracks_the_sidebar() {
    let mut p = Panel::new(true);
    let mut c = Canvas::new();
    let mut m = monitor(ONLINE_MAX_SEATS);
    m.rows[0].name = "W".repeat(128);
    p.activate(Hit::Toggle);
    for width in [BATTLE_W, 1600] {
        c.resize(width as usize + 168, 960);
        c.clear([0; 4]);
        p.draw(&mut c, &m, width, None);
        let (x, y, w, h) = p.layout(&m, width).bounds;
        assert_eq!(x + w, width - 12);
        assert!(y + h < BAR_Y0);
        let pixels = crate::canvas::as_pixels(&c.pixels);
        assert_eq!(pixels[((y + h - 1) as usize * c.w) + x as usize], TRACK);
        assert!(
            pixels
                .chunks_exact(c.w)
                .all(|row| row[width as usize..].iter().all(|px| *px == [0; 4]))
        );
        assert_eq!(p.layout(&m, width).hit((width - 72, 28)), Some(Hit::Toggle));
    }
}

#[test]
fn collapsed_monitor_keeps_migration_visible_without_stale_player_labels() {
    let mut p = Panel::new(false);
    let mut m = monitor(3);
    let mut c = Canvas::new();
    let mut overlay = crate::menu::font::Overlay::new(c.w as u32, c.h as u32);
    p.activate(Hit::Toggle);
    c.labels.begin();
    p.draw(&mut c, &m, BATTLE_W, None);
    overlay.update(&c.labels);
    p.activate(Hit::Toggle);
    m.migrating = true;
    c.clear([0; 4]);
    p.draw(&mut c, &m, BATTLE_W, None);
    overlay.update(&c.labels);
    let (x, y, _, h) = p.layout(&m, BATTLE_W).toggle;
    assert_eq!(
        crate::canvas::as_pixels(&c.pixels)[y as usize * c.w + x as usize],
        ALERT
    );
    for canvas in [&c, &overlay.pixels] {
        let below = (y + h) as usize * canvas.w * 4;
        assert!(canvas.pixels[below..].iter().all(|byte| *byte == 0));
    }
}

#[test]
fn bandwidth_uses_decimal_bytes_per_second_in_both_views() {
    assert_eq!(rate(0), "0 B");
    assert_eq!(rate(999), "999 B");
    assert_eq!(rate(1200), "1.2 kB");
    assert_eq!(rate(650_000), "650 kB");
    assert_eq!(rate(999_999), "1.0 MB");
    assert_eq!(rate(u64::MAX), "18.4 EB");
}
