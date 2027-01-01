use super::*;

fn pixel(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    if x < 0 || y < 0 || (x as usize) >= c.w || (y as usize) >= c.h {
        return [0, 0, 0, 0];
    }
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

fn unit(id: u32, x: i32, y: i32, stride: u16) -> UnitDto {
    UnitDto {
        id,
        side: 0,
        kind: 0,
        x,
        y,
        hp: 100,
        type_id: None,
        max_hp: None,
        sight: None,
        sortie: false,
        stride,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

#[test]
fn window_counts_simulation_ticks_including_the_input_tick() {
    let mut lines = TargetLines::default();
    assert!(!lines.begin_frame(40, false));
    lines.restart(40);
    for tick in 40..65 {
        for _ in 0..5 {
            // Pausing or rendering more often consumes no extra ticks.
            assert!(lines.begin_frame(tick, false));
        }
    }
    assert!(!lines.begin_frame(65, false));

    // Late first paint cannot shift the deadline.
    lines.restart(70);
    assert!(!lines.begin_frame(95, false));
}

#[test]
fn tick_wrap_and_match_end_close_the_window() {
    let mut lines = TargetLines::default();
    lines.restart(u32::MAX - 9);
    assert!(lines.begin_frame(14, false));
    assert!(!lines.begin_frame(15, false));
    lines.restart(16);
    assert!(!lines.begin_frame(16, true));
    assert!(!lines.begin_frame(17, false));
}

#[test]
fn restoring_a_live_order_keeps_its_deadline_and_final_stride() {
    let mut lines = TargetLines::default();
    lines.restart(100);
    lines.confirmed.push(ConfirmedMove {
        id: 9,
        cell: (8, 7),
        pending: None,
    });
    let bytes = serde_json::to_vec(&lines.saved(121).unwrap()).unwrap();
    let saved: SavedLines = serde_json::from_slice(&bytes).unwrap();
    assert!(saved.valid(121));
    assert!(!saved.valid(125));
    let mut resumed = saved.into_lines();
    assert_eq!(resumed.confirmed, lines.confirmed);
    assert!(resumed.begin_frame(124, false));
    assert!(!resumed.begin_frame(125, false));
    assert!(lines.saved(125).is_none());
}

#[test]
fn move_and_attack_colors_match_contract() {
    assert_eq!(MOVE_COLOR, [0, 170, 0, 255]);
    assert_eq!(ATTACK_COLOR, [173, 0, 0, 255]);
}

#[test]
fn segment_paints_thin_line_and_3x3_heads() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    paint_segment(&mut c, 100, 200, 130, 200, MOVE_COLOR);
    assert_eq!(pixel(&c, 100, 200), MOVE_COLOR);
    assert_eq!(pixel(&c, 130, 200), MOVE_COLOR);
    assert_eq!(pixel(&c, 115, 200), MOVE_COLOR);
    // 3×3 head around the source endpoint.
    assert_eq!(pixel(&c, 99, 199), MOVE_COLOR);
    assert_eq!(pixel(&c, 101, 201), MOVE_COLOR);
    assert_eq!(pixel(&c, 98, 200), [0, 0, 0, 255]);
    assert_eq!(pixel(&c, 100, 198), [0, 0, 0, 255]);
}

#[test]
fn detection_dashes_advance_without_handles_or_sidebar_overdraw() {
    let mut c = Canvas::new();
    let bg = [17, 17, 17, 255];
    for tick in [0, 1, u32::MAX] {
        c.clear(bg);
        draw_psychic(&mut c, (1096, 120), (1140, 120), tick);
        for x in 1095..1120 {
            let on = (1096..1112).contains(&x) && (x as u32).wrapping_sub(tick) % 8 < 5;
            assert_eq!(pixel(&c, x, 120) != bg, on);
            assert_eq!(pixel(&c, x, 119), bg);
            assert_eq!(pixel(&c, x, 121), bg);
        }
    }
}

#[test]
fn rally_dashes_move_with_simulation_and_use_the_house_ink() {
    let mut c = Canvas::new();
    let bg = [17, 17, 17, 255];
    for color in [[23, 140, 15, 255], [240, 30, 20, 255]] {
        let mut previous = None;
        for tick in [31, 32, 46] {
            c.clear(bg);
            draw_rally(&mut c, (1096, 120), (1150, 120), tick, color);
            let row = (1096..1112).map(|x| pixel(&c, x, 120)).collect::<Vec<_>>();
            assert_eq!(row.iter().filter(|&&p| p == color).count(), 10);
            for (x, &ink) in (1096..1112).zip(&row) {
                assert_eq!(pixel(&c, x, 121), ink);
                assert_eq!(
                    pixel(&c, x, 122),
                    if ink == color { [0, 0, 0, 255] } else { bg }
                );
            }
            assert_eq!(pixel(&c, 1112, 120), bg);
            if let Some(first) = &previous {
                assert_eq!(&row == first, tick == 46);
            } else {
                previous = Some(row);
            }
        }
    }
}

#[test]
fn paint_clips_to_battlefield_not_sidebar() {
    let mut c = Canvas::new();
    c.clear([7, 7, 7, 255]);
    // Head centered on the last battlefield column must not touch sidebar.
    paint_head(&mut c, VIEW_W - 1, 40, ATTACK_COLOR);
    assert_eq!(pixel(&c, VIEW_W - 1, 40), ATTACK_COLOR);
    assert_eq!(pixel(&c, VIEW_W - 2, 40), ATTACK_COLOR);
    assert_eq!(pixel(&c, VIEW_W, 40), [7, 7, 7, 255]);
    assert_eq!(pixel(&c, VIEW_W + 10, 40), [7, 7, 7, 255]);

    draw_line(&mut c, VIEW_W - 2, 80, VIEW_W + 20, 80, MOVE_COLOR);
    assert_eq!(pixel(&c, VIEW_W - 2, 80), MOVE_COLOR);
    assert_eq!(pixel(&c, VIEW_W - 1, 80), MOVE_COLOR);
    assert_eq!(pixel(&c, VIEW_W, 80), [7, 7, 7, 255]);
}

#[test]
fn repeated_selection_and_identical_orders_each_get_a_fresh_window() {
    let mut lines = TargetLines::default();
    lines.restart(0);
    lines.restart(20);
    assert!(lines.begin_frame(44, false));
    for order in [
        Request::Move {
            ids: vec![1],
            x: 4,
            y: 2,
        },
        Request::Attack {
            ids: vec![1],
            target: 2,
        },
    ] {
        lines.on_dispatch(&order, 50);
        assert!(lines.begin_frame(50, false));
        lines.on_dispatch(&order, 70);
        assert!(lines.begin_frame(94, false));
        assert!(!lines.begin_frame(95, false));
    }
}

#[test]
fn simulation_and_production_do_not_extend_an_active_window() {
    let mut lines = TargetLines::default();
    lines.restart(5);
    let step = Request::Step {
        ticks: 1,
        selected: vec![1],
    };
    lines.on_dispatch(&step, 22);
    lines.on_dispatch(&Request::Produce { kind: 1 }, 29);
    assert!(!lines.begin_frame(30, false));
    lines.on_dispatch(&step, 31);
    assert!(!lines.begin_frame(31, false));
}

struct OverlayTest {
    land: Terrain,
    session: BattleSession,
    lines: TargetLines,
    canvas: Canvas,
    cam: (i32, i32),
    source: (i32, i32),
    painted: Option<MoveStamp>,
}

impl OverlayTest {
    fn new() -> Self {
        let mut session = BattleSession::new();
        let start = br#"{
                "op":"start","profileId":"ra2","width":8,"height":6,"blocked":[],
                "units":[
                    {"id":1,"side":0,"kind":0,"x":1,"y":1,"hp":100},
                    {"id":2,"side":1,"kind":1,"x":6,"y":4,"hp":240},
                    {"id":3,"side":0,"kind":2,"x":0,"y":0,"hp":800}
                ]
            }"#;
        assert!(matches!(
            session.handle(start),
            rera21_match::battle::BattleResponse::State { .. }
        ));
        Self {
            land: crate::terrain::test_terrain_with_map(
                8,
                6,
                [0, 0, 8, 6],
                vec![(1, 1, 0, 0), (4, 2, 0, 0), (2, 4, 0, 0)],
            ),
            session,
            lines: TargetLines::default(),
            canvas: Canvas::new(),
            cam: (0, 0),
            source: (ORIGIN_X, ORIGIN_Y),
            painted: None,
        }
    }

    fn issue(&mut self, tick: u32, x: i32, y: i32) {
        let order = Request::Move { ids: vec![1], x, y };
        self.lines.prepare_moves(&self.session, &[1], tick);
        self.lines.on_dispatch(&order, tick);
        assert!(matches!(
            self.session.dispatch(order),
            rera21_match::battle::BattleResponse::State { .. }
        ));
        assert_eq!(self.lines.remember_moves(&self.session).unwrap().tick, tick);
        assert_eq!(
            self.session.player_order_target(1),
            Some(OrderTarget::Move { x, y })
        );
    }

    fn draw(&mut self, tick: u32, selected: &[u32]) -> bool {
        let poses = [Pose {
            id: 1,
            x: self.source.0 - self.cam.0,
            y: self.source.1 - self.cam.1,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }];
        self.canvas.clear([0, 0, 0, 255]);
        self.painted = None;
        self.lines.draw(
            &mut self.canvas,
            DrawView {
                art: None,
                land: &self.land,
                cam: self.cam,
                poses: &poses,
                units: &[unit(1, 1, 1, 0)],
                session: &self.session,
                tick,
                match_over: false,
                show_action_lines: true,
            },
            selected,
            |stamp| self.painted = Some(stamp),
        )
    }

    fn endpoint(&self, x: i32, y: i32) -> bool {
        let (sx, sy) = world_to_screen(self.cam, self.land.world(x, y));
        pixel(&self.canvas, sx, sy) == MOVE_COLOR
    }
}

#[test]
fn release_is_immediate_but_line_switches_once_after_simulation_advances() {
    let mut t = OverlayTest::new();
    t.issue(0, 4, 2);
    for _ in 0..3 {
        assert!(!t.draw(0, &[1]));
        assert!(!t.endpoint(4, 2));
    }
    let step = Request::Step {
        ticks: 1,
        selected: vec![1],
    };
    let rera21_match::battle::BattleResponse::State { tick, .. } = t.session.dispatch(step) else {
        panic!("expected a running battle");
    };
    assert_eq!(tick, 1);
    assert!(t.draw(tick, &[1]));
    assert!(t.endpoint(4, 2));
    assert!(!t.draw(tick, &[1]));

    t.issue(1, 2, 4);
    t.cam = (11, -25);
    t.source = (491, 426);
    assert!(!t.draw(1, &[1]));
    assert!(t.endpoint(4, 2));
    assert!(!t.endpoint(2, 4));
    assert_eq!(pixel(&t.canvas, 480, 451), MOVE_COLOR);
    assert!(t.draw(2, &[1]));
    assert!(!t.endpoint(4, 2));
    assert!(t.endpoint(2, 4));
}

#[test]
fn same_tick_retarget_and_selection_do_not_reveal_intermediate_orders() {
    let mut t = OverlayTest::new();
    t.issue(0, 4, 2);
    assert!(t.draw(1, &[1]));
    t.issue(2, 3, 3);
    t.issue(2, 2, 4);
    t.lines.restart(2);
    assert!(!t.draw(2, &[]));
    assert!(!t.draw(2, &[1]));
    assert!(t.endpoint(4, 2));
    assert!(!t.endpoint(3, 3));
    assert!(!t.endpoint(2, 4));
    assert!(t.draw(3, &[1]));
    assert_eq!(t.painted, Some(MoveStamp { tick: 2, serial: 2 }));
    assert!(t.endpoint(2, 4));
    assert!(!t.endpoint(3, 3));
    assert!(!t.draw(3, &[1]));
}

#[test]
fn consecutive_steps_can_each_paint_a_move_before_the_next_takes_over() {
    let mut t = OverlayTest::new();
    t.issue(0, 4, 2);
    t.issue(1, 2, 4);
    assert!(t.draw(1, &[1]));
    assert_eq!(t.painted, Some(MoveStamp { tick: 0, serial: 0 }));
    assert!(t.endpoint(4, 2));
    assert!(!t.draw(1, &[1]));
    assert_eq!(t.painted, None);
    assert!(t.draw(2, &[1]));
    assert_eq!(t.painted, Some(MoveStamp { tick: 1, serial: 1 }));
    assert!(t.endpoint(2, 4));
}

#[test]
fn expired_targets_stay_hidden_and_clipped_paints_do_not_signal_submission() {
    let mut t = OverlayTest::new();
    t.issue(0, 4, 2);
    assert!(t.draw(1, &[1]));
    t.issue(25, 2, 4);
    assert!(!t.draw(25, &[1]));
    assert!(!t.endpoint(4, 2));
    assert!(!t.endpoint(2, 4));
    t.cam = (1200, 0);
    assert!(!t.draw(26, &[1]));
    t.cam = (0, 0);
    assert!(t.draw(26, &[1]));
    assert!(t.endpoint(2, 4));
    assert!(!t.draw(26, &[1]));
}

#[test]
fn live_destinations_update_pixels_without_restarting_the_window() {
    let mut t = OverlayTest::new();
    t.issue(0, 4, 2);
    assert!(t.draw(1, &[1]));
    // A destination update from the simulation bypasses player dispatch.
    let reroute = Request::Move {
        ids: vec![1],
        x: 2,
        y: 4,
    };
    assert!(matches!(
        t.session.dispatch(reroute),
        rera21_match::battle::BattleResponse::State { .. }
    ));
    assert!(!t.draw(24, &[1]));
    assert!(t.endpoint(2, 4));
    assert!(!t.draw(25, &[1]));
    assert!(!t.endpoint(2, 4));
    t.lines.restart(26);
    assert!(!t.draw(26, &[1]));
    assert!(t.endpoint(2, 4));
}

#[test]
fn adjacent_last_step_trails_only_while_stride_and_pose_lag() {
    let dest_screen = (600, 500);
    // Mid-stride footpoint still short of the dest cell.
    assert!(trailing_pose_lag(
        100,
        4,
        (51, 90),
        (51, 90),
        (580, 490),
        dest_screen
    ));
    // Pose caught up → stop trailing even if stride cooldown remains.
    assert!(!trailing_pose_lag(
        100,
        4,
        (51, 90),
        (51, 90),
        dest_screen,
        dest_screen
    ));
    // Stride finished → clear.
    assert!(!trailing_pose_lag(
        100,
        0,
        (51, 90),
        (51, 90),
        (580, 490),
        dest_screen
    ));
    // Not yet on the stored dest cell → not the trailing-last-step case.
    assert!(!trailing_pose_lag(
        100,
        4,
        (50, 89),
        (51, 90),
        (560, 470),
        dest_screen
    ));
    // Dead unit → no trail.
    assert!(!trailing_pose_lag(
        0,
        4,
        (51, 90),
        (51, 90),
        (580, 490),
        dest_screen
    ));
}

#[test]
fn trailing_owner_requires_player_side_and_living() {
    let player = unit(7, 51, 90, 4);
    assert!(trailing_owner_ok(&player));

    let mut dead = unit(7, 51, 90, 4);
    dead.hp = 0;
    assert!(!trailing_owner_ok(&dead));

    // Mind-controlled / non-player: no green trail even while living + lagging.
    let mut controlled = unit(7, 51, 90, 4);
    controlled.side = 1;
    assert!(!trailing_owner_ok(&controlled));
}

fn saved(id: u32, x: i32, y: i32) -> ConfirmedMove {
    ConfirmedMove {
        id,
        cell: (x, y),
        pending: None,
    }
}

#[test]
fn true_stop_clears_confirmed_so_trailing_cannot_revive() {
    let mut lines = TargetLines::default();
    upsert_confirmed(&mut lines.confirmed, saved(7, 51, 90));
    upsert_confirmed(&mut lines.confirmed, saved(3, 10, 10));
    assert_eq!(
        confirmed_move(&lines.confirmed, 7).map(|m| m.cell),
        Some((51, 90))
    );

    lines.stage_clear(&[7]);

    lines.commit_clear();
    assert_eq!(confirmed_move(&lines.confirmed, 7).map(|m| m.cell), None);
    assert_eq!(
        confirmed_move(&lines.confirmed, 3).map(|m| m.cell),
        Some((10, 10))
    );
    // Stopped unit keeps stride visually, but without confirmed Move memory
    // resolve_order will not invent a green line from pose lag alone.
    assert!(
        confirmed_move(&lines.confirmed, 7)
            .map(|m| m.cell)
            .is_none()
    );
}

#[test]
fn clear_confirmed_batch_single_retain() {
    let mut lines = TargetLines::default();
    upsert_confirmed(&mut lines.confirmed, saved(1, 1, 1));
    upsert_confirmed(&mut lines.confirmed, saved(2, 2, 2));
    upsert_confirmed(&mut lines.confirmed, saved(3, 3, 3));
    upsert_confirmed(&mut lines.confirmed, saved(4, 4, 4));
    // Unsorted multi-id clear: one retain, survivors stay sorted.
    lines.stage_clear(&[4, 1, 3]);
    lines.commit_clear();
    assert_eq!(lines.confirmed, vec![saved(2, 2, 2)]);
    // Empty / single-id paths still work after a batch clear.
    lines.stage_clear(&[]);
    lines.commit_clear();
    assert_eq!(lines.confirmed, vec![saved(2, 2, 2)]);
    lines.stage_clear(&[2]);
    lines.commit_clear();
    assert!(lines.confirmed.is_empty());
}

#[test]
fn confirmed_moves_reuse_stable_id_slots_and_sort() {
    let mut confirmed = Vec::new();
    upsert_confirmed(&mut confirmed, saved(9, 1, 1));
    upsert_confirmed(&mut confirmed, saved(2, 4, 5));
    upsert_confirmed(&mut confirmed, saved(9, 8, 8));
    assert_eq!(confirmed, vec![saved(2, 4, 5), saved(9, 8, 8)]);
    remove_confirmed(&mut confirmed, 2);
    assert_eq!(confirmed, vec![saved(9, 8, 8)]);
}

#[test]
fn prune_drops_deselected_and_dead_confirmed() {
    let mut confirmed = vec![saved(1, 4, 2), saved(2, 5, 5), saved(3, 1, 1)];
    let units = [unit(1, 4, 2, 2), unit(2, 5, 5, 0), {
        let mut dead = unit(3, 1, 1, 1);
        dead.hp = 0;
        dead
    }];
    // Callers sort selected into a scratch buffer; do not assume click order.
    let mut selected = [3u32, 1];
    selected.sort_unstable();
    prune_confirmed(&mut confirmed, &selected, &units, 0);
    // 2 deselected, 3 dead → only living selected id 1 remains.
    assert_eq!(confirmed, vec![saved(1, 4, 2)]);
}

#[test]
fn prune_binary_searches_sorted_selection_not_click_order() {
    let mut confirmed = vec![saved(2, 0, 0), saved(5, 1, 1), saved(9, 2, 2)];
    let units = [unit(2, 0, 0, 1), unit(5, 1, 1, 1), unit(9, 2, 2, 1)];
    // Multi-select click order is descending; sorted scratch is required.
    let mut selected = [9u32, 2];
    selected.sort_unstable();
    assert_eq!(selected, [2, 9]);
    prune_confirmed(&mut confirmed, &selected, &units, 0);
    assert_eq!(confirmed, vec![saved(2, 0, 0), saved(9, 2, 2)]);
}

#[test]
fn world_to_screen_matches_battlefield_origin() {
    assert_eq!(world_to_screen((0, 0), (0, 0)), (ORIGIN_X, ORIGIN_Y));
    assert_eq!(world_to_screen((40, -20), (40, -20)), (ORIGIN_X, ORIGIN_Y));
    assert_eq!(
        world_to_screen((0, 0), (30, 15)),
        (ORIGIN_X + 30, ORIGIN_Y + 15)
    );
}

#[test]
fn pose_xy_binary_searches_sorted_sparse_ids() {
    let poses = [
        Pose {
            id: 2,
            x: 10,
            y: 20,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
        Pose {
            id: 5,
            x: 30,
            y: 40,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
        Pose {
            id: 9,
            x: 50,
            y: 60,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        },
    ];
    assert_eq!(pose_xy(&poses, 5), Some((30, 40)));
    assert_eq!(pose_xy(&poses, 2), Some((10, 20)));
    assert_eq!(pose_xy(&poses, 9), Some((50, 60)));
    assert_eq!(pose_xy(&poses, 1), None);
    assert_eq!(pose_xy(&poses, 7), None);
    assert_eq!(pose_xy(&[], 5), None);
}

#[test]
fn head_size_is_three_by_three() {
    assert_eq!(HEAD, 3);
}
