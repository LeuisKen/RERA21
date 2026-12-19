use rera21_client::hud::viewport::Battlefield;
use rera21_client::hud::{Gutters, Rect};

#[test]
fn only_one_axis_is_limited_by_the_projected_map() {
    let field = Battlefield {
        viewport: Rect {
            x: 40,
            y: 20,
            width: 800,
            height: 600,
        },
        gutters: Gutters {
            left: 10,
            right: 90,
            bottom: 50,
        },
        map_width: 500,
        map_height: 2000,
    };
    assert_eq!(
        field.world_rect(),
        Rect {
            x: 50,
            y: 20,
            width: 500,
            height: 550,
        }
    );
    let tall = Battlefield {
        map_width: 900,
        map_height: 400,
        ..field
    };
    assert_eq!(
        tall.world_rect(),
        Rect {
            x: 50,
            y: 20,
            width: 700,
            height: 400,
        }
    );
}

#[test]
fn exact_gutter_collapse_and_viewport_change_recompute() {
    let tight = Battlefield {
        viewport: Rect {
            x: 0,
            y: 0,
            width: 100,
            height: 80,
        },
        gutters: Gutters {
            left: 40,
            right: 60,
            bottom: 80,
        },
        map_width: 1000,
        map_height: 1000,
    };
    assert_eq!(
        tight.world_rect(),
        Rect {
            x: 40,
            y: 0,
            width: 1,
            height: 1,
        }
    );
    let resized = Battlefield {
        viewport: Rect {
            x: u32::MAX - 5,
            y: 11,
            width: 640,
            height: 360,
        },
        gutters: Gutters {
            left: 8,
            right: 120,
            bottom: 36,
        },
        ..tight
    };
    assert_eq!(
        resized.world_rect(),
        Rect {
            x: u32::MAX,
            y: 11,
            width: 512,
            height: 324,
        }
    );
}
