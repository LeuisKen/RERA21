use super::*;

#[test]
fn sides_are_cut_at_the_border_of_the_picture() {
    let size = (100, 50);
    assert_eq!(cut((3, 4), (90, 40), size), Some(((3, 4), (90, 40))));
    assert_eq!(cut((-10, 10), (10, 20), size), Some(((0, 15), (10, 20))));
    assert_eq!(cut((50, -20), (50, 80), size), Some(((50, 0), (50, 49))));
    assert_eq!(cut((-20, -10), (120, 60), size), Some(((0, 0), (98, 49))));
    assert_eq!(cut((-20, 10), (-1, 40), size), None);
    // Crosses neither border, but no side excludes both ends at once.
    assert_eq!(cut((-30, 20), (10, -30), size), None);
}

/// Steps and shape recorded from the reference client for an event at pixel
/// (79, 51) of a picture of 118 x 108 pixels, with the stock rules.
#[test]
fn the_frame_closes_in_and_settles_with_level_sides() {
    let rules = PingRules {
        radius: 8.0,
        speed: 1.2,
        turn: 0.05,
        fade: 0.1,
    };
    let mut ping = Ping::new(&rules, 79, 180);
    assert_eq!(ping.corners((79, 51))[0], (134, 106));
    ping.advance(&rules, 210);
    assert!((ping.radius - 43.0).abs() < 0.01);
    assert!((ping.angle - (FRAC_PI_4 + 1.5)).abs() < 0.001);
    ping.advance(&rules, 243);
    assert_eq!((ping.radius, ping.settled), (8.0, None));
    ping.advance(&rules, 400);
    assert_eq!(ping.settled, Some(244));
    let [(x, y), ..] = ping.corners((0, 0));
    assert_eq!((x.abs(), y.abs()), (5, 5));
    // Skipped steps lead to the same state.
    let mut stepped = Ping::new(&rules, 79, 180);
    (181..=400).for_each(|tick| stepped.advance(&rules, tick));
    assert_eq!(stepped, ping);
}

fn yuri_state() -> RadarEventState {
    let mut s = RadarEventState::default();
    s.configure(true, &Ini::default());
    s
}

fn classic_state_with_duration(duration: u32) -> RadarEventState {
    let ini = Ini::parse(
        format!(
            "[General]\n\
                 RadarEventSuppressionDistances=2\n\
                 RadarEventVisibilityDurations=200\n\
                 RadarEventDurations={duration}\n"
        )
        .as_bytes(),
    )
    .expect("ini");
    let mut s = RadarEventState::default();
    s.configure(false, &ini);
    s
}

#[test]
fn bridge_repair_alerts_obey_distance_and_expire_between_draws() {
    let mut s = yuri_state();
    let kind = rera21_match::battle::BridgeRepairCue::EVENT_TYPE;
    assert!(s.notify(kind, 10, 10, 12));
    assert!(!s.notify(kind, 13, 14, 211));
    assert!(s.notify(kind, 18, 10, 211));
    assert!(s.notify(kind, 10, 10, 212));
    assert_eq!(s.active().len(), 2);
    assert!(!s.has_visible_marker(212));
}

#[test]
fn yuri_cue_type_index_is_forwarded_raw() {
    let mut s = yuri_state();
    // Allied map Action 55 type 11 → BeaconPlaced.
    s.ingest_cue("11", 4, 5, 10);
    assert_eq!(s.active().len(), 1);
    assert_eq!(s.active()[0].event_type, 11);
    assert_eq!(s.active()[0].x, 4);
    assert_eq!(s.active()[0].y, 5);
}

#[test]
fn mission_and_sensor_events_share_the_zero_based_palette() {
    let magenta = [255, 0, 255, 255];
    let yellow = [255, 255, 0, 255];
    let cyan = [0, 255, 255, 255];
    for mut s in [classic_state_with_duration(37), yuri_state()] {
        for (index, expected) in [magenta, yellow, yellow, magenta, magenta, cyan]
            .into_iter()
            .enumerate()
        {
            s.ingest_cue(&index.to_string(), index as i32, 3, 0);
            assert_eq!(s.active()[index].event_type, index as u8);
            assert_eq!(s.visible_markers(0)[index].high, expected);
        }
        let sensor = rera21_match::battle::SensorCue::EVENT_TYPE;
        assert!(!s.notify(sensor, 5, 3, 1));
        assert!(s.notify(sensor, 20, 3, 1));
        assert_eq!(s.visible_markers(1).last().unwrap().high, cyan);
    }
}

#[test]
fn classic_cue_uses_the_matching_duration_and_visibility_slots() {
    let ini =
        Ini::parse(b"[General]\nRadarEventDurations=17,21\nRadarEventVisibilityDurations=4,6\n")
            .unwrap();
    let mut s = RadarEventState::default();
    s.configure(false, &ini);
    s.ingest_cue("0", 3, 4, 10);
    s.ingest_cue("1", 3, 4, 10);
    assert_eq!(s.visible_markers(13).len(), 2);
    assert_eq!(s.visible_markers(14).len(), 1);
    assert!(s.visible_markers(16).is_empty());
    s.expire(27);
    assert_eq!(s.active()[0].event_type, 1);
    s.expire(31);
    assert!(s.active().is_empty());
}

#[test]
fn unknown_or_blank_type_is_ignored() {
    let mut s = yuri_state();
    s.ingest_cue("", 0, 0, 0);
    s.ingest_cue("99", 0, 0, 0);
    s.ingest_cue("nope", 0, 0, 0);
    assert!(s.active().is_empty());
}

#[test]
fn unique_events_dedupe_within_suppression_distance() {
    let mut s = yuri_state();
    s.ingest_cue("11", 10, 10, 0);
    s.ingest_cue("11", 12, 10, 1); // dist 2 < 8 → suppressed
    assert_eq!(s.active().len(), 1);
    s.ingest_cue("11", 30, 10, 2); // far → kept
    assert_eq!(s.active().len(), 2);
}

#[test]
fn non_unique_events_are_not_suppressed() {
    let mut s = yuri_state();
    // ConstructionComplete (12) is not unique.
    s.ingest_cue("12", 0, 0, 0);
    s.ingest_cue("12", 1, 0, 1);
    assert_eq!(s.active().len(), 2);
}

#[test]
fn classic_near_duplicate_uses_inclusive_range() {
    let mut s = classic_state_with_duration(37);
    s.ingest_cue("0", 0, 0, 0); // type 0, unique via classic 0..=5
    s.ingest_cue("0", 2, 0, 1); // dist 2 <= suppression 2 → suppressed
    assert_eq!(s.active().len(), 1);
    s.ingest_cue("0", 3, 0, 2); // dist 3 > 2 → kept
    assert_eq!(s.active().len(), 2);
}

#[test]
fn events_expire_after_duration() {
    let mut s = yuri_state();
    // BuildingCaptured (10): duration 100.
    s.ingest_cue("10", 1, 1, 0);
    assert_eq!(s.active().len(), 1);
    s.expire(99);
    assert_eq!(s.active().len(), 1);
    s.expire(100);
    assert!(s.active().is_empty());
}

#[test]
fn visibility_zero_or_missing_colors_hide_markers() {
    let mut s = yuri_state();
    s.ingest_cue("10", 1, 1, 0); // BuildingCaptured: visibility 0, no colors
    s.ingest_cue("16", 2, 2, 0); // AllyUnderAttack: visibility 200, no colors
    s.ingest_cue("11", 3, 3, 0); // BeaconPlaced: visible
    let markers = s.visible_markers(0);
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].x, 3);
    assert_eq!(markers[0].high, [255, 255, 0, 255]);
}

#[test]
fn visibility_duration_gates_markers_before_lifetime_ends() {
    let mut s = yuri_state();
    s.ingest_cue("11", 0, 0, 0); // visibility 200, duration 200
    assert_eq!(s.visible_markers(199).len(), 1);
    assert!(s.visible_markers(200).is_empty());
    assert_eq!(s.active().len(), 1);
    s.expire(200);
    assert!(s.active().is_empty());
}

#[test]
fn start_tick_drives_visibility_and_expire_age() {
    let mut s = yuri_state();
    // BeaconPlaced: visibility 200, duration 200; age from original cue stamp.
    s.note_tick(50);
    s.ingest_cue("11", 0, 0, 50);
    assert_eq!(s.visible_markers(50).len(), 1);
    assert_eq!(s.visible_markers(249).len(), 1);
    assert!(s.visible_markers(250).is_empty());
    assert_eq!(s.active().len(), 1);
    s.expire(249);
    assert_eq!(s.active().len(), 1);
    s.expire(250);
    assert!(s.active().is_empty());
    // Rewind battle clock, then ingest under the new watermark.
    assert!(s.note_tick(0));
    s.note_tick(10);
    let mut painted = 0u32;
    s.ingest_cue("11", 1, 1, 10);
    s.for_each_visible_marker(10, |_| painted += 1);
    assert_eq!(painted, 1);
}

#[test]
fn battle_tick_rewind_clears_active_events() {
    let mut s = yuri_state();
    s.note_tick(50);
    s.ingest_cue("11", 0, 0, 50);
    assert_eq!(s.active().len(), 1);
    assert!(s.note_tick(0));
    assert!(s.active().is_empty());
}

/// Late cross-frame cues: battle clock (`note_tick`) vs original cue stamp.
///
/// Mirrors HUD `apply_mission_cues`: `note_tick(battle)` then
/// `ingest_cue(..., cue.tick)`. Late-but-live keeps remaining visibility;
/// expired late cues are skipped; ingest does not move the battle clock.
#[test]
fn delayed_batch_cues_keep_remaining_or_skip_expired() {
    let mut s = yuri_state();
    // BeaconPlaced: visibility 200, duration 200.
    s.note_tick(100);
    s.ingest_cue("11", 0, 0, 50); // age 50 < 200 → remaining window
    assert_eq!(s.active().len(), 1);
    assert_eq!(s.active()[0].start_tick, 50);
    assert_eq!(s.visible_markers(100).len(), 1);
    assert_eq!(s.visible_markers(249).len(), 1);
    assert!(s.visible_markers(250).is_empty());

    // Same-batch second late cue: unique near-dupe suppressed; clock unchanged.
    s.ingest_cue("11", 1, 0, 55);
    assert_eq!(s.active().len(), 1);
    assert_eq!(s.active()[0].x, 0);
    // Rewind from 100 (not from cue stamps) proves ingest did not advance the clock.
    assert!(s.note_tick(99));
    assert!(s.active().is_empty());

    // Expired late cue: age >= duration → skip (no receive-time revive).
    s.note_tick(300);
    s.ingest_cue("11", 3, 3, 50);
    assert!(s.active().is_empty());

    // Session restart then a fresh in-window cue.
    assert!(s.note_tick(0));
    s.note_tick(60);
    s.ingest_cue("11", 9, 9, 40);
    assert_eq!(s.active().len(), 1);
    assert_eq!(s.active()[0].x, 9);
    assert_eq!(s.active()[0].start_tick, 40);
    assert_eq!(s.visible_markers(60).len(), 1);
    assert!(s.visible_markers(240).is_empty()); // age 200
}

#[test]
fn configure_reads_classic_ini_duration_and_visibility() {
    let mut s = classic_state_with_duration(37);
    s.ingest_cue("0", 0, 0, 0);
    // Duration 37 from INI (not Yuri table 400).
    s.expire(36);
    assert_eq!(s.active().len(), 1);
    s.expire(37);
    assert!(s.active().is_empty());

    s.ingest_cue("0", 0, 0, 100);
    assert_eq!(s.visible_markers(100).len(), 1);
    // Visibility 200 from INI.
    assert!(s.visible_markers(300).is_empty());
}
