use rera21_client::hud::touch::{ShortcutBar, TouchHud};
use rera21_client::hud::{Gutters, Rect};

#[test]
fn mode_switch_and_mid_sizes_ignore_viewport_origin() {
    let hud = TouchHud {
        sidebar_width: 140,
        command_size: 36,
        cameo_width: 50,
        shortcuts: ShortcutBar::Bottom,
    };
    let viewport = Rect {
        x: 25,
        y: 40,
        width: 700,
        height: 400,
    };
    assert_eq!(
        hud.gutters(viewport),
        Some(Gutters {
            left: 0,
            right: 140,
            bottom: 44,
        })
    );
    let side = TouchHud {
        shortcuts: ShortcutBar::Side,
        ..hud
    };
    assert_eq!(
        side.gutters(viewport),
        Some(Gutters {
            left: 58,
            right: 140,
            bottom: 0,
        })
    );
    assert_eq!(
        side.gutters(Rect {
            x: 99,
            y: 88,
            width: 300,
            height: 301,
        }),
        Some(Gutters {
            left: 0,
            right: 0,
            bottom: 100,
        })
    );
}

#[test]
fn extreme_asset_sizes_saturate_without_using_origin() {
    let hud = TouchHud {
        sidebar_width: u32::MAX,
        command_size: 1,
        cameo_width: 1,
        shortcuts: ShortcutBar::Side,
    };
    assert_eq!(
        hud.gutters(Rect {
            x: u32::MAX,
            y: u32::MAX,
            width: 1,
            height: 1,
        }),
        Some(Gutters {
            left: 42,
            right: u32::MAX,
            bottom: 0,
        })
    );
    let bottom = TouchHud {
        command_size: u32::MAX,
        cameo_width: u32::MAX,
        shortcuts: ShortcutBar::Bottom,
        ..hud
    };
    assert_eq!(
        bottom.gutters(Rect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        }),
        Some(Gutters {
            left: 0,
            right: u32::MAX,
            bottom: 56,
        })
    );
}
