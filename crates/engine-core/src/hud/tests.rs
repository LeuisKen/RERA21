use super::cameo::{TAB_AIRCRAFT, cameo_page_max_offset, sidebar_tab, type_in_tab_queues};
use super::*;
use crate::canvas::as_pixels;
use crate::input::Input;
use rera21_assets::map::Map;
use rera21_match::battle::Power;
use rera21_match::mission::MissionCue;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Arm wall-clock tip timing so tests do not sleep a real second.
fn settle_hover_tip(
    hud: &mut Hud,
    canvas: &mut Canvas,
    lib: &Library,
    state: &BattleResponse,
    input: &Input,
    land: &Terrain,
) {
    let t0 = hud.ui_clock.unwrap_or_else(Instant::now);
    hud.ui_clock = Some(t0);
    hud.draw(canvas, lib, state, input, 4, land, (0, 0));
    assert!(
        hud.tip.is_empty(),
        "tip must stay hidden during the 1s delay"
    );
    hud.ui_clock = Some(t0 + TIP_SHOW_DELAY);
    *canvas = Canvas::new();
    hud.draw(canvas, lib, state, input, 4, land, (0, 0));
}

/// Slot count for the 8×8 chrome sheets produced by [`test_lib`].
fn test_lib_cameo_slots() -> usize {
    let credits_h = CREDITS_FALLBACK_H;
    let top_h = 32;
    let radar_h = 8;
    let side1_h = 8;
    let side2_h = 8;
    let side3_h = 8;
    let first_repeater_y = credits_h + top_h + radar_h + side1_h;
    let repeater_count = ((CANVAS_H - first_repeater_y - side3_h) / side2_h).max(0) as usize;
    2 * repeater_count
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    push_u16(&mut bytes, files.len() as u16);
    let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
    push_u32(&mut bytes, data_size);
    let mut rel = 0u32;
    for (name, payload) in files {
        push_u32(&mut bytes, rera21_assets::mix::hash_filename(name));
        push_u32(&mut bytes, rel);
        push_u32(&mut bytes, payload.len() as u32);
        rel = rel.saturating_add(payload.len() as u32);
    }
    for (_, payload) in files {
        bytes.extend_from_slice(payload);
    }
    bytes
}

fn write_bytes(path: &std::path::Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(bytes).unwrap();
}

fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0i16.to_le_bytes());
    bytes.extend_from_slice(&w.to_le_bytes());
    bytes.extend_from_slice(&h.to_le_bytes());
    bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
    let header_end = 8 + frames.len() * 24;
    let mut payloads = Vec::new();
    for pixels in frames {
        let offset = (header_end + payloads.len()) as i32;
        // frame header
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.push(1); // compression raw
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&0i32.to_le_bytes());
        bytes.extend_from_slice(&offset.to_le_bytes());
        payloads.extend_from_slice(pixels);
    }
    bytes.extend_from_slice(&payloads);
    bytes
}

fn solid_pal() -> Vec<u8> {
    let mut pal = vec![0u8; 768];
    // index 1 = yellow-ish (6-bit channels)
    pal[3] = 63;
    pal[4] = 56;
    pal[5] = 20;
    pal
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!("rera21-hud-{}-{}-{}", label, std::process::id(), n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_lib() -> (PathBuf, Library) {
    let root = temp_root("hud");
    let nested = td_mix(&[("c.ini", b"1")]);
    write_bytes(
        &root.join("language.mix"),
        &td_mix(&[("cache.mix", nested.as_slice())]),
    );
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", nested.as_slice()),
            ("load.mix", nested.as_slice()),
            ("local.mix", nested.as_slice()),
            ("neutral.mix", nested.as_slice()),
            ("conquer.mix", nested.as_slice()),
            ("generic.mix", nested.as_slice()),
            ("isogen.mix", nested.as_slice()),
            ("cameo.mix", nested.as_slice()),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));

    let pal = solid_pal();
    write_bytes(&root.join("sidebar.pal"), &pal);
    write_bytes(&root.join("cameo.pal"), &pal);
    write_bytes(&root.join("isotem.pal"), &pal);
    write_bytes(
        &root.join("temperat.ini"),
        b"[TileSet0000]\nFileName=clear\nTilesInSet=1\nSetName=Clear\n",
    );

    let px = vec![1u8; 8 * 8];
    let shp = raw_shp(8, 8, &[&px]);
    for name in [
        "side1.shp",
        "side2.shp",
        "side2b.shp",
        "side3.shp",
        "addon.shp",
        "tab00.shp",
        "tab01.shp",
        "tab02.shp",
        "tab03.shp",
        "repair.shp",
        "sell.shp",
        "r-up.shp",
        "r-dn.shp",
        "powerp.shp",
    ] {
        write_bytes(&root.join(name), &shp);
    }
    // Credits + top strip tall enough for contract probes (1145,35) / (1234,34).
    let credits_px = vec![1u8; 168 * CREDITS_FALLBACK_H as usize];
    write_bytes(
        &root.join("credits.shp"),
        &raw_shp(168, CREDITS_FALLBACK_H as i16, &[&credits_px]),
    );
    let top_px = vec![1u8; 168 * 32];
    write_bytes(&root.join("top.shp"), &raw_shp(168, 32, &[&top_px]));
    // Offline emblem frame 0 + blank online last frame.
    let radar_two = raw_shp(8, 8, &[&px, &px]);
    write_bytes(&root.join("radar.shp"), &radar_two);
    // Give the pressed frame distinct pixels to catch hover changing the art.
    let btn_px = vec![1u8; (DIPLO_FALLBACK_W * DIPLO_FALLBACK_H) as usize];
    let diplo_two = raw_shp(
        DIPLO_FALLBACK_W as i16,
        DIPLO_FALLBACK_H as i16,
        &[&btn_px, &vec![2; btn_px.len()]],
    );
    write_bytes(&root.join("diplobtn.shp"), &diplo_two);
    write_bytes(&root.join("optbtn.shp"), &diplo_two);
    // two-frame sell / repair / tabs feedback
    let two = raw_shp(8, 8, &[&px, &px]);
    write_bytes(&root.join("sell.shp"), &two);
    write_bytes(&root.join("repair.shp"), &two);
    for tab in ["tab00.shp", "tab01.shp", "tab02.shp", "tab03.shp"] {
        write_bytes(&root.join(tab), &two);
    }

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    (root, lib)
}

fn empty_land(lib: &Library) -> Terrain {
    let map = Map {
        width: 4,
        height: 4,
        theater: "TEMPERATE".into(),
        local: [0, 0, 4, 4],
        tiles: Vec::new(),
        waypoints: BTreeMap::new(),
        overlays: Vec::new(),
    };
    Terrain::load(lib, "ra2", map).expect("terrain")
}

fn state_with(credits: u32, tick: u32, catalog: Vec<Card>) -> BattleResponse {
    BattleResponse::State {
        tick,
        winner: None,
        units: Box::new(vec![]),
        credits,
        queue: Box::new(vec![]),
        remaining: 0,
        stock: false,
        shots: Box::new(vec![]),
        impacts: None,
        catalog: Box::new(catalog),
        current: None,
        queues: None,
        power: Power {
            output: 200,
            drain: 50,
        },
        depleted: Box::new(vec![]),
        vision: None,
        mission: None,
        cargo: None,
        controls: None,
        deployed: None,
        support: None,
        descents: None,
    }
}

#[test]
fn sheet_runs_preserve_transparency_clipping_and_frame_fallback() {
    let mut image = Image::new(12, 4, vec![]);
    for (i, pixel) in as_pixels_mut(&mut image.pixels).iter_mut().enumerate() {
        if (3..16).contains(&i) || i > 38 {
            pixel.copy_from_slice(&[i as u8, 29, 14, 255]);
        }
    }
    let mut faded = image.clone();
    faded.pixels[15] = 127;
    let frames = vec![image, faded];
    let sheet = ShpArt {
        w: 12,
        h: 4,
        copies: frames.iter().map(sheet_spans).collect(),
        frames,
    };
    assert!(sheet.copies[0].is_some() && sheet.copies[1].is_none());
    let mut a = Canvas::new();
    let mut b = Canvas::new();
    for (x, y, frame) in [
        (12, 17, 0),
        (130, 90, 1),
        (-3, 8, 0),
        (1277, 958, 0),
        (27, 14, 9),
    ] {
        a.blit(&sheet.frames[if frame == 1 { 1 } else { 0 }], x, y);
        sheet.blit(&mut b, frame, x, y);
        assert!(a.pixels == b.pixels);
    }
}

#[test]
fn sidebar_clock_uses_elapsed_seconds_for_the_current_seat() {
    assert_eq!(
        SidebarReadout::for_seat(false, false, 95),
        SidebarReadout::Funds
    );
    assert_eq!(
        SidebarReadout::for_seat(false, true, 95),
        SidebarReadout::Both(95)
    );
    for show_clock in [false, true] {
        assert_eq!(
            SidebarReadout::for_seat(true, show_clock, 95),
            SidebarReadout::Elapsed(95)
        );
    }
    assert_eq!(compact_time(0), "0:00");
    assert_eq!(compact_time(95), "1:35");
    assert_eq!(compact_time(3600), "1:00:00");
    assert_eq!(observer_time(95, None), "00:01:35");
    assert_eq!(observer_time(3600, Some("[%02d:%02d:%02d]")), "[01:00:00]");
    assert_eq!(observer_time(360000, None), "99:59:59");
}

#[test]
fn funds_and_observer_time_each_occupy_the_center_unless_both_are_requested() {
    for side in [0, 1, 2] {
        let hud = Hud {
            side,
            ..Hud::default()
        };
        let mut canvas = Canvas::new();
        let mut ink = |readout, credits| {
            canvas.rect(SIDEBAR_X, 0, SIDEBAR_W, CREDITS_FALLBACK_H, [0, 0, 0, 255]);
            hud.draw_credits_clock(&mut canvas, CREDITS_FALLBACK_H, credits, readout);
            let mut span = (SIDEBAR_W, 0);
            for y in 0..CREDITS_FALLBACK_H {
                for x in 0..SIDEBAR_W {
                    let offset = (y * CANVAS_W + SIDEBAR_X + x) as usize * 4;
                    if canvas.pixels[offset..offset + 4] == sidebar_ink(side) {
                        span = (span.0.min(x), span.1.max(x));
                    }
                }
            }
            span
        };
        let (x, right) = ink(SidebarReadout::Funds, 1000);
        assert!(x > 40 && x < SIDEBAR_W / 2 && right > SIDEBAR_W / 2 && right < 128);
        let observer = ink(SidebarReadout::Elapsed(65), 1000);
        assert_eq!(observer, ink(SidebarReadout::Elapsed(65), 0));
        assert!(observer.0 < x && observer.1 > right);
        let (left, end) = ink(SidebarReadout::Both(65), 1000);
        assert!(left < 32 && end > SIDEBAR_W - 32);
    }
}

#[test]
fn sidebar_scroll_uses_rows_and_stops_at_the_top() {
    let mut hud = Hud::default();
    hud.scroll_sidebar(false);
    assert_eq!(hud.page_offset, CAMEO_COLUMNS);
    hud.scroll_sidebar(true);
    hud.scroll_sidebar(true);
    assert_eq!(hud.page_offset, 0);
}

#[test]
fn pressing_one_control_does_not_activate_a_neighbour_or_replacement() {
    let mut hud = Hud::default();
    let press = hud.begin_control(1145, 35, false).expect("menu");
    assert!(!press.on_press());
    assert!(hud.still_over_control(&press, 1145, 35));
    assert!(!hud.still_over_control(&press, 1234, 34));
    hud.hits.clear();
    hud.push_hit(region(1130, 25, 30, 30, HitKind::Sell, "", ""));
    assert!(!hud.still_over_control(&press, 1145, 35));
}

#[test]
fn top_chrome_opens_diplomacy_and_options() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(1000, 30, Vec::new());
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();

    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let menu = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Briefing))
        .cloned()
        .expect("menu hit");
    assert_eq!(menu.title, "外交");
    assert!(
        contains(&menu, BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y),
        "contract (1145,35) must stay inside the real menu hit"
    );
    assert!(
        hud.click(
            BRIEFING_CONTRACT_X,
            BRIEFING_CONTRACT_Y,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam
        )
        .is_none()
    );
    assert!(hud.menu);
    assert!(hud.paused);

    // Continue from overlay.
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    assert_eq!(hud.panel.page, PanelPage::Diplomacy);
    let cont_x = 1195;
    let cont_y = 915;
    assert!(
        hud.click(
            cont_x, cont_y, &state, &mut input, &mut speed, &land, &mut cam
        )
        .is_none()
    );
    assert!(!hud.menu);
    assert!(!hud.paused);

    // The other crest opens options.
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let pause = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Options))
        .cloned()
        .expect("options hit");
    assert_eq!(pause.title, "选项");
    assert!(
        contains(&pause, OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y),
        "contract (1234,34) must stay inside the real options hit"
    );
    assert!(
        hud.click(
            OPTIONS_CONTRACT_X,
            OPTIONS_CONTRACT_Y,
            &state,
            &mut input,
            &mut speed,
            &land,
            &mut cam
        )
        .is_none()
    );
    assert!(hud.menu && hud.paused);
    assert_eq!(hud.panel.page, PanelPage::Options);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn top_chrome_gutter_does_not_claim_menu_or_pause() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(0, 0, Vec::new());
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    // Dead chrome beside the real buttons must not invent briefing/options ops.
    let gutter = hud
        .hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
        .expect("sidebar absorb");
    assert!(
        matches!(gutter.kind, HitKind::Consume),
        "gutter must consume, not briefing/options"
    );
    assert!(!matches!(gutter.kind, HitKind::Briefing | HitKind::Options));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn top_buttons_show_different_tooltips() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(0, 0, Vec::new());
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut canvas = Canvas::new();

    input.hover = (BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y);
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert_eq!(hud.tip, "外交");
    assert_eq!(
        sample_rgba(&canvas, input.hover.0, input.hover.1),
        [252, 224, 80, 255]
    );

    input.hover = (OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert_eq!(hud.tip, "选项");
    assert_eq!(
        sample_rgba(&canvas, input.hover.0, input.hover.1),
        [252, 224, 80, 255]
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn seed_contract_hits_cover_both_dialog_probes() {
    let mut hud = Hud::default();
    hud.seed_contract_hits();
    assert!(matches!(
        hud.hit_at(BRIEFING_CONTRACT_X, BRIEFING_CONTRACT_Y)
            .map(|h| &h.kind),
        Some(HitKind::Briefing)
    ));
    assert!(matches!(
        hud.hit_at(OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y)
            .map(|h| &h.kind),
        Some(HitKind::Options)
    ));
    assert!(
        matches!(
            hud.hit_at(SIDEBAR_X + 2, CREDITS_FALLBACK_H + 2)
                .map(|h| &h.kind),
            Some(HitKind::Consume)
        ),
        "gutter beside buttons must not be briefing/options"
    );
}

#[test]
fn speed_slider_and_explicit_abort_confirmation() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(0, 0, Vec::new());
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut cam = (0, 0);
    let mut speed = 4;
    let mut click = |hud: &mut Hud, speed: &mut u32, x, y| {
        hud.click(x, y, &state, &mut input, speed, &land, &mut cam)
    };
    for (x, y) in [
        (OPTIONS_CONTRACT_X, OPTIONS_CONTRACT_Y),
        (1195, 237),
        (455, 350),
    ] {
        let _ = click(&mut hud, &mut speed, x, y);
    }
    assert_eq!(hud.panel.page, PanelPage::Controls);
    assert_eq!(speed, 0);
    let _ = click(&mut hud, &mut speed, 649, 350);
    assert_eq!(speed, SLIDER_MAX_SPEED);
    for (x, y) in [(1195, 914), (1195, 336)] {
        let _ = click(&mut hud, &mut speed, x, y);
    }
    assert_eq!(hud.panel.page, PanelPage::Abort);
    assert!(!hud.return_to_menu);
    let _ = click(&mut hud, &mut speed, 1195, 238);
    assert!(hud.return_to_menu && !hud.menu);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_cameo_titles_mark_ready_and_disabled() {
    assert_eq!(
        build_cameo_title("GAPOWR", 600, true, true, "就绪"),
        "GAPOWR 就绪\n$600"
    );
    assert_eq!(
        build_cameo_title("GACNST", 0, false, false, "就绪"),
        "GACNST 未解锁"
    );
    assert_eq!(
        build_cameo_title("GAPOWR", 600, true, false, "就绪"),
        "GAPOWR\n$600"
    );
    // Unlocked + busy (enabled false in live catalog) must still show cost, not 未解锁.
    assert!(!build_cameo_title("GAPOWR", 600, true, false, "就绪").contains("未解锁"));
}

fn sample_rgba(canvas: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * canvas.w + x as usize) * 4;
    [
        canvas.pixels[i],
        canvas.pixels[i + 1],
        canvas.pixels[i + 2],
        canvas.pixels[i + 3],
    ]
}

fn radar_building_unit() -> UnitDto {
    UnitDto {
        id: 1,
        side: 0,
        kind: 2,
        x: 30,
        y: 30,
        hp: 800,
        type_id: Some("GAAIRC".into()),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

#[test]
fn native_mission_message_wraps_before_the_sidebar_and_keeps_timer() {
    let mut mission = mission_radar_offline(false);
    mission.texts = vec!["First line\n".to_owned() + &"long message ".repeat(35)];
    mission.timer_seconds = Some(90);
    let mut c = Canvas::new();
    c.labels.begin();
    let mut hud = Hud::default();
    mission.revision = 1;
    mission.draw_revision = 1;
    hud.post_mission_texts(Some(&mission));
    hud.advance_notices();
    hud.draw_notices(&mut c);
    hud.draw_tactical_timers(&mut c, None, Some(&mission));
    let mut overlay = crate::menu::font::Overlay::new(1280, 960);
    overlay.update(&c.labels);
    let frame = overlay.capture(&c);
    let bar = crate::game::BAR_Y0 as usize;
    let (mut message, mut timer) = (0, 0);
    for (y, row) in frame.pixels.chunks_exact(frame.w * 4).enumerate() {
        assert!(
            as_pixels(&row[BATTLE_W as usize * 4..])
                .iter()
                .all(|p| p[..3] == [0; 3])
        );
        // The countdown is written in the player's color on the bottom edge.
        let written = as_pixels(row).iter().rposition(|p| p[1] > 125);
        if (bar - 20..bar).contains(&y) {
            timer += usize::from(written.is_some_and(|x| x > BATTLE_W as usize - 12));
        } else {
            message += usize::from(written.is_some());
        }
    }
    assert!(message > 16 && timer > 6, "{message} {timer}");
}

#[test]
fn mission_continuation_rows_do_not_start_another_typewriter() {
    let mut m = mission_radar_offline(false);
    m.texts = vec!["one\ntwo".into()];
    m.revision = 1;
    m.draw_revision = 1;
    let mut hud = Hud::default();
    hud.post_mission_texts(Some(&m));
    assert_eq!(hud.notices.len(), 2);
    assert_eq!(hud.advance_notices(), 1);
}

#[test]
fn repeated_mission_labels_post_once_per_action_and_expire_on_ui_time() {
    let mut m = mission_radar_offline(false);
    m.texts = vec!["orders".into()];
    m.revision = 1;
    let mut hud = Hud::default();
    let at = Instant::now();
    hud.set_capture_time(at);
    hud.post_mission_texts(Some(&m));
    assert!(hud.notices.is_empty());
    m.draw_revision = 1;
    hud.post_mission_texts(Some(&m));
    hud.post_mission_texts(Some(&m));
    assert_eq!(hud.notices.len(), 1);
    m.revision = 4;
    m.draw_revision = 3;
    m.texts
        .extend(["orders".into(), "orders".into(), "next".into()]);
    hud.post_mission_texts(Some(&m));
    assert_eq!(hud.notices.len(), 3);
    hud.set_capture_time(at + Duration::from_millis(8640));
    hud.advance_notices();
    assert_eq!(hud.notices.len(), 3);
    hud.set_capture_time(at + Duration::from_millis(8641));
    hud.advance_notices();
    hud.post_mission_texts(Some(&m));
    assert!(hud.notices.is_empty());
}

pub(super) fn mission_radar_offline(offline: bool) -> MissionStatus {
    MissionStatus {
        winner: None,
        timer_seconds: None,
        timer_label: None,
        texts: Vec::new(),
        revision: 0,
        draw_revision: 0,
        cues: Vec::new(),
        input_locked: false,
        chrono_white: 0,
        radar_offline: offline,
    }
}

fn mission_with_cues(cues: Vec<MissionCue>, offline: bool) -> MissionStatus {
    MissionStatus {
        winner: None,
        timer_seconds: None,
        timer_label: None,
        texts: Vec::new(),
        revision: 0,
        draw_revision: 0,
        cues,
        input_locked: false,
        chrono_white: 0,
        radar_offline: offline,
    }
}

fn radar_cue(seq: u32, tick: u32, value: &str, x: i32, y: i32) -> MissionCue {
    MissionCue {
        seq,
        tick,
        kind: CUE_RADAR_EVENT,
        value: value.into(),
        x: Some(x),
        y: Some(y),
        camera_offset: (0, 0),
        duration: None,
    }
}

/// Level land with the cells around (30, 30) in the middle of the open area.
fn radar_land() -> Terrain {
    let cells = (0..80)
        .flat_map(|y| (0..80).map(move |x| (x, y, 0u8, 0u8)))
        .filter(|&(x, y, ..)| (0..79).contains(&(x - y + 39)) && (0..80).contains(&(x + y - 41)));
    crate::terrain::test_terrain_with_map(40, 40, [2, 2, 36, 32], cells.collect())
}

/// Pixels of the cyan alert frame inside the small map.
fn alert_pixels(canvas: &Canvas) -> usize {
    let (w, h) = crate::terrain::radar::WINDOW;
    let hit = |x: i32, y: i32| {
        let [r, g, b, _] = sample_rgba(canvas, x, y);
        r == 0 && g == b && g >= 128
    };
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            hit(
                SIDEBAR_X + RADAR_WINDOW.0 + x,
                CREDITS_FALLBACK_H + 32 + RADAR_WINDOW.1 + y,
            )
        })
        .count()
}

#[test]
fn build_ready_enters_place_mode() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![Card {
        type_id: "GAPOWR".into(),
        kind: 2,
        tab: 0,
        cost: 600,
        ticks: 10,
        w: 1,
        h: 1,
        unlocked: true,
        enabled: true,
        water_bound: false,
        adjacent: 1,
    }];
    let mut state = state_with(5000, 0, catalog);
    if let BattleResponse::State {
        current, queues, ..
    } = &mut state
    {
        *current = Some(Box::new(Current {
            type_id: "GAPOWR".into(),
            remaining: 0,
            total: 10,
            ready: true,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        }));
        *queues = Some(
            vec![QueueView {
                tab: 0,
                head: Current {
                    type_id: "GAPOWR".into(),
                    remaining: 0,
                    total: 10,
                    ready: true,
                    w: 1,
                    h: 1,
                    water_bound: false,
                    adjacent: 1,
                },
                paused: false,
                items: vec!["GAPOWR".into()],
            }]
            .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

    // Use the real drawn ready GAPOWR cameo, not a point that lands on Repair.
    let card = hud
        .hits
        .iter()
        .find(|h| {
            matches!(h.kind, HitKind::Build { ready: true, .. })
                && same_type_id(&h.type_id, "GAPOWR")
        })
        .cloned()
        .expect("visible ready GAPOWR cameo");
    assert!(card.w >= 1 && card.h >= 1);
    let x = card.x + card.w / 2;
    let y = card.y + card.h / 2;
    assert!(
        matches!(
            hud.hit_at(x, y).map(|h| &h.kind),
            Some(HitKind::Build { ready: true, .. })
        ),
        "ready cameo center must hit Build, not Repair"
    );
    let req = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(req.is_none());
    assert_eq!(input.mode, Mode::Place("GAPOWR".into()));
    assert_eq!(hud.take_target_prompt(), Some(TargetPrompt::Placement));
    assert_eq!(hud.take_target_prompt(), None);

    // Esc / right-click cancel leaves Place.
    input.cancel();
    assert_eq!(input.mode, Mode::Normal);

    // Picking up again is a new press, even without a repaint.
    let req = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(req.is_none());
    assert_eq!(hud.take_target_prompt(), Some(TargetPrompt::Placement));
    input.cancel();

    // A cached ready icon must not double the click of a fresh build order.
    let state = state_with(5000, 0, vec![structures_card("GAPOWR")]);
    let req = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(matches!(req, Some(Request::Build { .. })));
    assert_eq!(hud.take_target_prompt(), None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn radar_stays_offline_without_building_no_bright_map() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    // Opening: power surplus but no radar structure, no vision shroud.
    let state = state_with(0, 0, Vec::new());
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    assert!(
        !hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
        "unready radar must not accept locate clicks"
    );
    let absorb = hud
        .hits
        .iter()
        .find(|h| h.y == CREDITS_FALLBACK_H + 32 && h.kind == HitKind::Consume)
        .expect("offline radar absorb hit");
    assert!(absorb.title.is_empty());
    assert!(!absorb.catch_all);

    // Offline keeps SHP emblem only — must not blit the live terrain plate.
    let cx = absorb.x + absorb.w / 2;
    let cy = absorb.y + absorb.h / 2;
    let offline_px = sample_rgba(&canvas, cx, cy);
    assert_ne!(
        offline_px,
        [48, 140, 48, 255],
        "opening without radar must not show a bright live map"
    );
    assert!(!RadarSources::default().online(
        &[],
        &Power {
            output: 200,
            drain: 50,
        },
        &Ini::default()
    ));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn radar_transition_paints_intermediate_art_before_accepting_clicks() {
    let (root, _) = test_lib();
    let off = vec![1u8; 168 * 110];
    let middle = vec![2u8; 168 * 110];
    let on = vec![3u8; 168 * 110];
    write_bytes(
        &root.join("radar.shp"),
        &raw_shp(168, 110, &[&off, &middle, &on]),
    );
    let mut pal = solid_pal();
    pal[6..12].copy_from_slice(&[8, 16, 24, 32, 40, 48]);
    write_bytes(&root.join("sidebar.pal"), &pal);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
    let land = radar_land();
    let mut state = state_with(0, 10, Vec::new());
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    let now = Instant::now();
    let x = SIDEBAR_X + 80;
    let y = CREDITS_FALLBACK_H + 32 + 50;
    let mut sounds = Vec::new();
    let mut paint = |hud: &mut Hud, state: &BattleResponse, ms, speed| {
        hud.ui_clock = Some(now + Duration::from_millis(ms));
        if let Some(online) = hud.draw_battle(
            &mut canvas,
            &lib,
            state,
            &input,
            speed,
            &land,
            (0, 0),
            None,
            None,
            SidebarReadout::Funds,
            None,
        ) {
            sounds.push((ms, online));
        }
        let hit = hud.hit_at(x, y).expect("radar region");
        (sample_rgba(&canvas, x, y), hit.kind)
    };
    hud.set_radar_signal(Some(false));
    assert_eq!(
        paint(&mut hud, &state, 0, 6),
        ([252, 224, 80, 255], HitKind::Consume)
    );
    // The session can grant free radar without a local radar structure.
    hud.set_radar_signal(Some(true));
    assert_eq!(
        paint(&mut hud, &state, 1, 6),
        ([32, 64, 96, 255], HitKind::Consume)
    );
    assert_eq!(
        paint(&mut hud, &state, 63, 9),
        ([32, 64, 96, 255], HitKind::Consume)
    );
    assert_eq!(
        paint(&mut hud, &state, 64, 6),
        ([48, 140, 48, 255], HitKind::Radar)
    );
    if let BattleResponse::State { mission, .. } = &mut state {
        *mission = Some(Box::new(mission_radar_offline(true)));
    }
    assert_eq!(
        paint(&mut hud, &state, 65, 6),
        ([128, 160, 192, 255], HitKind::Consume)
    );
    assert_eq!(
        paint(&mut hud, &state, 128, 6),
        ([32, 64, 96, 255], HitKind::Consume)
    );
    assert_eq!(
        paint(&mut hud, &state, 192, 6),
        ([252, 224, 80, 255], HitKind::Consume)
    );
    assert_eq!(sounds, [(1, true), (65, false)]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn powered_radar_building_enables_locate_and_mission_can_block() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { units, power, .. } = &mut state {
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(
        hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
        "powered GAAIRC must open live radar locate"
    );
    let radar = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Radar))
        .cloned()
        .expect("radar hit");
    let cx = radar.x + radar.w / 2;
    let cy = radar.y + radar.h / 2;
    assert_eq!(sample_rgba(&canvas, cx, cy), [48, 140, 48, 255]);

    // Mission blackout: chrome only, not clickable, no live plate.
    if let BattleResponse::State { mission, .. } = &mut state {
        *mission = Some(Box::new(mission_radar_offline(true)));
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(!hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)));
    let absorb = hud
        .hits
        .iter()
        .find(|h| h.y == CREDITS_FALLBACK_H + 32 && h.kind == HitKind::Consume)
        .expect("mission offline absorb");
    // Offline path must not re-blit the live black plate over chrome.
    let offline_px = sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2);
    assert_ne!(offline_px, [0, 0, 0, 255]);

    // Low power: building present but not live.
    let rules = Ini::default();
    assert!(!RadarSources::default().online(
        &[radar_building_unit()],
        &Power {
            output: 10,
            drain: 50,
        },
        &rules
    ));
    assert!(RadarSources::default().online(
        &[radar_building_unit()],
        &Power {
            output: 200,
            drain: 50,
        },
        &rules
    ));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cue_55_consumes_beacon_and_paints_on_live_radar() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 10, Vec::new());
    if let BattleResponse::State {
        units,
        power,
        mission,
        tick,
        ..
    } = &mut state
    {
        *tick = 10;
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 10, "5", 30, 30)],
            false,
        )));
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    assert_eq!(hud.radar_events.active().len(), 1);
    assert_eq!(hud.radar_events.active()[0].event_type, 5);
    assert_eq!(hud.last_cue_seq, 1);
    let markers = hud.radar_events.visible_markers(10);
    assert_eq!(markers.len(), 1);
    assert_eq!(markers[0].high, [0, 255, 255, 255]);
    assert!(
        hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
        "live radar must accept locate while cue markers are active"
    );
    assert!(alert_pixels(&canvas) > 0, "a live radar shows the frame");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cue_55_hidden_when_radar_offline_but_state_retained() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 5, Vec::new());
    if let BattleResponse::State {
        units,
        power,
        mission,
        tick,
        ..
    } = &mut state
    {
        *tick = 5;
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 5, "5", 29, 29)],
            true,
        )));
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    assert_eq!(hud.radar_events.active().len(), 1, "ingest ignores offline");
    assert!(
        !hud.hits.iter().any(|h| matches!(h.kind, HitKind::Radar)),
        "offline mission must not open locate"
    );
    let absorb = hud
        .hits
        .iter()
        .find(|h| h.y == CREDITS_FALLBACK_H + 32 && h.kind == HitKind::Consume)
        .cloned()
        .expect("offline absorb");
    // No live plate → no marker paint path (terrain colour must not appear).
    let mid = sample_rgba(&canvas, absorb.x + absorb.w / 2, absorb.y + absorb.h / 2);
    assert_ne!(mid, [48, 140, 48, 255]);
    assert_eq!(alert_pixels(&canvas), 0, "an offline radar shows no frame");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cue_55_dedupe_and_battle_restart_clear() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 20, Vec::new());
    if let BattleResponse::State {
        units,
        power,
        mission,
        tick,
        ..
    } = &mut state
    {
        *tick = 20;
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
        // Classic unique types 0..=5: two near GenericCombat cues → one kept.
        // One cell apart, within the default suppression distance.
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 20, "1", 30, 30), radar_cue(2, 20, "1", 30, 31)],
            false,
        )));
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 1);
    assert_eq!(hud.last_cue_seq, 2);

    // Tick rewind (session restart) clears alerts and restores seq consumption
    // without manually clearing last_cue_seq.
    if let BattleResponse::State { mission, tick, .. } = &mut state {
        *tick = 0;
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 0, "1", 29, 29)],
            false,
        )));
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 1);
    assert_eq!(hud.radar_events.active()[0].x, 29);
    assert_eq!(hud.last_cue_seq, 1);

    let _ = fs::remove_dir_all(&root);
}

/// `Hud.apply_mission_cues` via draw: late cues keep remaining visibility;
/// expired late cues skip; multi-step age uses original cue.tick.
#[test]
fn cue_55_late_and_expired_follow_battle_tick_not_receive_time() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 100, Vec::new());
    if let BattleResponse::State {
        units,
        power,
        mission,
        tick,
        ..
    } = &mut state
    {
        *tick = 100;
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
        // Classic "2" → GenericNonCombat: visibility 200, duration 400 (Yuri table).
        // cue.tick=50 with battle=100 → age 50, remaining visible window.
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 50, "5", 30, 30)],
            false,
        )));
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 1);
    assert_eq!(hud.radar_events.active()[0].start_tick, 50);
    assert_eq!(hud.radar_events.visible_markers(100).len(), 1);
    assert!(alert_pixels(&canvas) > 0);

    // Cross-step: same cue already consumed; age still from start_tick 50.
    if let BattleResponse::State { tick, .. } = &mut state {
        *tick = 150;
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 1);
    assert_eq!(hud.radar_events.active()[0].start_tick, 50);
    assert_eq!(hud.radar_events.visible_markers(150).len(), 1);

    // Both the old alert and a new expired late cue are over. The lifetime
    // counts from the moment the frame comes to rest.
    if let BattleResponse::State { mission, tick, .. } = &mut state {
        *tick = 700;
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 50, "5", 30, 30), radar_cue(2, 50, "5", 29, 29)],
            false,
        )));
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(
        hud.radar_events.active().is_empty(),
        "expired late cues must not restart at receive time"
    );

    let _ = fs::remove_dir_all(&root);
}

/// Mixed loose rulesmd.ini must not flip RA2 cue indexing; Yuri stays zero-based.
#[test]
fn cue_55_type_base_follows_profile_across_mixed_ini_switch() {
    let (root, _) = test_lib();
    // Both editions present so file-presence inference would mis-classify RA2.
    write_bytes(
        &root.join("rules.ini"),
        b"[General]\nRadarEventDurations=400\nRadarEventVisibilityDurations=200\nRadarEventSuppressionDistances=8\n",
    );
    write_bytes(
        &root.join("rulesmd.ini"),
        b"[General]\nRadarEventDurations=999\nRadarEventVisibilityDurations=200\nRadarEventSuppressionDistances=8\n",
    );
    write_bytes(&root.join("art.ini"), b"[Animations]\nTag=ra2\n");
    write_bytes(&root.join("artmd.ini"), b"[Animations]\nTag=md\n");
    // Yuri required packs so the same tree can reopen as either profile.
    let nested = td_mix(&[("c.ini", b"1")]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(
        &root.join("ra2md.mix"),
        &td_mix(&[
            ("cachemd.mix", nested.as_slice()),
            ("ntrlmd.mix", nested.as_slice()),
            ("conqmd.mix", nested.as_slice()),
            ("genermd.mix", nested.as_slice()),
            ("isogenmd.mix", nested.as_slice()),
            ("cameomd.mix", nested.as_slice()),
        ]),
    );
    write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"1")]));

    let ra2 = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen ra2");
    assert!(ra2.has("rulesmd.ini"));
    assert!(!ra2.uses_yuri_radar_events());
    assert_eq!(ra2.rules_ini_names()[0], "rules.ini");
    assert_eq!(ra2.art_ini_names()[0], "art.ini");
    let land = radar_land();
    let mut state = state_with(0, 10, Vec::new());
    if let BattleResponse::State {
        units,
        power,
        mission,
        tick,
        ..
    } = &mut state
    {
        *tick = 10;
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 10, "0", 30, 30), radar_cue(2, 10, "1", 29, 30)],
            false,
        )));
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &ra2, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 2);
    assert_eq!(hud.radar_events.active()[0].event_type, 0);
    assert_eq!(hud.radar_events.active()[1].event_type, 1);
    // RA2 must bind classic rules.ini first despite rulesmd.ini being present.
    assert_eq!(
        hud.rules_ini()
            .and_then(|i| i.get("General", "RadarEventDurations")),
        Some("400")
    );

    let yuri = Library::open(std::slice::from_ref(&root), "yuri").expect("reopen yuri");
    assert!(yuri.uses_yuri_radar_events());
    assert_eq!(yuri.rules_ini_names()[0], "rulesmd.ini");
    assert_eq!(yuri.art_ini_names()[0], "artmd.ini");
    let land = radar_land();
    if let BattleResponse::State { mission, tick, .. } = &mut state {
        *tick = 10;
        // Yuri zero-based: "0"→0, "1"→1.
        *mission = Some(Box::new(mission_with_cues(
            vec![radar_cue(1, 10, "0", 30, 30), radar_cue(2, 10, "1", 29, 30)],
            false,
        )));
    }
    let mut hud = Hud::default();
    canvas = Canvas::new();
    hud.draw(&mut canvas, &yuri, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.radar_events.active().len(), 2);
    assert_eq!(hud.radar_events.active()[0].event_type, 0);
    assert_eq!(hud.radar_events.active()[1].event_type, 1);
    assert_eq!(
        hud.rules_ini()
            .and_then(|i| i.get("General", "RadarEventDurations")),
        Some("999")
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn repair_and_sell_toggle_modes() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(0, 0, Vec::new());
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

    let repair = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Repair))
        .cloned()
        .expect("repair hit");
    assert!(repair.w >= 1 && repair.h >= 1);
    let _ = hud.click(
        repair.x, repair.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Repair);
    assert_eq!(hud.take_button_sound(), Some("genericclick"));

    let sell = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Sell))
        .cloned()
        .expect("sell hit");
    assert!(sell.w >= 1 && sell.h >= 1);
    assert!(
        sell.x >= repair.x + repair.w || repair.x >= sell.x + sell.w,
        "repair/sell hot zones must not overlap"
    );
    let _ = hud.click(
        sell.x, sell.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Sell);
    assert_eq!(hud.take_button_sound(), Some("genericclick"));
    // The keys for the same modes are silent.
    hud.sidebar_command(crate::commands::Command::ToggleSell, &mut input);
    assert_eq!(input.mode, Mode::Normal);
    assert_eq!(hud.take_button_sound(), None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mission_input_lock_blocks_sidebar_but_keeps_options_menu() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { mission, .. } = &mut state {
        let mut status = mission_radar_offline(false);
        status.input_locked = true;
        *mission = Some(Box::new(status));
    }
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

    let repair = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Repair))
        .cloned()
        .expect("repair hit");
    let _ = hud.click(
        repair.x, repair.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(
        input.mode,
        Mode::Normal,
        "repair must stay inert while locked"
    );

    let sell = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Sell))
        .cloned()
        .expect("sell hit");
    let _ = hud.click(
        sell.x, sell.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(
        input.mode,
        Mode::Normal,
        "sell must stay inert while locked"
    );

    assert!(
        !hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input),
        "sidebar tabs must not arm placement while locked"
    );
    assert!(
        hud.right_click(repair.x, repair.y, &state, false, &mut input)
            .is_none()
    );

    let options = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Options))
        .cloned()
        .expect("options hit");
    assert!(hud.begin_control(options.x, options.y, true).is_some());
    assert!(hud.begin_control(repair.x, repair.y, true).is_none());
    let _ = hud.click(
        options.x, options.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert!(hud.menu, "Options crest still opens the menu during a lock");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mission_input_lock_suppresses_field_name_tips() {
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    let mut input = Input::default();
    input.hover = (40, 40);
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { units, mission, .. } = &mut state {
        units.push(UnitDto {
            id: 7,
            ..radar_building_unit()
        });
        let mut status = mission_radar_offline(false);
        status.input_locked = true;
        *mission = Some(Box::new(status));
    }
    let t = Instant::now();
    hud.set_capture_time(t);
    hud.draw_field_tip(&mut c, input.hover, 7, "A", None);
    hud.set_capture_time(t + TIP_SHOW_DELAY);
    hud.tip = "Sample".into();
    hud.draw_field_tip(&mut c, input.hover, 7, "A", None);
    assert!(hud.tip_bounds.is_some());
    hud.draw_battle(
        &mut c,
        &lib,
        &state,
        &input,
        4,
        &land,
        (0, 0),
        None,
        Some(7),
        SidebarReadout::Funds,
        None,
    );
    assert!(
        hud.tip.is_empty() && hud.tip_bounds.is_none(),
        "field names stay hidden while input is locked"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cameo_name_prefers_art_cameo_field() {
    let art = Ini::parse(b"[GAPOWR]\nCameo=gapowricon\n[GAAIRC]\nCameo=gaairicon\n").unwrap();
    let rules = Ini::default();
    assert_eq!(
        resolve_cameo_shp_name(&art, &rules, "GAPOWR").as_deref(),
        Some("gapowricon.shp")
    );
    assert_eq!(
        resolve_cameo_shp_name(&art, &rules, "GARADR").as_deref(),
        Some("gaairicon.shp")
    );
}

fn structures_card(type_id: &str) -> Card {
    Card {
        type_id: type_id.into(),
        kind: 2,
        tab: 0,
        cost: 600,
        ticks: 10,
        w: 1,
        h: 1,
        unlocked: true,
        enabled: true,
        water_bound: false,
        adjacent: 1,
    }
}

fn state_with_queue(
    catalog: Vec<Card>,
    head: Current,
    paused: bool,
    items: Vec<String>,
) -> BattleResponse {
    let mut state = state_with(5000, 0, catalog);
    if let BattleResponse::State {
        current, queues, ..
    } = &mut state
    {
        *current = Some(Box::new(head.clone()));
        *queues = Some(
            vec![QueueView {
                tab: 0,
                head,
                paused,
                items,
            }]
            .into_boxed_slice(),
        );
    }
    state
}

fn find_build_hit(hud: &Hud, type_id: &str) -> HitRegion {
    hud.hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Build { .. }) && same_type_id(&h.type_id, type_id))
        .cloned()
        .expect("build cameo hit")
}

#[test]
fn changing_tabs_between_paints_rebinds_controls_before_mouse_capture() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let state = state_with(
        1000,
        1,
        vec![
            structures_card("PLANT"),
            Card {
                tab: TAB_DEFENSE,
                ..structures_card("FORT")
            },
        ],
    );
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut cam = (0, 0);
    let mut speed = 5;
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let count = hud.hits.len();
    let cell = find_build_hit(&hud, "PLANT");
    let (x, y) = (cell.x + cell.w / 2, cell.y + cell.h / 2);
    let previous = hud.begin_control(x, y, false).unwrap();
    assert!(previous.on_press());
    hud.sidebar_command(crate::commands::Command::Tab(TAB_DEFENSE), &mut input);
    hud.sync_catalog_input(&state);
    assert!(!hud.still_over_control(&previous, x, y));
    let current = hud.begin_control(x, y, false).unwrap();
    assert!(hud.still_over_control(&current, x, y));
    assert!(matches!(
        hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam),
        Some(Request::Build { type_id }) if type_id == "FORT"
    ));
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    assert_eq!(hud.hits.len(), count);
    assert!(hud.still_over_control(&current, x, y));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn full_queue_rejection_uses_live_orders_and_skips_other_gates_and_resume() {
    let start = serde_json::json!({
        "op": "start", "profileId": "ra2", "width": 12, "height": 10, "blocked": [],
        "rules": {
            "General": [["MaximumQueuedObjects", "1"]],
            "BuildingTypes": [["0", "DEPOT"]],
            "InfantryTypes": [["0", "GI"], ["1", "HERO"], ["2", "SCOUT"], ["3", "COSTLY"]],
            "DEPOT": [["Strength", "500"], ["Factory", "InfantryType"]],
            "GI": [["Strength", "100"], ["TechLevel", "1"], ["Cost", "100"]],
            "HERO": [["Strength", "100"], ["TechLevel", "1"], ["Cost", "100"], ["BuildLimit", "1"]],
            "SCOUT": [["Strength", "100"], ["TechLevel", "1"], ["Cost", "100"]],
            "COSTLY": [["Strength", "100"], ["TechLevel", "1"], ["Cost", "20000"]]
        },
        "types": {"1": "DEPOT", "2": "GI"},
        "units": [
            {"id": 1, "side": 0, "kind": 2, "x": 2, "y": 2, "hp": 500},
            {"id": 2, "side": 1, "kind": 0, "x": 9, "y": 8, "hp": 100}
        ]
    });
    let mut session = rera21_match::battle::BattleSession::new();
    let mut state = session.handle(&serde_json::to_vec(&start).unwrap());
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut hud = Hud {
        active_tab: TAB_INFANTRY,
        tabs: tabs::Tabs::showing(TAB_INFANTRY),
        ..Hud::default()
    };
    let mut input = Input::default();
    hud.draw(&mut Canvas::new(), &lib, &state, &input, 4, &land, (0, 0));
    // All clicks use the first paint. A queued type can hit BuildLimit while
    // another unit in the same factory is still orderable.
    let click = |hud: &mut Hud, input: &mut Input, state: &BattleResponse, id: &str| {
        let h = find_build_hit(hud, id);
        let (x, y) = (h.x + h.w / 2, h.y + h.h / 2);
        hud.click(x, y, state, input, &mut 4, &land, &mut (0, 0))
    };
    for id in ["GI", "HERO"] {
        let req = click(&mut hud, &mut input, &state, id).unwrap();
        assert!(!hud.take_queue_rejection(Some(&session)));
        state = session.dispatch(req);
    }
    for (id, rejected) in [
        ("GI", true),
        ("SCOUT", true),
        ("HERO", false),
        ("COSTLY", false),
    ] {
        assert!(click(&mut hud, &mut input, &state, id).is_none());
        assert_eq!(hud.take_queue_rejection(Some(&session)), rejected, "{id}");
        assert!(!hud.take_queue_rejection(Some(&session)));
    }
    let h = find_build_hit(&hud, "GI");
    let pause = hud
        .right_click(h.x + h.w / 2, h.y + h.h / 2, &state, false, &mut input)
        .unwrap();
    state = session.dispatch(pause);
    assert!(!hud.take_queue_rejection(Some(&session)));
    let resume = click(&mut hud, &mut input, &state, "GI").unwrap();
    assert!(!hud.take_queue_rejection(Some(&session)));
    let BattleResponse::State {
        queues: Some(queues),
        ..
    } = session.dispatch(resume)
    else {
        panic!("expected a resumed queue");
    };
    assert!(!queues[0].paused);
    assert_eq!(queues[0].items, ["GI", "HERO"]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn production_pause_resume_cancel_and_empty_consume() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![structures_card("GAPOWR")];
    let mut state = state_with_queue(
        catalog,
        Current {
            type_id: "GAPOWR".into(),
            remaining: 5,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let mut input = Input::default();
    input.selected = vec![42];
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

    let card = find_build_hit(&hud, "GAPOWR");
    assert!(card.w >= 1 && card.h >= 1);
    let x = card.x + card.w / 2;
    let y = card.y + card.h / 2;
    assert!(
        matches!(
            hud.hit_at(x, y).map(|h| &h.kind),
            Some(HitKind::Build {
                ready: false,
                paused: false,
                is_head: true,
                queued: true,
                ..
            })
        ),
        "cameo center must hit the in-progress Build card"
    );

    // Move onto a shown tooltip and right-click between two presentations.
    input.hover = (x + 1, y);
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(!hud.tip.is_empty());
    let pause = hud.right_click(x, y, &state, false, &mut input);
    assert!(hud.tip.is_empty() && hud.tip_bounds.is_none());
    assert!(matches!(
        pause,
        Some(Request::PauseBuild { type_id }) if same_type_id(&type_id, "GAPOWR")
    ));
    assert_eq!(input.selected, vec![42], "selection preserved on pause");

    // Reflect paused queue and left-click resume.
    if let BattleResponse::State {
        current, queues, ..
    } = &mut state
    {
        *current = Some(Box::new(Current {
            type_id: "GAPOWR".into(),
            remaining: 5,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        }));
        *queues = Some(
            vec![QueueView {
                tab: 0,
                head: Current {
                    type_id: "GAPOWR".into(),
                    remaining: 5,
                    total: 10,
                    ready: false,
                    w: 1,
                    h: 1,
                    water_bound: false,
                    adjacent: 1,
                },
                paused: true,
                items: vec!["GAPOWR".into()],
            }]
            .into_boxed_slice(),
        );
    }
    assert!(hud.right_click(x, y, &state, false, &mut input).is_none());
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    hud.ui_clock = Some(hud.ui_now() + TIP_SHOW_DELAY);
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    assert!(
        hud.tip.is_empty(),
        "pause stays quiet until the pointer moves"
    );
    let resume = hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(matches!(
        resume,
        Some(Request::Build { type_id }) if same_type_id(&type_id, "GAPOWR")
    ));
    assert_eq!(input.selected, vec![42]);

    // Right-click paused head → cancel.
    let cancel = hud.right_click(x, y, &state, false, &mut input);
    assert!(matches!(
        cancel,
        Some(Request::CancelBuild { type_id: Some(ref id) }) if same_type_id(id, "GAPOWR")
    ));
    assert_eq!(input.selected, vec![42]);

    // Empty slot right-click consumes (no production request).
    let empty = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Consume) && !h.catch_all && h.w >= 8)
        .cloned()
        .expect("empty cameo slot");
    let ex = empty.x + empty.w / 2;
    let ey = empty.y + empty.h / 2;
    assert!(hud.right_click(ex, ey, &state, false, &mut input).is_none());
    assert_eq!(
        input.selected,
        vec![42],
        "empty sidebar must not clear selection"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ready_right_click_cancels_and_leaves_place() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![structures_card("GAPOWR")];
    let state = state_with_queue(
        catalog,
        Current {
            type_id: "GAPOWR".into(),
            remaining: 0,
            total: 10,
            ready: true,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let mut input = Input::default();
    input.mode = Mode::Place("GAPOWR".into());
    input.selected = vec![7];
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    let x = card.x + card.w / 2;
    let y = card.y + card.h / 2;
    assert!(matches!(
        hud.hit_at(x, y).map(|h| &h.kind),
        Some(HitKind::Build {
            ready: true,
            queued: true,
            ..
        })
    ));
    let req = hud.right_click(x, y, &state, false, &mut input);
    assert!(matches!(
        req,
        Some(Request::CancelBuild { type_id: Some(ref id) }) if same_type_id(id, "GAPOWR")
    ));
    assert_eq!(input.mode, Mode::Normal);
    assert_eq!(input.selected, vec![7]);
    assert_eq!(hud.take_target_prompt(), None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn locked_catalog_cards_hidden_unlocked_and_queued_compact_from_first_slot() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut locked = structures_card("GACNST");
    locked.enabled = false;
    locked.unlocked = false;
    let mut locked2 = structures_card("GAPILE");
    locked2.enabled = false;
    locked2.unlocked = false;
    let mut locked3 = structures_card("GAWEAP");
    locked3.enabled = false;
    locked3.unlocked = false;
    let mut queued_locked = structures_card("GAREFN");
    queued_locked.enabled = false;
    queued_locked.unlocked = false;
    let mut busy = structures_card("GAPOWR");
    busy.enabled = false;
    let catalog = vec![locked, locked2, locked3, busy, queued_locked];
    let state = state_with_queue(
        catalog,
        Current {
            type_id: "GAREFN".into(),
            remaining: 4,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        true,
        vec!["GAREFN".into()],
    );
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let build_hits: Vec<&HitRegion> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .collect();
    assert_eq!(
        build_hits.len(),
        2,
        "only unlocked GAPOWR and queued GAREFN must show"
    );
    assert!(same_type_id(&build_hits[0].type_id, "GAPOWR"));
    assert!(same_type_id(&build_hits[1].type_id, "GAREFN"));

    let first = &build_hits[0];
    let second = &build_hits[1];
    assert_eq!(first.y, second.y, "two cards share the first row");
    assert!(
        first.x < second.x,
        "unlocked power plant must lead from slot 0"
    );
    assert!(
        matches!(
            second.kind,
            HitKind::Build {
                is_head: true,
                queued: true,
                paused: true,
                enabled: false,
                ..
            }
        ),
        "queued locked card stays for pause/cancel"
    );
    // Busy unlocked power plant tip must keep cost, never the locked mark.
    assert!(
        !first.title.contains("未解锁"),
        "busy unlocked cameo must not read as locked: {}",
        first.title
    );
    assert!(
        first.title.contains('$') || first.title.contains("GAPOWR"),
        "busy unlocked tip keeps identity/cost"
    );
    let tip_title = first.title.clone();
    let tip_hit = (first.x, first.y, first.w, first.h);

    input.hover = (tip_hit.0 + 1, tip_hit.1 + 1);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert_eq!(hud.tip, tip_title);
    let (bx, by, bw, _) = hud.tip_bounds.expect("tip plate bounds");
    assert_eq!(bx, (tip_hit.0 + tip_hit.2 - 5).min(CANVAS_W - bw));
    assert_eq!(by, tip_hit.1 + tip_hit.3 - 5);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn field_names_wait_for_the_same_object_and_stay_inside_the_view() {
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    let t = Instant::now();
    let pos = (BATTLE_W - 2, crate::game::BAR_Y0 - 2);
    hud.set_capture_time(t);
    hud.draw_field_tip(&mut c, pos, 7, "A", None);
    assert!(hud.tip_bounds.is_none());
    hud.set_capture_time(t + TIP_SHOW_DELAY);
    hud.tip = "Sample".into();
    hud.draw_field_tip(&mut c, pos, 7, "A", None);
    let (x, y, w, h) = hud.tip_bounds.unwrap();
    assert!(x >= 0 && y >= 0 && x + w <= BATTLE_W && y + h <= pos.1);
    hud.draw_field_tip(&mut c, pos, 8, "B", None);
    assert!(hud.tip.is_empty() && hud.tip_bounds.is_none());
    hud.set_capture_time(t + TIP_SHOW_DELAY * 2);
    assert!(hud.tip_ready(pos, None));
    hud.set_capture_time(t + TIP_SHOW_DELAY * 2 + TIP_HIDE_AFTER);
    assert!(!hud.tip_ready(pos, None));
    assert!(hud.tip_suppress);
    hud.clear_hover_tip_state();
    assert!(!hud.tip_suppress);
}

#[test]
fn dual_column_tips_follow_card_corners_and_fit_the_screen() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![vehicle_card("MTNK", true), vehicle_card("HTNK", true)];
    let state = state_with_queues(catalog, None, Vec::new());
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let builds: Vec<_> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .cloned()
        .collect();
    assert!(builds.len() >= 2, "need both cameo columns");
    let left = &builds[0];
    let right = &builds[1];
    assert!(left.x < right.x, "column 0 then column 1");
    assert_eq!(right.x - left.x, left.w + CAMEO_COLUMN_GAP);

    for card in [left, right] {
        input.hover = (card.x + 1, card.y + 1);
        canvas = Canvas::new();
        if card.x == left.x {
            settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
        } else {
            hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        }
        assert_eq!(hud.tip, card.title, "visible tip transfers immediately");
        let (x, y, w, h) = hud.tip_bounds.expect("card tip");
        if card.x == left.x {
            assert_eq!(x, (card.x + card.w - 5).min(CANVAS_W - w));
        } else {
            assert_eq!(x, (card.x + 5 + TIP_PAD_X - w).max(SIDEBAR_X));
        }
        assert_eq!(y, card.y + card.h - 5);
        assert!(w < 200 && y + h <= CANVAS_H);
    }
    let repair = hud
        .hits
        .iter()
        .find(|h| h.kind == HitKind::Repair)
        .unwrap()
        .clone();
    input.hover = (repair.x + 1, repair.y);
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.tip, "Repair Mode", "transfer from card to button");
    input.hover.0 += 1;
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert_eq!(
        hud.tip, "Repair Mode",
        "motion inside button restarts delay"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn radar_unit_rgba_neutral_seat_and_campaign() {
    use radar::radar_unit_rgba;
    let mut seats = [None; rera21_profiles::seats::SIDE_SLOTS];
    seats[0] = Some(0);
    seats[1] = Some(1);
    seats[4] = Some(5);

    let rgb = crate::art::PLAYER_COLORS[1];
    assert_eq!(
        radar_unit_rgba(1, &seats),
        [rgb[0], rgb[1], rgb[2], 255],
        "the seat color also applies while selected"
    );
    assert_eq!(radar_unit_rgba(3, &seats), [200, 200, 200, 255]);
    assert_eq!(
        radar_unit_rgba(0, &seats),
        [
            crate::art::PLAYER_COLORS[0][0],
            crate::art::PLAYER_COLORS[0][1],
            crate::art::PLAYER_COLORS[0][2],
            255
        ]
    );
    assert_eq!(
        radar_unit_rgba(4, &seats),
        [
            crate::art::PLAYER_COLORS[5][0],
            crate::art::PLAYER_COLORS[5][1],
            crate::art::PLAYER_COLORS[5][2],
            255
        ]
    );

    let campaign = [None; rera21_profiles::seats::SIDE_SLOTS];
    assert_eq!(radar_unit_rgba(0, &campaign), [57, 252, 57, 255]);
    assert_eq!(radar_unit_rgba(1, &campaign), [252, 57, 57, 255]);
    assert_eq!(radar_unit_rgba(3, &campaign), [200, 200, 200, 255]);
}

#[test]
fn set_seat_colors_keeps_independent_extended_palette_indices() {
    let mut hud = Hud::default();
    let mut colors = [None; rera21_profiles::seats::SIDE_SLOTS];
    colors[0] = Some(9);
    colors[161] = Some(159);
    colors[4] = Some(2);
    hud.set_seat_colors(colors);
    assert_eq!(hud.seat_colors[0], Some(9));
    assert_eq!(hud.seat_ink(161), Some(crate::seat_color::rgba(159)));
    assert_eq!(
        radar::radar_unit_rgba(161, &hud.seat_colors),
        crate::seat_color::rgba(159)
    );
    assert_eq!(hud.seat_colors[4], Some(2));
    assert_eq!(hud.seat_colors[1], None);
}

#[test]
fn live_radar_paints_ground_buildings_and_frames() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { units, power, .. } = &mut state {
        **units = vec![radar_building_unit()];
        *power = Power {
            output: 200,
            drain: 50,
        };
    }
    let mut hud = Hud::default();
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(
        &mut canvas,
        &lib,
        &state,
        &input,
        4,
        &land,
        land.world(24, 24),
    );
    let radar = land.radar();
    let (left, top) = (
        SIDEBAR_X + RADAR_WINDOW.0 + radar.origin().0,
        CREDITS_FALLBACK_H + 32 + RADAR_WINDOW.1 + radar.origin().1,
    );
    let (px, py) = radar.point(30 * 256 + 128, 30 * 256 + 128);
    let at = |x: i32, y: i32| sample_rgba(&canvas, left + x, top + y);
    assert_eq!(at(px, py), [57, 252, 57, 255]);
    assert_eq!(at(px + 12, py), [48, 140, 48, 255]);
    let (w, h) = (radar.plate().w as i32, radar.plate().h as i32);
    let trim = sidebar_ink(0);
    for (x, y) in [(-1, -1), (w, h), (-1, h / 2), (w / 2, h)] {
        assert_eq!(at(x, y), trim, "border {x},{y}");
    }
    assert_ne!(at(-3, h / 2), trim);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn slot_mask_clips_offset_and_preserves_transparent_indices() {
    let mut frame = rera21_assets::shp::Frame {
        x: -2,
        y: 1,
        width: 4,
        height: 2,
        pixels: vec![0, 1, 2, 0, 4, 5, 0, 7],
    };
    let img = slot_mask(&frame);
    assert_eq!((img.w, img.h), (60, 48));
    assert_eq!(&img.pixels[240..248], &[0, 0, 0, 128, 0, 0, 0, 0]);
    assert_eq!(&img.pixels[480..488], &[0, 0, 0, 0, 0, 0, 0, 128]);
    frame.x = 59;
    frame.y = 47;
    frame.pixels[0] = 1;
    assert_eq!(
        slot_mask(&frame).pixels.iter().filter(|&&v| v != 0).count(),
        1
    );
}

#[test]
fn touch_cameos_fit_once_and_leave_native_images_unchanged() {
    for (w, h, left, top, width, height) in [
        (60, 48, 0, 0, 60, 48),
        (120, 48, 0, 12, 60, 24),
        (4, 8, 18, 0, 24, 48),
        (1, 500, 29, 0, 1, 48),
    ] {
        let card = CameoImage {
            original: Image::new(w, h, vec![255; w * h * 4]),
            touch: Default::default(),
        };
        let mobile = card.for_layout(true);
        assert!(std::ptr::eq(mobile, card.for_layout(true)));
        assert!(std::ptr::eq(card.for_layout(false), &card.original));
        assert_eq!(card.touch.get().is_none(), (w, h) == (60, 48));
        assert_eq!((mobile.w, mobile.h), (60, 48));
        for (i, pixel) in as_pixels(&mobile.pixels).iter().enumerate() {
            let inside =
                (left..left + width).contains(&(i % 60)) && (top..top + height).contains(&(i / 60));
            assert_eq!(pixel[3], if inside { 255 } else { 0 });
        }
    }
}

#[test]
fn touch_mixed_cards_and_clock_keep_hits_inside_the_grid_across_folds() {
    let (root, _) = test_lib();
    for (name, w, h) in [
        ("wideicon", 200, 48),
        ("tallicon", 16, 180),
        ("xxicon", 210, 84),
    ] {
        let pixels = vec![1; w as usize * h as usize];
        write_bytes(
            &root.join(format!("{name}.shp")),
            &raw_shp(w, h, &[&pixels]),
        );
    }
    let frame = vec![1; 400 * 48];
    write_bytes(
        &root.join("gclock2.shp"),
        &raw_shp(400, 48, &[&frame, &frame]),
    );
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let land = empty_land(&lib);
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    let input = Input::default();
    let empty = state_with(5000, 0, vec![]);
    let state = state_with_queue(
        vec![
            structures_card("WIDE"),
            structures_card("TALL"),
            structures_card("ABSENT"),
        ],
        head_current("WIDE", 5, 10, false),
        true,
        vec!["WIDE".into(), "WIDE".into()],
    );
    for folded in [false, true, false] {
        let panel = touch::Panel::new(CANVAS_W, false, folded);
        let field = CANVAS_W - panel.reserve();
        hud.set_viewport(0, field, (field, CANVAS_H));
        hud.set_touch_panel(Some(panel));
        hud.draw(&mut c, &lib, &empty, &input, 4, &land, (0, 0));
        let g = hud.touch.as_ref().unwrap().layout.unwrap();
        let nav_pixel = |c: &Canvas| sample_rgba(c, g.nav[0].x + 4, g.nav[0].y + 22);
        let clear_nav = nav_pixel(&c);
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(nav_pixel(&c), clear_nav);
        let mut positions = ["WIDE", "TALL", "ABSENT"].map(|name| {
            let hit = find_build_hit(&hud, name);
            (hit.y, hit.x, hit.w, hit.h)
        });
        positions.sort_unstable();
        let [(top, left, width, height), second, third] = positions;
        assert!(width > 120 && height > 96);
        assert_eq!(second, (top, left + width, width, height));
        assert_eq!(third, (top + height, left, width, height));
        assert_eq!(left + 2 * width, g.nav[0].x);
        for name in ["WIDE", "TALL", "ABSENT"] {
            let hit = find_build_hit(&hud, name);
            assert!(hit.x + hit.w <= g.nav[0].x);
            assert!(hit.y + hit.h <= g.pages[0].y);
            let corner = hud.hit_at(hit.x + hit.w - 1, hit.y + hit.h - 1).unwrap();
            assert_eq!(corner.type_id, name);
        }
        let assets = hud.assets.as_ref().unwrap();
        assert_eq!(assets.cameos.touch_clocks.len(), 1);
        assert!(is_cell_sized(&assets.cameos.touch_clocks[&1]));
        let missing = assets.missing_cameo.get().unwrap().as_ref().unwrap();
        assert!(is_cell_sized(missing.touch.get().unwrap()));
        assert!(matches!(
            find_build_hit(&hud, "WIDE").kind,
            HitKind::Build {
                paused: true,
                quantity: 2,
                ..
            }
        ));
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cameo_clock_frame_integer_progress_edges() {
    // n=8 → span=7; progress 0 → frame 1; mid; near-complete; ready callers skip draw.
    assert_eq!(cameo_clock_frame(10, 10, 8), 1);
    assert_eq!(cameo_clock_frame(5, 10, 8), 4);
    assert_eq!(cameo_clock_frame(1, 10, 8), 7);
    assert_eq!(cameo_clock_frame(0, 10, 8), 7);
    assert_eq!(cameo_clock_frame(0, 0, 8), 0);
    assert_eq!(cameo_clock_frame(3, 10, 0), 0);
    assert_eq!(cameo_clock_frame(0, 1, 1), 0);
    // Real gclock2: 55 frames, frame 0 empty — index uses full count, never truncates.
    assert_eq!(cameo_clock_frame(10, 10, 55), 1);
    assert_eq!(cameo_clock_frame(0, 10, 55), 54);
}

#[test]
fn show_cameo_quantity_hides_lone_one_on_head_only() {
    assert!(!show_cameo_quantity(0, true));
    assert!(!show_cameo_quantity(1, true));
    assert!(show_cameo_quantity(2, true));
    assert!(show_cameo_quantity(1, false));
    assert!(show_cameo_quantity(3, false));
}

// Probe below the localized status plate and the placeholder title.
const CLOCK_MARKER_Y: i32 = 40;

/// Each transparent clock frame lights a single marker in its own column.
fn write_marker_gclock(root: &std::path::Path, frames: usize) {
    let w = frames.max(1) as i16;
    let h = (CLOCK_MARKER_Y + 1) as i16;
    let mut frame_bufs: Vec<Vec<u8>> = Vec::with_capacity(frames);
    for i in 0..frames {
        let mut px = vec![0u8; (w as usize) * (h as usize)];
        if i < w as usize {
            px[CLOCK_MARKER_Y as usize * w as usize + i] = 1;
        }
        frame_bufs.push(px);
    }
    let refs: Vec<&[u8]> = frame_bufs.iter().map(|b| b.as_slice()).collect();
    write_bytes(&root.join("gclock2.shp"), &raw_shp(w, h, &refs));
}

fn expected_half_blend_on_opaque(dst_rgb: [u8; 3], src_rgb: [u8; 3]) -> [u8; 4] {
    // Bake α=127 (255/2), then opaque-dst Porter-Duff.
    let sa = 127u32;
    let inv = 255 - sa;
    [
        ((u32::from(src_rgb[0]) * sa + u32::from(dst_rgb[0]) * inv) / 255) as u8,
        ((u32::from(src_rgb[1]) * sa + u32::from(dst_rgb[1]) * inv) / 255) as u8,
        ((u32::from(src_rgb[2]) * sa + u32::from(dst_rgb[2]) * inv) / 255) as u8,
        255,
    ]
}

#[test]
fn gclock_overlay_pixels_progress_hold_ready_missing() {
    let (root, _) = test_lib();
    // 8 fully-decoded frames; frame 0 marker unused (not drawn).
    write_marker_gclock(&root, 8);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
    let land = empty_land(&lib);
    let catalog = vec![structures_card("GAPOWR")];
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let input = Input::default();

    // Decode-all: every frame present after ensure, half-α baked, no per-draw clone path.
    hud.ensure_assets(&lib);
    let clock = hud.sheet("gclock2.shp").expect("gclock2 loaded");
    assert_eq!(clock.frames.len(), 8, "must decode every gclock2 frame");
    assert!(
        clock
            .frames
            .iter()
            .all(|f| as_pixels(&f.pixels).iter().any(|p| p[3] == 0)),
        "transparent source pixels must stay α=0"
    );
    let marker = as_pixels(&clock.frames[3].pixels)
        .iter()
        .find(|p| p[3] != 0)
        .expect("frame 3 marker");
    assert_eq!(marker[3], 127, "0.5 source α baked once at load");

    let src_rgb = [252u8, 224, 80]; // solid_pal index 1 → ×4
    let cameo_fallback = [26u8, 26, 24];

    // Progress 0 (remaining==total): frame 1.
    // Sample interior row (below 1px outline) on the in-progress head — no disabled dim.
    let state0 = state_with_queue(
        catalog.clone(),
        Current {
            type_id: "GAPOWR".into(),
            remaining: 10,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state0, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    let row = card.y + CLOCK_MARKER_Y;
    assert_eq!(
        sample_rgba(&canvas, card.x + 1, row),
        expected_half_blend_on_opaque(cameo_fallback, src_rgb)
    );
    // Frame 1 marks column 1. The next column must keep the cameo fill.
    assert_eq!(
        sample_rgba(&canvas, card.x + 2, row),
        [cameo_fallback[0], cameo_fallback[1], cameo_fallback[2], 255],
        "clock transparent texels must not paint"
    );

    // Mid progress → frame 4 at x+4.
    let state_mid = state_with_queue(
        catalog.clone(),
        Current {
            type_id: "GAPOWR".into(),
            remaining: 5,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_mid, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    assert_eq!(
        sample_rgba(&canvas, card.x + 4, card.y + CLOCK_MARKER_Y),
        expected_half_blend_on_opaque(cameo_fallback, src_rgb)
    );

    // Near complete → frame 7.
    let state_near = state_with_queue(
        catalog.clone(),
        Current {
            type_id: "GAPOWR".into(),
            remaining: 1,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_near, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    assert_eq!(
        sample_rgba(&canvas, card.x + 7, card.y + CLOCK_MARKER_Y),
        expected_half_blend_on_opaque(cameo_fallback, src_rgb)
    );

    // Paused: same clock frame still drawn (HOLD above overlay).
    let state_hold = state_with_queue(
        catalog.clone(),
        Current {
            type_id: "GAPOWR".into(),
            remaining: 5,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        true,
        vec!["GAPOWR".into()],
    );
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_hold, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    assert_eq!(
        sample_rgba(&canvas, card.x + 4, card.y + CLOCK_MARKER_Y),
        expected_half_blend_on_opaque(cameo_fallback, src_rgb),
        "paused head keeps clock overlay"
    );
    assert!(
        matches!(
            card.kind,
            HitKind::Build {
                paused: true,
                is_head: true,
                ..
            }
        ),
        "pause hit semantics unchanged"
    );

    // Ready: no clock markers on any frame column.
    let state_ready = state_with_queue(
        catalog.clone(),
        Current {
            type_id: "GAPOWR".into(),
            remaining: 0,
            total: 10,
            ready: true,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_ready, &input, 4, &land, (0, 0));
    let card = find_build_hit(&hud, "GAPOWR");
    for dx in 1..8 {
        let pix = sample_rgba(&canvas, card.x + dx, card.y + CLOCK_MARKER_Y);
        assert_eq!(
            [pix[0], pix[1], pix[2]],
            cameo_fallback,
            "ready must not blit clock frame {dx}"
        );
    }

    // Missing gclock2: no solid progress rect (no COLOR_DIM cover).
    let (root_miss, lib_miss) = test_lib();
    assert!(!root_miss.join("gclock2.shp").exists());
    let land_miss = empty_land(&lib_miss);
    let mut hud_miss = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let state_miss = state_with_queue(
        catalog,
        Current {
            type_id: "GAPOWR".into(),
            remaining: 5,
            total: 10,
            ready: false,
            w: 1,
            h: 1,
            water_bound: false,
            adjacent: 1,
        },
        false,
        vec!["GAPOWR".into()],
    );
    canvas = Canvas::new();
    hud_miss.draw(
        &mut canvas,
        &lib_miss,
        &state_miss,
        &input,
        4,
        &land_miss,
        (0, 0),
    );
    let card = find_build_hit(&hud_miss, "GAPOWR");
    // Fallback cameo fill only — not a black α=140 progress slab.
    assert_eq!(
        sample_rgba(&canvas, card.x + card.w / 2, card.y + CLOCK_MARKER_Y),
        [cameo_fallback[0], cameo_fallback[1], cameo_fallback[2], 255]
    );
    assert!(hud_miss.sheet("gclock2.shp").is_none());

    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&root_miss);
}

#[test]
fn support_slot_uses_same_clock_rule() {
    let (root, _) = test_lib();
    write_marker_gclock(&root, 8);
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![SupportView {
                key: "ParaDrop".into(),
                kind: "paradrop",
                icon: "GAPOWR".into(),
                remaining: 5,
                total: 10,
                ready: false,
                paused: true,
            }]
            .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_DEFENSE,
        tabs: tabs::Tabs::showing(TAB_DEFENSE),
        ..Hud::default()
    };
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let slot = support_hit_for(&hud, "ParaDrop");
    let src_rgb = [252u8, 224, 80];
    let cameo_fallback = [26u8, 26, 24];
    assert_eq!(
        sample_rgba(&canvas, slot.x + 4, slot.y + CLOCK_MARKER_Y),
        expected_half_blend_on_opaque(cameo_fallback, src_rgb),
        "support progress shares cameo clock frames"
    );
    let _ = fs::remove_dir_all(&root);
}

fn support_view(
    key: &str,
    icon: &str,
    remaining: u32,
    total: u32,
    ready: bool,
    paused: bool,
) -> SupportView {
    SupportView {
        key: key.into(),
        kind: "paradrop",
        icon: icon.into(),
        remaining,
        total,
        ready,
        paused,
    }
}

fn support_hit_for(hud: &Hud, key: &str) -> HitRegion {
    let index = hud
        .support_keys
        .iter()
        .position(|k| k == key)
        .unwrap_or_else(|| panic!("cached support key {key}"));
    hud.hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Support { index: i, .. } if i == index))
        .cloned()
        .unwrap_or_else(|| panic!("support hit for {key}"))
}

#[test]
fn support_recharge_order_preserves_original_click_indices() {
    let mut hud = Hud::default();
    let support = [
        support_view("Longest", "A", 0, 9000, true, false),
        support_view("Short", "B", 0, 4500, true, false),
        support_view("Another", "C", 0, 4500, true, false),
    ];
    hud.sync_support_cache(&support);
    assert_eq!(hud.support_order, [2, 1, 0]);
    assert_eq!(hud.support_keys, ["Longest", "Short", "Another"]);
}

#[test]
fn support_ready_hit_arms_mode_unready_and_paused_block() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                support_view("AmerParaDrop", "GAPILE", 3, 10, false, false),
                support_view("ChronoLegion", "GACNST", 0, 10, false, true),
            ]
            .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_DEFENSE,
        tabs: tabs::Tabs::showing(TAB_DEFENSE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);

    // Sorting changes visual order only. List indices remain the dispatch keys.
    let ready = support_hit_for(&hud, "ParaDrop");
    assert!(matches!(
        ready.kind,
        HitKind::Support {
            index: 0,
            ready: true,
            paused: false,
            remaining: 0
        }
    ));
    let charging = support_hit_for(&hud, "AmerParaDrop");
    let paused = support_hit_for(&hud, "ChronoLegion");

    assert!(matches!(
        charging.kind,
        HitKind::Support {
            index: 1,
            ready: false,
            remaining: 3,
            ..
        }
    ));
    assert!(matches!(
        paused.kind,
        HitKind::Support {
            index: 2,
            ready: false,
            paused: true,
            remaining: 0
        }
    ));

    let _ = hud.click(
        charging.x, charging.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Normal, "charging must not arm");
    assert_eq!(hud.take_target_prompt(), None);

    let _ = hud.click(
        paused.x, paused.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Normal, "paused must not arm");
    assert_eq!(hud.take_target_prompt(), None);

    let _ = hud.click(
        ready.x, ready.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(
        input.mode,
        Mode::Support("ParaDrop".into()),
        "ready hit arms with live key"
    );

    assert_eq!(hud.take_target_prompt(), Some(TargetPrompt::Support));
    assert_eq!(hud.take_target_prompt(), None);
    // Same-screen second ready power keeps its own key (no name guess).
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
            ]
            .into_boxed_slice(),
        );
    }
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let other = support_hit_for(&hud, "AmerParaDrop");
    let _ = hud.click(
        other.x, other.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Support("AmerParaDrop".into()));

    // HUD hit → map click → one Request::Support with the armed key.
    let poses: Vec<crate::motion::Pose> = Vec::new();
    input.down(40, 40);
    let req = input.up(40, 40, false, false, &state, &poses, Some((5, 6)));
    assert!(matches!(
        req,
        Some(Request::Support {
            ref key,
            x: 5,
            y: 6
        }) if key == "AmerParaDrop"
    ));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn support_hud_draw_click_map_release_chain_cancel_and_stale() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
            ]
            .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_DEFENSE,
        tabs: tabs::Tabs::showing(TAB_DEFENSE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let mut canvas = Canvas::new();
    let poses: Vec<crate::motion::Pose> = Vec::new();

    // Real Hud.draw → first support click → map release emits once.
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let first = support_hit_for(&hud, "ParaDrop");
    let _ = hud.click(
        first.x, first.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Support("ParaDrop".into()));
    input.down(30, 30);
    let fired = input.up(30, 30, false, false, &state, &poses, Some((4, 5)));
    assert!(matches!(
        fired,
        Some(Request::Support {
            ref key,
            x: 4,
            y: 5
        }) if key == "ParaDrop"
    ));

    // Esc cancel: subsequent map release must not emit a support command.
    input.cancel();
    assert_eq!(input.mode, Mode::Normal);
    input.down(30, 30);
    assert!(
        input
            .up(30, 30, false, false, &state, &poses, Some((4, 5)))
            .is_none(),
        "Esc cancel must drop stale support release"
    );

    // Re-arm then right-click cancel: same no-emit guarantee.
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let again = support_hit_for(&hud, "ParaDrop");
    let _ = hud.click(
        again.x, again.y, &state, &mut input, &mut speed, &land, &mut cam,
    );
    assert_eq!(input.mode, Mode::Support("ParaDrop".into()));
    input.cancel();
    assert_eq!(input.mode, Mode::Normal);
    input.down(30, 30);
    assert!(
        input
            .up(30, 30, false, false, &state, &poses, Some((8, 9)))
            .is_none(),
        "RMB cancel must drop stale support release"
    );

    // Stale availability: drawn ready, live state unready → click must not arm.
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let stale_slot = support_hit_for(&hud, "ParaDrop");
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 4, 10, false, false),
                support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
            ]
            .into_boxed_slice(),
        );
    }
    let _ = hud.click(
        stale_slot.x,
        stale_slot.y,
        &state,
        &mut input,
        &mut speed,
        &land,
        &mut cam,
    );
    assert_eq!(input.mode, Mode::Normal, "unready live state must not arm");

    // Stale order: drawn [Para, Amer], live swapped without redraw → refuse wrong key.
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
                support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
            ]
            .into_boxed_slice(),
        );
    }
    hud.draw(&mut canvas, &lib, &state, &input, speed, &land, cam);
    let para_slot = support_hit_for(&hud, "ParaDrop");
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("AmerParaDrop", "GAPILE", 0, 10, true, false),
                support_view("ParaDrop", "GAPOWR", 0, 10, true, false),
            ]
            .into_boxed_slice(),
        );
    }
    let _ = hud.click(
        para_slot.x,
        para_slot.y,
        &state,
        &mut input,
        &mut speed,
        &land,
        &mut cam,
    );
    assert_eq!(
        input.mode,
        Mode::Normal,
        "list reorder must not arm a different support"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn aircraft_share_vehicle_panel_but_keep_their_own_queue() {
    let queues = [QueueView {
        tab: TAB_AIRCRAFT,
        head: head_current("ORCA", 6, 20, false),
        paused: false,
        items: vec!["ORCA".into()],
    }];
    assert_eq!(sidebar_tab(TAB_AIRCRAFT), TAB_VEHICLE);
    assert!(type_in_tab_queues(&queues, TAB_VEHICLE, "orca"));
    assert!(!type_in_tab_queues(&queues, TAB_VEHICLE, "MTNK"));
    assert!(!type_in_tab_queues(&queues, TAB_INFANTRY, "ORCA"));
}

fn vehicle_card(type_id: &str, enabled: bool) -> Card {
    Card {
        type_id: type_id.into(),
        kind: 1,
        tab: TAB_VEHICLE,
        cost: 700,
        ticks: 20,
        w: 1,
        h: 1,
        unlocked: enabled,
        enabled,
        water_bound: false,
        adjacent: 1,
    }
}

fn head_current(type_id: &str, remaining: u32, total: u32, ready: bool) -> Current {
    Current {
        type_id: type_id.into(),
        remaining,
        total,
        ready,
        w: 1,
        h: 1,
        water_bound: false,
        adjacent: 1,
    }
}

fn state_with_queues(
    catalog: Vec<Card>,
    current: Option<Current>,
    queues: Vec<QueueView>,
) -> BattleResponse {
    let mut state = state_with(5000, 0, catalog);
    if let BattleResponse::State {
        current: cur,
        queues: qs,
        ..
    } = &mut state
    {
        *cur = current.map(Box::new);
        *qs = if queues.is_empty() {
            None
        } else {
            Some(queues.into_boxed_slice())
        };
    }
    state
}

#[test]
fn tab_hotkey_picks_the_right_ready_queue_without_replacing_a_live_placement() {
    let state = state_with_queues(
        vec![
            structures_card("GAPOWR"),
            Card {
                tab: TAB_DEFENSE,
                unlocked: false,
                enabled: false,
                ..structures_card("GAWALL")
            },
        ],
        Some(head_current("GAPOWR", 0, 10, true)),
        vec![
            QueueView {
                tab: TAB_STRUCTURES,
                head: head_current("GAPOWR", 0, 10, true),
                paused: false,
                items: vec!["GAPOWR".into()],
            },
            QueueView {
                tab: TAB_DEFENSE,
                head: head_current("GAWALL", 0, 10, true),
                paused: false,
                items: vec!["GAWALL".into()],
            },
        ],
    );
    let mut hud = Hud::default();
    let mut input = Input::default();
    input.replace_selection([5]);
    assert!(hud.tab_hotkey(TAB_DEFENSE, &state, &mut input));
    assert_eq!(hud.active_tab, TAB_DEFENSE);
    assert_eq!(input.mode, Mode::Place("GAWALL".into()));
    assert!(input.selected.is_empty());
    assert!(!hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input));
    assert_eq!(hud.active_tab, TAB_STRUCTURES);
    assert_eq!(input.mode, Mode::Place("GAWALL".into()));
    input.cancel();
    hud.page_offset = 2;
    assert!(hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input));
    assert_eq!(hud.page_offset, 2);
    assert_eq!(input.mode, Mode::Place("GAPOWR".into()));
}

#[test]
fn tab_hotkey_ignores_stale_current_and_only_places_matching_legacy_head() {
    let mut state = state_with_queues(
        vec![
            structures_card("GAPOWR"),
            Card {
                tab: TAB_DEFENSE,
                ..structures_card("GAWALL")
            },
        ],
        Some(head_current("GAPOWR", 0, 10, true)),
        vec![QueueView {
            tab: TAB_STRUCTURES,
            head: head_current("GAPOWR", 2, 10, false),
            paused: true,
            items: vec!["GAPOWR".into()],
        }],
    );
    let mut hud = Hud::default();
    let mut input = Input::default();
    hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
    assert_eq!(input.mode, Mode::Normal);
    if let BattleResponse::State { queues, .. } = &mut state {
        *queues = None;
    }
    hud.tab_hotkey(TAB_DEFENSE, &state, &mut input);
    assert_eq!(input.mode, Mode::Normal);
    hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
    assert_eq!(input.mode, Mode::Place("GAPOWR".into()));
}

#[test]
fn tab_hotkey_only_navigates_populated_mobile_and_support_tabs() {
    let mut state = state_with_queues(
        vec![
            aircraft_card("ORCA", true),
            Card {
                kind: 0,
                tab: TAB_INFANTRY,
                ..vehicle_card("E1", true)
            },
        ],
        None,
        vec![],
    );
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(Box::new([support_view(
            "ParaDrop", "PDROP", 0, 10, true, false,
        )]));
    }
    let mut hud = Hud::default();
    let mut input = Input::default();
    input.replace_selection([5]);
    for tab in [TAB_INFANTRY, TAB_VEHICLE, TAB_DEFENSE] {
        hud.tab_hotkey(tab, &state, &mut input);
        assert_eq!(hud.active_tab, tab);
        assert_eq!(hud.take_button_sound(), None);
        assert_eq!(input.mode, Mode::Normal);
        assert_eq!(input.selected, [5]);
    }
    hud.tab_hotkey(TAB_STRUCTURES, &state, &mut input);
    assert_eq!(hud.active_tab, TAB_DEFENSE);
}

fn tab_cue(seq: u32, tab: u8) -> MissionCue {
    MissionCue {
        kind: CUE_TAB,
        value: tab.to_string(),
        ..radar_cue(seq, 0, "", 0, 0)
    }
}

#[test]
fn a_mission_and_a_click_open_only_tabs_that_have_items() {
    let (root, lib) = test_lib();
    let land = radar_land();
    let mut hud = Hud::default();
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    let mut state = state_with(
        0,
        10,
        vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
    );
    let mut show = |hud: &mut Hud, input: &Input, cue: Option<MissionCue>| {
        let BattleResponse::State { mission, .. } = &mut state else {
            unreachable!();
        };
        *mission = cue.map(|cue| Box::new(mission_with_cues(vec![cue], false)));
        hud.draw(&mut canvas, &lib, &state, input, 4, &land, (0, 0));
        hud.active_tab
    };
    assert_eq!(show(&mut hud, &input, None), TAB_STRUCTURES);
    assert_eq!(
        show(&mut hud, &input, Some(tab_cue(1, TAB_INFANTRY))),
        TAB_STRUCTURES
    );
    assert_eq!(
        show(&mut hud, &input, Some(tab_cue(2, TAB_VEHICLE))),
        TAB_VEHICLE
    );

    assert_eq!(hud.take_button_sound(), None);
    let tabs: Vec<_> = hud
        .hits
        .iter()
        .filter_map(|hit| match hit.kind {
            HitKind::Tab(tab) => Some((tab, hit.x + 1, hit.y + 1)),
            _ => None,
        })
        .collect();
    assert_eq!(
        tabs.iter().map(|tab| tab.0).collect::<Vec<_>>(),
        [TAB_STRUCTURES, TAB_VEHICLE]
    );
    let empty = hud
        .hits
        .iter()
        .find(|hit| hit.title == "步兵\n(不可用)")
        .map(|hit| (hit.x + 1, hit.y + 1))
        .expect("the tab without items keeps its place");
    let (mut speed, mut cam) = (4, (0, 0));
    for ((x, y), open) in [
        (empty, TAB_VEHICLE),
        ((tabs[0].1, tabs[0].2), TAB_STRUCTURES),
        ((tabs[0].1, tabs[0].2), TAB_STRUCTURES),
    ] {
        hud.click(x, y, &state, &mut input, &mut speed, &land, &mut cam);
        assert_eq!(hud.active_tab, open);
        assert_eq!(
            hud.take_button_sound(),
            ((x, y) != empty).then_some("guitabsound")
        );
        assert_eq!(hud.take_button_sound(), None);
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn touch_tabs_emit_one_sound_per_enabled_tap() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut canvas = Canvas::new();
    let mut hud = Hud::default();
    let mut input = Input::default();
    let panel = touch::Panel::new(CANVAS_W, false, false);
    let field = CANVAS_W - panel.reserve();
    hud.set_viewport(0, field, (field, CANVAS_H));
    hud.set_touch_panel(Some(panel));
    let state = state_with(
        0,
        10,
        vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
    );
    for (tab, enabled) in [
        (TAB_VEHICLE, true),
        (TAB_VEHICLE, true),
        (TAB_INFANTRY, false),
        (TAB_STRUCTURES, true),
    ] {
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        let r = hud.touch.as_ref().unwrap().layout.unwrap().tabs[tab as usize];
        let before = hud.active_tab;
        hud.click(
            r.x + r.w / 2,
            r.y + r.h / 2,
            &state,
            &mut input,
            &mut 4,
            &land,
            &mut (0, 0),
        );
        assert_eq!(hud.active_tab, if enabled { tab } else { before });
        assert_eq!(hud.take_button_sound(), enabled.then_some("guitabsound"));
        assert_eq!(hud.take_button_sound(), None);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_loaded_game_keeps_the_tab_that_was_open() {
    let state = state_with(
        0,
        10,
        vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
    );
    let mut hud = Hud::default();
    hud.sync_tabs(&state, None);
    assert_eq!(hud.active_tab, TAB_STRUCTURES);
    hud.active_tab = TAB_VEHICLE;
    let saved = hud.saved_sidebar();

    let mut loaded = Hud::default();
    loaded.restore_sidebar(saved, Instant::now());
    loaded.sync_tabs(&state, None);
    assert_eq!(loaded.active_tab, TAB_VEHICLE);
}

#[test]
fn production_plate_uses_full_line_for_status_and_counter() {
    let mut canvas = Canvas::new();
    let white = [255; 4];
    let shaded = [80, 80, 80, 255];
    canvas.rect(0, 0, 128, 100, white);
    let cell = CameoSlot {
        x: 10,
        y: 10,
        w: 60,
        h: 48,
        side: 0,
    };
    let (ox, oy) = status_label_offset(60, 48, 32, CAMEO_BADGE_LINE, None);
    cell.badge(
        &mut canvas,
        "就绪",
        (32, CAMEO_STATUS_SIZE, None),
        (ox, oy),
        CAMEO_BADGE_LINE,
    );
    for dx in 0..60 {
        let color = if (12..48).contains(&dx) {
            shaded
        } else {
            white
        };
        assert_eq!(sample_rgba(&canvas, 10 + dx, 10), color);
    }
    let cell = CameoSlot { y: 60, ..cell };
    cell.badges(&mut canvas, Some("HOLD"), Some(12), None);
    for y in 60..79 {
        assert_eq!(sample_rgba(&canvas, 10, y), shaded);
    }
    assert_eq!(sample_rgba(&canvas, 68, 60), shaded);
    assert_eq!(sample_rgba(&canvas, 70, 60), white);
    assert_eq!(sample_rgba(&canvas, 10, 79), white);
    let mut digits = [0; usize::MAX.ilog10() as usize + 1];
    for n in [0, 1, 12, 101, usize::MAX] {
        assert_eq!(queue_digits(n, &mut digits), n.to_string());
    }
}

#[test]
fn hovered_queue_rim_covers_the_clock_but_not_the_quantity_plate() {
    let (root, _) = test_lib();
    let pixels = [1u8; 60 * 48];
    write_bytes(&root.join("darken.shp"), &raw_shp(60, 48, &[&pixels]));
    write_bytes(
        &root.join("gclock2.shp"),
        &raw_shp(60, 48, &[&pixels, &pixels]),
    );
    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("reopen");
    let land = empty_land(&lib);
    let mut items = vec!["MTNK".to_owned(); 12];
    items.push("HTNK".into());
    let state = state_with_queues(
        vec![vehicle_card("MTNK", false), vehicle_card("HTNK", false)],
        None,
        vec![QueueView {
            tab: TAB_VEHICLE,
            head: head_current("MTNK", 5, 10, false),
            paused: true,
            items,
        }],
    );
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let head = find_build_hit(&hud, "MTNK");
    let tail = find_build_hit(&hud, "HTNK");
    assert!(matches!(
        head.kind,
        HitKind::Build {
            paused: true,
            quantity: 12,
            ..
        }
    ));
    assert!(matches!(
        tail.kind,
        HitKind::Build {
            paused: false,
            quantity: 1,
            ..
        }
    ));
    assert_eq!(
        sample_rgba(&canvas, head.x + 40, head.y + 36),
        expected_half_blend_on_opaque([26, 26, 24], [252, 224, 80])
    );
    assert_eq!(
        sample_rgba(&canvas, tail.x + 40, tail.y + 36),
        [12, 12, 11, 255]
    );
    for card in [&head, &tail] {
        input.hover = (card.x + 30, card.y + 24);
        hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
        assert!(hud.tip.is_empty());
        let ink = sidebar_ink(hud.side);
        let dark = sample_rgba(&canvas, card.x + card.w - 1, card.y);
        assert_eq!(dark, [51, 65, 80, 255]);
        for dx in 0..card.w {
            assert_eq!(sample_rgba(&canvas, card.x + dx, card.y + card.h - 1), ink);
        }
        for dy in 0..card.h {
            let (left, right) = if dy < CAMEO_BADGE_LINE + 2 {
                (if card.x == head.x { dark } else { ink }, dark)
            } else {
                (ink, ink)
            };
            assert_eq!(sample_rgba(&canvas, card.x, card.y + dy), left);
            assert_eq!(
                sample_rgba(&canvas, card.x + card.w - 1, card.y + dy),
                right
            );
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn multi_queue_same_tab_progress_pause_quantity_and_isolation() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![
        vehicle_card("MTNK", true),
        vehicle_card("DEST", true),
        vehicle_card("HTNK", true),
    ];
    // War factory + shipyard share tab 3 with independent clocks / pause.
    let state = state_with_queues(
        catalog,
        Some(head_current("MTNK", 3, 10, false)),
        vec![
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 3, 10, false),
                paused: false,
                items: vec!["MTNK".into(), "MTNK".into(), "HTNK".into()],
            },
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("DEST", 7, 14, false),
                paused: true,
                items: vec!["DEST".into()],
            },
        ],
    );
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let mut input = Input::default();
    input.selected = vec![9];
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let mtnk = find_build_hit(&hud, "MTNK");
    let dest = find_build_hit(&hud, "DEST");
    let htnk = find_build_hit(&hud, "HTNK");
    assert!(matches!(
        mtnk.kind,
        HitKind::Build {
            ready: false,
            paused: false,
            is_head: true,
            queued: true,
            quantity: 2,
            enabled: true,
        }
    ));
    assert!(matches!(
        dest.kind,
        HitKind::Build {
            ready: false,
            paused: true,
            is_head: true,
            queued: true,
            quantity: 1,
            enabled: true,
        }
    ));
    assert!(matches!(
        htnk.kind,
        HitKind::Build {
            ready: false,
            paused: false,
            is_head: false,
            queued: true,
            quantity: 1,
            enabled: true,
        }
    ));
    assert!(
        show_cameo_quantity(2, true),
        "Only the two MTNK jobs, including the active head, count toward this badge"
    );
    assert!(
        show_cameo_quantity(1, false),
        "queued HTNK still shows quantity 1"
    );

    // Shipyard hold resume and war-factory produce stay independent hit targets.
    let mx = mtnk.x + mtnk.w / 2;
    let my = mtnk.y + mtnk.h / 2;
    let dx = dest.x + dest.w / 2;
    let dy = dest.y + dest.h / 2;
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let resume = hud.click(dx, dy, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(matches!(
        resume,
        Some(Request::Build { type_id }) if same_type_id(&type_id, "DEST")
    ));
    let produce = hud.click(mx, my, &state, &mut input, &mut speed, &land, &mut cam);
    assert!(matches!(
        produce,
        Some(Request::Build { type_id }) if same_type_id(&type_id, "MTNK")
    ));
    assert_eq!(input.selected, vec![9]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn multi_queue_same_tab_full_queue_locked_keep_and_other_tab_untouched() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut locked_ship = vehicle_card("DEST", false);
    locked_ship.enabled = false;
    let mut locked_idle = vehicle_card("APOC", false);
    locked_idle.enabled = false;
    let catalog = vec![
        vehicle_card("MTNK", true),
        locked_ship,
        locked_idle,
        structures_card("GAPOWR"),
    ];
    let full_items = vec![
        "MTNK".into(),
        "MTNK".into(),
        "MTNK".into(),
        "MTNK".into(),
        "MTNK".into(),
    ];
    let state = state_with_queues(
        catalog,
        Some(head_current("GAPOWR", 2, 8, false)),
        vec![
            QueueView {
                tab: TAB_STRUCTURES,
                head: head_current("GAPOWR", 2, 8, false),
                paused: false,
                items: vec!["GAPOWR".into()],
            },
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 1, 10, false),
                paused: false,
                items: full_items,
            },
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("DEST", 4, 10, false),
                paused: true,
                items: vec!["DEST".into()],
            },
        ],
    );

    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let vehicle_hits: Vec<&HitRegion> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .collect();
    assert_eq!(
        vehicle_hits.len(),
        2,
        "unlocked MTNK + locked queued DEST; idle locked APOC stays hidden"
    );
    assert!(same_type_id(&vehicle_hits[0].type_id, "MTNK"));
    assert!(same_type_id(&vehicle_hits[1].type_id, "DEST"));
    assert!(matches!(
        vehicle_hits[0].kind,
        HitKind::Build {
            is_head: true,
            queued: true,
            paused: false,
            ..
        }
    ));
    assert!(matches!(
        vehicle_hits[1].kind,
        HitKind::Build {
            is_head: true,
            queued: true,
            paused: true,
            enabled: false,
            ..
        }
    ));

    // Structures tab keeps its own queue; vehicle multi-queue must not leak pause/head.
    hud.active_tab = TAB_STRUCTURES;
    hud.page_offset = 0;
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let power = find_build_hit(&hud, "GAPOWR");
    assert!(matches!(
        power.kind,
        HitKind::Build {
            is_head: true,
            paused: false,
            queued: true,
            ready: false,
            enabled: true,
            ..
        }
    ));
    assert!(
        hud.hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .all(|h| same_type_id(&h.type_id, "GAPOWR")),
        "vehicle queue heads must not appear on structures tab"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn empty_queues_falls_back_to_current_without_tab_pollution() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    // Absent queues → legacy current overlay on the matching card.
    let state_legacy = state_with_queues(
        vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
        Some(head_current("GAPOWR", 5, 10, false)),
        Vec::new(),
    );
    let mut hud = Hud {
        active_tab: TAB_STRUCTURES,
        tabs: tabs::Tabs::showing(TAB_STRUCTURES),
        ..Hud::default()
    };
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_legacy, &input, 4, &land, (0, 0));
    let power = find_build_hit(&hud, "GAPOWR");
    assert!(matches!(
        power.kind,
        HitKind::Build {
            is_head: true,
            paused: false,
            ready: false,
            queued: false,
            enabled: true,
            ..
        }
    ));

    // Non-empty queues on another tab: vehicle tab must stay idle (no current bleed).
    let state_isolated = state_with_queues(
        vec![structures_card("GAPOWR"), vehicle_card("MTNK", true)],
        Some(head_current("GAPOWR", 5, 10, false)),
        vec![QueueView {
            tab: TAB_STRUCTURES,
            head: head_current("GAPOWR", 5, 10, false),
            paused: true,
            items: vec!["GAPOWR".into()],
        }],
    );
    hud.active_tab = TAB_VEHICLE;
    hud.page_offset = 0;
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state_isolated, &input, 4, &land, (0, 0));
    let tank = find_build_hit(&hud, "MTNK");
    assert!(matches!(
        tank.kind,
        HitKind::Build {
            is_head: false,
            paused: false,
            queued: false,
            ready: false,
            enabled: true,
            ..
        }
    ));

    let _ = fs::remove_dir_all(&root);
}

fn aircraft_card(type_id: &str, unlocked: bool) -> Card {
    Card {
        type_id: type_id.into(),
        kind: 1,
        tab: TAB_AIRCRAFT,
        cost: 1000,
        ticks: 30,
        w: 1,
        h: 1,
        unlocked,
        enabled: unlocked,
        water_bound: false,
        adjacent: 1,
    }
}

#[test]
fn vehicle_panel_sorts_land_before_aircraft_with_independent_clocks() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    // Air listed first in catalog; panel order must still be land → air.
    let catalog = vec![
        aircraft_card("ORCA", true),
        vehicle_card("DEST", true),
        vehicle_card("MTNK", true),
    ];
    let state = state_with_queues(
        catalog,
        None,
        vec![
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("MTNK", 2, 10, false),
                paused: false,
                items: vec!["MTNK".into(), "MTNK".into()],
            },
            QueueView {
                tab: TAB_VEHICLE,
                head: head_current("DEST", 5, 12, false),
                paused: true,
                items: vec!["DEST".into()],
            },
            QueueView {
                tab: TAB_AIRCRAFT,
                head: head_current("ORCA", 8, 20, false),
                paused: false,
                items: vec!["ORCA".into(), "ORCA".into(), "ORCA".into()],
            },
        ],
    );
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let builds: Vec<&HitRegion> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .collect();
    assert_eq!(builds.len(), 3);
    assert!(same_type_id(&builds[0].type_id, "DEST"));
    assert!(same_type_id(&builds[1].type_id, "MTNK"));
    assert!(same_type_id(&builds[2].type_id, "ORCA"));
    assert!(matches!(
        builds[0].kind,
        HitKind::Build {
            is_head: true,
            paused: true,
            queued: true,
            ..
        }
    ));
    assert!(matches!(
        builds[1].kind,
        HitKind::Build {
            is_head: true,
            paused: false,
            queued: true,
            ..
        }
    ));
    assert!(matches!(
        builds[2].kind,
        HitKind::Build {
            is_head: true,
            paused: false,
            queued: true,
            ..
        }
    ));
    assert!(show_cameo_quantity(2, true));
    assert!(show_cameo_quantity(3, true));

    // Hover outline tip for production card.
    input.hover = (builds[1].x + 1, builds[1].y + 1);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(
        hud.tip.contains("MTNK"),
        "hovered production cameo must set tip"
    );

    // Resume shipyard hold must not touch war-factory / aircraft queues.
    let mut speed = 4u32;
    let mut cam = (0, 0);
    let dest = find_build_hit(&hud, "DEST");
    let resume = hud.click(
        dest.x + dest.w / 2,
        dest.y + dest.h / 2,
        &state,
        &mut input,
        &mut speed,
        &land,
        &mut cam,
    );
    assert!(matches!(
        resume,
        Some(Request::Build { type_id }) if same_type_id(&type_id, "DEST")
    ));
    let orca = find_build_hit(&hud, "ORCA");
    let produce_air = hud.click(
        orca.x + orca.w / 2,
        orca.y + orca.h / 2,
        &state,
        &mut input,
        &mut speed,
        &land,
        &mut cam,
    );
    assert!(matches!(
        produce_air,
        Some(Request::Build { type_id }) if same_type_id(&type_id, "ORCA")
    ));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn catalog_native_order_and_hover_use_cached_rules_names() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    // Catalog index / id letters would put HTNK before MTNK; native keys must win.
    let catalog = vec![
        aircraft_card("ORCA", true),
        vehicle_card("DEST", true),
        vehicle_card("HTNK", true),
        vehicle_card("MTNK", true),
    ];
    let state = state_with_queues(catalog, None, Vec::new());
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        side: 0,
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    // First draw: empty rules/CSF must keep catalog index (not DEST < MTNK letters).
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let empty_order: Vec<&str> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .map(|h| h.type_id.as_str())
        .collect();
    assert_eq!(empty_order, ["DEST", "HTNK", "MTNK", "ORCA"]);

    let rules = Ini::parse(
        b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nCost=700\nUIName=Name:MTNK\n\
              [DEST]\nAIBasePlanningSide=0\nNaval=yes\nTechLevel=2\nCost=1000\nUIName=Name:DEST\n\
              [ORCA]\nAIBasePlanningSide=0\nTechLevel=3\nCost=1000\nUIName=Name:ORCA\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nCost=800\nUIName=Name:HTNK\n",
    )
    .unwrap();
    if let Some(assets) = hud.assets.as_mut() {
        assets.rules_ini = rules;
        assets.csf.clear();
        assets.csf.insert("name:mtnk".into(), "Grizzly Tank".into());
        assets.csf.insert("name:dest".into(), "Destroyer".into());
        assets.csf.insert("name:orca".into(), "Harrier".into());
        assets.csf.insert("name:htnk".into(), "Rhino Tank".into());
        assets.cameo_meta.clear();
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let builds: Vec<&HitRegion> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .collect();
    assert_eq!(builds.len(), 4);
    assert!(same_type_id(&builds[0].type_id, "MTNK"));
    assert!(same_type_id(&builds[1].type_id, "ORCA"));
    assert!(same_type_id(&builds[2].type_id, "DEST"));
    assert!(same_type_id(&builds[3].type_id, "HTNK"));
    assert!(builds[0].title.contains("Grizzly Tank"));
    assert!(!builds[0].title.contains("MTNK"));
    assert!(builds[2].title.contains("Destroyer"));
    let hover_mtnk = (builds[0].x + 1, builds[0].y + 1);

    // Meta cache must survive a second draw (no per-frame INI/CSF refill).
    let cached = hud.assets.as_ref().map(|a| a.cameo_meta.len()).unwrap_or(0);
    assert!(cached >= 4);
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(
        hud.assets.as_ref().map(|a| a.cameo_meta.len()).unwrap_or(0),
        cached
    );

    input.hover = hover_mtnk;
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(hud.tip.contains("Grizzly Tank"));
    assert!(!hud.tip.contains("MTNK"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn support_hover_tip_shows_ready_hold_and_timer() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut state = state_with(0, 0, Vec::new());
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            vec![
                support_view("ParaDrop", "GAPOWR", 0, 150, true, false),
                support_view("Nuke", "GAPOWR", 45, 150, false, true),
                support_view("IronCurtain", "GAPOWR", 30, 150, false, false),
            ]
            .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_DEFENSE,
        tabs: tabs::Tabs::showing(TAB_DEFENSE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let ready = support_hit_for(&hud, "ParaDrop");
    assert_eq!(ready.title, "ParaDrop\nREADY");
    let hold = support_hit_for(&hud, "Nuke");
    assert_eq!(hold.title, "Nuke\nHOLD 0:03");
    let charge = support_hit_for(&hud, "IronCurtain");
    assert_eq!(charge.title, "IronCurtain\n0:02");

    input.hover = (hold.x + 1, hold.y + 1);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert_eq!(hud.tip, "Nuke\nHOLD 0:03");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pause_quantity_hold_and_chinese_hover_tip_beside_card() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![vehicle_card("MTNK", true)];
    let state = state_with_queues(
        catalog,
        Some(head_current("MTNK", 5, 10, false)),
        vec![QueueView {
            tab: TAB_VEHICLE,
            head: head_current("MTNK", 5, 10, false),
            paused: true,
            items: vec!["MTNK".into(), "MTNK".into(), "MTNK".into()],
        }],
    );
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let mtnk = find_build_hit(&hud, "MTNK");
    assert!(matches!(
        mtnk.kind,
        HitKind::Build {
            paused: true,
            is_head: true,
            queued: true,
            ..
        }
    ));
    assert!(show_cameo_quantity(3, true));
    let tw = text_width("HOLD", 10);
    let count_x = quantity_label_offset(mtnk.w, text_width("3", 10)).0;
    let (ox, oy) = status_label_offset(mtnk.w, mtnk.h, tw, 10, Some(count_x));
    assert_eq!((ox, oy), (2, 1), "paused + quantity keeps HOLD top-left");

    if let Some(assets) = hud.assets.as_mut() {
        assets.csf.insert("name:mtnk".into(), "灰熊坦克".into());
        assets.rules_ini = Ini::parse(b"[MTNK]\nUIName=Name:MTNK\nCost=700\n").unwrap();
        assets.cameo_meta.clear();
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let mtnk = find_build_hit(&hud, "MTNK");
    assert!(mtnk.title.contains("灰熊坦克"));
    assert!(
        mtnk.title.contains('\n'),
        "name and price stay on separate lines"
    );
    assert!(mtnk.title.contains("$700"));
    assert!(!mtnk.title.contains("未解锁"));
    assert!(!mtnk.title.contains("MTNK"));
    let tip_hit = (mtnk.x, mtnk.y, mtnk.w, mtnk.h);

    input.hover = (tip_hit.0 + 1, tip_hit.1 + 1);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(hud.tip.contains("灰熊坦克"));
    assert!(hud.tip.contains('\n'));
    let (tx, ty, tip_w, tip_h) = hud.tip_bounds.expect("measured tip plate");
    assert_eq!(tx, (tip_hit.0 + tip_hit.2 - 5).min(CANVAS_W - tip_w));
    assert_eq!(ty, tip_hit.1 + tip_hit.3 - 5);
    assert!(tip_w < 200 && ty + tip_h <= CANVAS_H);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn opening_side_ignores_captured_e1_and_keeps_allied_chrome_sort() {
    // Old per-frame type guessing treated player-owned E1 as Soviet and
    // flipped chrome offsets + own-side sort after a capture.
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![vehicle_card("HTNK", true), vehicle_card("MTNK", true)];
    let mut state = state_with_queues(catalog, None, Vec::new());
    if let BattleResponse::State { units, .. } = &mut state {
        **units = vec![UnitDto {
            id: 7,
            side: 0,
            kind: 0,
            x: 3,
            y: 3,
            hp: 100,
            type_id: Some("E1".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }];
    }
    let mut hud = Hud::default();
    hud.set_side(0);
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    let rules = Ini::parse(
        b"[MTNK]\nAIBasePlanningSide=0\nTechLevel=2\nCost=700\nName=Grizzly\n\
              [HTNK]\nAIBasePlanningSide=1\nTechLevel=2\nCost=800\nName=Rhino\n",
    )
    .unwrap();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    if let Some(assets) = hud.assets.as_mut() {
        assets.rules_ini = rules;
        assets.cameo_meta.clear();
    }
    hud.active_tab = TAB_VEHICLE;
    hud.tabs = tabs::Tabs::showing(TAB_VEHICLE);
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let repair = hud
        .hits
        .iter()
        .find(|h| matches!(h.kind, HitKind::Repair))
        .expect("repair");
    assert_eq!(
        repair.x,
        SIDEBAR_X + 20,
        "allied repair offset must survive player-owned E1"
    );

    let builds: Vec<&str> = hud
        .hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Build { .. }))
        .map(|h| h.type_id.as_str())
        .collect();
    assert_eq!(builds, ["MTNK", "HTNK"], "own-side sort must stay Allied");

    // Hover tip copies title only when it changes (no whole-HitRegion clone).
    let mtnk = find_build_hit(&hud, "MTNK");
    input.hover = (mtnk.x + 1, mtnk.y + 1);
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(!hud.tip.is_empty());
    assert_eq!(
        hud.hits
            .iter()
            .find(|h| matches!(h.kind, HitKind::Repair))
            .map(|h| h.x),
        Some(SIDEBAR_X + 20)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn report_controls_exposes_side_status_words_and_quantity() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let catalog = vec![vehicle_card("MTNK", true)];
    let state = state_with_queues(
        catalog,
        Some(head_current("MTNK", 5, 10, false)),
        vec![QueueView {
            tab: TAB_VEHICLE,
            head: head_current("MTNK", 5, 10, false),
            paused: true,
            items: vec!["MTNK".into(), "MTNK".into(), "MTNK".into()],
        }],
    );
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    hud.set_side(1);
    let input = Input::default();
    let mut canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    if let Some(assets) = hud.assets.as_mut() {
        assets.csf.insert("txt_ready".into(), "就绪".into());
        assets.csf.insert("txt_hold".into(), "暂停".into());
        assets.csf.insert("name:mtnk".into(), "灰熊坦克".into());
        assets.rules_ini = Ini::parse(b"[MTNK]\nUIName=Name:MTNK\nCost=700\n").unwrap();
        assets.ready_label = "就绪".into();
        assets.hold_label = "暂停".into();
        assets.cameo_meta.clear();
    }
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));

    let report = hud.report_controls();
    assert_eq!(report["side"], 1);
    assert_eq!(report["ready_label"], "就绪");
    assert_eq!(report["hold_label"], "暂停");
    let cards = report["cards"].as_array().expect("cards");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["quantity"], 3);
    assert_eq!(cards[0]["label"], "灰熊坦克");
    assert!(cards[0]["name"].as_str().unwrap_or("").contains('\n'));
    assert!(cards[0]["paused"].as_bool().unwrap_or(false));

    // Missing language words fall back to English.
    assert_eq!(cameo_status_word(None, "TXT_READY", "READY"), "READY");
    assert_eq!(cameo_status_word(None, "TXT_HOLD", "HOLD"), "HOLD");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn csf_secondary_table_fills_missing_keys_only() {
    let mut out = HashMap::new();
    absorb_csf_entries(
        &mut out,
        HashMap::from([
            ("Name:MTNK".into(), "灰熊坦克".into()),
            ("Name:DEST".into(), String::new()),
        ]),
    );
    absorb_csf_entries(
        &mut out,
        HashMap::from([
            ("Name:MTNK".into(), "Grizzly Tank".into()),
            ("Name:DEST".into(), "Destroyer".into()),
            ("Name:ORCA".into(), "Harrier".into()),
        ]),
    );
    assert_eq!(out.get("name:mtnk").map(String::as_str), Some("灰熊坦克"));
    assert_eq!(out.get("name:dest").map(String::as_str), Some("Destroyer"));
    assert_eq!(out.get("name:orca").map(String::as_str), Some("Harrier"));
}

#[test]
fn set_side_clamps_and_resets_strips_once() {
    let mut hud = Hud::default();
    hud.set_side(1);
    hud.cameo_strips = {
        let mut strips = CameoStripOrder::default();
        let _ = reconcile_catalog_items(
            &mut strips,
            &[vehicle_card("MTNK", true)],
            TAB_VEHICLE,
            &[],
            None,
            fallback_sort_key,
        );
        strips
    };
    assert!(!hud.cameo_strips.strip(TAB_VEHICLE).is_empty());
    hud.set_side(1);
    assert!(
        !hud.cameo_strips.strip(TAB_VEHICLE).is_empty(),
        "same side must keep retained strip"
    );
    hud.set_side(9);
    assert!(
        hud.cameo_strips.strip(TAB_VEHICLE).is_empty(),
        "clamp-to-allied side change clears strips"
    );
}

#[test]
fn scroll_art_hit_and_title_follow_visible_rows_including_between_draws() {
    let (root, _) = test_lib();
    let mut palette = solid_pal();
    palette[6..9].copy_from_slice(&[10, 20, 30]);
    write_bytes(&root.join("sidebar.pal"), &palette);
    for name in ["r-dn.shp", "r-up.shp"] {
        write_bytes(
            &root.join(name),
            &raw_shp(8, 8, &[&[1; 64], &[1; 64], &[2; 64]]),
        );
    }
    write_bytes(&root.join("side2.shp"), &raw_shp(8, 50, &[&[1; 400]]));
    write_bytes(&root.join("side3.shp"), &raw_shp(8, 24, &[&[1; 192]]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let land = empty_land(&lib);
    let mut hud = Hud::default();
    let mut canvas = Canvas::new();
    let mut input = Input::default();
    let state = state_with(0, 10, vec![structures_card("GAPOWR")]);
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let grid = hud.catalog_grid.unwrap();
    let down = (SIDEBAR_X + PAGE_BUTTON_X + 1, grid.scroll_y + 1);
    let up = (down.0 + 8, down.1);
    let enabled = [252, 224, 80, 255];
    let disabled = [40, 80, 120, 255];
    let csf = &mut hud.assets.as_mut().unwrap().csf;
    for (key, text) in [
        ("tip:disabled", "Unavailable"),
        ("tip:scrolldown", "Lower"),
        ("tip:scrollup", "Higher"),
        ("txt_repair_mode", "Fix"),
        ("txt_sell_mode", "Sell"),
    ] {
        csf.insert(key.into(), text.into());
    }
    let catalog = |extra| {
        state_with(
            0,
            10,
            (0..grid.slots + extra)
                .map(|i| structures_card(&format!("T{i:03}")))
                .chain([vehicle_card("MTNK", true)])
                .collect(),
        )
    };
    let exact = catalog(0);
    input.hover = down;
    hud.draw(&mut canvas, &lib, &exact, &input, 4, &land, (0, 0));
    for (point, label) in [(down, "Lower"), (up, "Higher")] {
        let hit = hud.hit_at(point.0, point.1).unwrap();
        assert_eq!(hit.kind, HitKind::Consume);
        assert_eq!(hit.title, format!("{label}\n(Unavailable)"));
        assert_eq!(sample_rgba(&canvas, hit.x, hit.y), disabled);
    }
    for (kind, text) in [(HitKind::Repair, "Fix"), (HitKind::Sell, "Sell")] {
        assert!(
            hud.hits
                .iter()
                .any(|hit| hit.kind == kind && hit.title == text)
        );
    }
    let overflow = catalog(3);
    hud.draw(&mut canvas, &lib, &overflow, &input, 4, &land, (0, 0));
    let hit = hud.hit_at(down.0, down.1).unwrap();
    assert_eq!(hit.title, "Lower");
    assert_eq!(sample_rgba(&canvas, hit.x, hit.y), enabled);
    for (from, to) in [(0, 2), (2, 4), (4, 4)] {
        assert_eq!(hud.page_offset, from);
        hud.click(
            down.0,
            down.1,
            &overflow,
            &mut input,
            &mut 4,
            &land,
            &mut (0, 0),
        );
        hud.sync_catalog_input(&overflow);
        assert_eq!(hud.page_offset, to);
        assert_eq!(hud.hit_at(up.0, up.1).unwrap().kind, HitKind::PageUp);
        assert_eq!(
            hud.hit_at(down.0, down.1).unwrap().kind == HitKind::PageDown,
            to < 4
        );
    }
    hud.draw(&mut canvas, &lib, &overflow, &input, 4, &land, (0, 0));
    assert_eq!(sample_rgba(&canvas, down.0, down.1), disabled);
    assert_eq!(sample_rgba(&canvas, up.0, up.1), enabled);
    hud.click(
        up.0,
        up.1,
        &overflow,
        &mut input,
        &mut 4,
        &land,
        &mut (0, 0),
    );
    assert_eq!(hud.page_offset, 2);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn dual_column_last_odd_card_pages_into_view() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let slots = test_lib_cameo_slots();
    assert!(slots >= 4 && slots.is_multiple_of(2));
    let total = slots + 1;
    let catalog: Vec<Card> = (0..total)
        .map(|i| vehicle_card(&format!("V{i:03}"), true))
        .collect();
    let last_id = format!("V{:03}", total - 1);
    let state = state_with_queues(catalog, None, Vec::new());
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        ..Hud::default()
    };
    let input = Input::default();
    let mut canvas = Canvas::new();

    let max = cameo_page_max_offset(total, slots, CAMEO_COLUMNS);
    assert_eq!(max, 2, "odd overflow must ceil-align to one column step");

    hud.page_offset = 0;
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(
        hud.hits
            .iter()
            .filter(|h| matches!(h.kind, HitKind::Build { .. }))
            .all(|h| !same_type_id(&h.type_id, &last_id)),
        "last odd card must start off-page"
    );

    hud.page_offset = max;
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.page_offset, max);
    assert!(
        hud.hits
            .iter()
            .any(|h| matches!(h.kind, HitKind::Build { .. }) && same_type_id(&h.type_id, &last_id)),
        "page-down must reveal the last odd production card"
    );

    hud.page_offset = max + CAMEO_COLUMNS;
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(
        hud.page_offset, max,
        "overscroll clamps to reachable offset"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mixed_support_production_odd_page_and_tip_timing() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let slots = test_lib_cameo_slots();
    let support_n = 3;
    let prod_n = slots - support_n + 1; // total = slots + 1 (odd overflow)
    let catalog: Vec<Card> = (0..prod_n)
        .map(|i| {
            let mut card = structures_card(&format!("B{i:03}"));
            card.tab = TAB_DEFENSE;
            card
        })
        .collect();
    let last_prod = format!("B{:03}", prod_n - 1);
    let mut state = state_with_queues(catalog, None, Vec::new());
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(
            (0..support_n)
                .map(|i| {
                    support_view(
                        &format!("S{i}"),
                        "GAPOWR",
                        if i == 1 { 45 } else { 0 },
                        150,
                        i == 0,
                        i == 1,
                    )
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
    }
    let mut hud = Hud {
        active_tab: TAB_DEFENSE,
        tabs: tabs::Tabs::showing(TAB_DEFENSE),
        ..Hud::default()
    };
    let mut input = Input::default();
    let mut canvas = Canvas::new();
    let mut speed = 4u32;
    let mut cam = (0, 0);

    let total = support_n + prod_n;
    let max = cameo_page_max_offset(total, slots, CAMEO_COLUMNS);
    assert_eq!(max, 2);

    hud.page_offset = max;
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(
        hud.hits.iter().any(
            |h| matches!(h.kind, HitKind::Build { .. }) && same_type_id(&h.type_id, &last_prod)
        ),
        "mixed strip must page the last odd production card"
    );

    // Tip timing uses the on-page support row (page back to the head).
    hud.page_offset = 0;
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    let hold = support_hit_for(&hud, "S1");
    input.hover = (hold.x + 2, hold.y + 2);
    let t0 = Instant::now();
    hud.ui_clock = Some(t0);
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(hud.tip.is_empty());
    assert!(hud.tip_bounds.is_none());

    hud.ui_clock = Some(t0 + TIP_SHOW_DELAY);
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(hud.tip.contains("HOLD"));
    let bounds = hud.tip_bounds.expect("support tip plate");
    assert_eq!(bounds.0, (hold.x + 5 + TIP_PAD_X - bounds.2).max(SIDEBAR_X));
    assert_eq!(bounds.1, hold.y + hold.h - 5);

    let report = hud.report_controls();
    assert_eq!(report["tip"], hud.tip);
    assert_eq!(
        report["tip_bounds"],
        serde_json::json!([bounds.0, bounds.1, bounds.2, bounds.3])
    );

    // Motion within a visible support card keeps the tip and its expiry.
    input.hover = (hold.x + 3, hold.y + 2);
    hud.ui_clock = Some(t0 + TIP_SHOW_DELAY + Duration::from_millis(500));
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert_eq!(hud.tip_bounds, Some(bounds));
    assert_eq!(hud.tip_shown_at, Some(t0 + TIP_SHOW_DELAY));

    // 10s auto-hide from show time.
    let shown = hud.tip_shown_at.expect("shown");
    hud.ui_clock = Some(shown + TIP_HIDE_AFTER);
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(hud.tip.is_empty());
    assert!(hud.tip_bounds.is_none());
    assert!(hud.tip_suppress);

    // Click hide while tip is visible again.
    input.hover = (hold.x + 4, hold.y + 2);
    hud.ui_clock = Some(shown + TIP_HIDE_AFTER + Duration::from_millis(10));
    canvas = Canvas::new();
    settle_hover_tip(&mut hud, &mut canvas, &lib, &state, &input, &land);
    assert!(!hud.tip.is_empty());
    let _ = hud.click(
        hold.x + 4,
        hold.y + 2,
        &state,
        &mut input,
        &mut speed,
        &land,
        &mut cam,
    );
    assert!(hud.tip.is_empty());
    assert!(hud.tip_bounds.is_none());
    canvas = Canvas::new();
    hud.draw(&mut canvas, &lib, &state, &input, 4, &land, (0, 0));
    assert!(hud.tip.is_empty(), "click suppress holds until move");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn widened_sidebar_repositions_existing_hits_before_the_next_draw() {
    let mut hud = Hud::default();
    hud.seed_contract_hits();
    let dx = 427;
    let x = OPTIONS_CONTRACT_X;
    let y = OPTIONS_CONTRACT_Y;
    assert_eq!(hud.hit_at(x, y).unwrap().kind, HitKind::Options);
    hud.set_viewport(0, BATTLE_W + dx, (1539, 928));
    assert!(hud.hit_at(x, y).is_none());
    assert_eq!(hud.hit_at(x + dx, y).unwrap().kind, HitKind::Options);
    hud.set_viewport(0, BATTLE_W + dx, (770, 464));
    assert_eq!(hud.hit_at(x + dx, y).unwrap().kind, HitKind::Options);
    hud.set_viewport(0, BATTLE_W, (BATTLE_W, crate::game::BAR_Y0));
    assert_eq!(hud.hit_at(x, y).unwrap().kind, HitKind::Options);
}

#[test]
fn touch_material_tracks_active_radar_palette_without_changing_the_profile() {
    let (root, _) = test_lib();
    let mut pal = solid_pal();
    pal[6..9].copy_from_slice(&[0, 52, 16]);
    write_bytes(&root.join("radaryuri.pal"), &pal);
    write_bytes(&root.join("radary.shp"), &raw_shp(8, 8, &[&[2; 64]]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    let mut hud = Hud::default();
    hud.load_assets(&lib, Ini::default());
    assert!(hud.touch_style.get().is_none());
    let common = hud.touch_theme().0;
    assert_eq!(hud.touch_theme().0, common);
    hud.set_side(2);
    let custom = hud.touch_theme().0;
    assert!(custom.base[1] > custom.base[0]);
    assert_ne!(custom.base, common.base);
    assert_ne!(custom.metal, common.metal);
    hud.set_side(1);
    assert_eq!(common, hud.touch_theme().0);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_keys_repaint_on_same_palette_reload_and_keep_authored_flash_frames() {
    let (root, lib) = test_lib();
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    hud.load_assets(&lib, Ini::default());
    hud.set_touch_panel(Some(touch::Panel::new(c.w as i32, false, false)));
    let mut paint = |hud: &mut Hud| {
        let g = hud
            .draw_touch_base(&mut c, &Input::default(), 100, SidebarReadout::Funds, 0)
            .unwrap();
        let r = g.tools[0];
        let y = r.y + r.h / 4 + 3;
        let x = r.x + r.w / 2;
        as_pixels(&c.pixels)[y as usize * c.w + x as usize]
    };
    let warm = paint(&mut hud);
    assert_eq!(warm, paint(&mut hud));
    let theme = hud.touch_theme();
    // Same colour histogram and opaque bounds, different center pixel.
    let mut mask = [1; 64];
    for y in 2..6 {
        mask[y * 8 + 2..y * 8 + 6].fill(0);
    }
    write_bytes(&root.join("repair.shp"), &raw_shp(8, 8, &[&mask, &[1; 64]]));
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    hud.load_assets(&lib, Ini::default());
    assert_eq!(hud.touch_theme(), theme);
    assert_ne!(warm, paint(&mut hud));
    let mut blink = [0; 64];
    blink[10] = 1;
    write_bytes(
        &root.join("tab00.shp"),
        &raw_shp(8, 8, &[&[1; 64], &mask, &[0; 64], &blink, &mask]),
    );
    let lib = Library::open(std::slice::from_ref(&root), "ra2").unwrap();
    hud.load_assets(&lib, Ini::default());
    hud.touch_theme();
    let art = theme::Artwork {
        style: hud.touch_style.get().unwrap(),
        assets: hud.assets.as_ref(),
        cover: 0,
        campaign: false,
    };
    assert_eq!(art.button(5, 3).unwrap().1, (2, 1, 1, 1));
    assert!(std::ptr::eq(
        art.button(5, 4).unwrap().0,
        &hud.sheet("tab00.shp").unwrap().frames[4]
    ));
    assert!(art.button(1, 0).is_none());
    assert!(art.button(99, 0).is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_tail_uses_only_visible_pixels_and_can_scroll_fully_into_view() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut c = Canvas::new();
    let total = 31;
    let catalog = (0..total)
        .map(|i| structures_card(&format!("ITEM{i:02}")))
        .collect();
    let state = state_with(1000, 0, catalog);
    for (columns, folded) in (1..=3).flat_map(|n| [(n, false), (n, true)]) {
        let mut hud = Hud::default();
        let panel = touch::Panel::new(CANVAS_W, false, folded).with_columns(columns);
        let field = CANVAS_W - panel.reserve();
        hud.set_viewport(0, field, (field, CANVAS_H));
        hud.set_touch_panel(Some(panel));
        let mut input = Input::default();
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        let grid = hud.catalog_grid.unwrap();
        let page = hud.touch.as_ref().unwrap().layout.unwrap().pages[0];
        let preview = &hud.hits[grid.first + grid.slots];
        assert!(matches!(preview.kind, HitKind::Build { .. }));
        assert!(preview.h > 0 && preview.h < grid.size.1);
        assert_eq!(preview.y + preview.h, page.y);
        let name = preview.type_id.clone();
        let x = preview.x + preview.w / 2;
        let right = preview.x + preview.w - 1;
        let y = page.y - 1;
        assert!(hud.touch_grid((x, y)));
        assert!(!hud.touch_grid((x, page.y)));
        assert_eq!(hud.hit_at(x, y).unwrap().type_id, name);
        assert!(matches!(
            hud.hit_at(x, y + 1).unwrap().kind,
            HitKind::PageDown
        ));
        let footer = sample_rgba(&c, x, y + 1);
        input.hover = (x, y);
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(sample_rgba(&c, right, y), hud.control_ink());
        assert_eq!(sample_rgba(&c, x, y), hud.control_ink());
        assert_eq!(sample_rgba(&c, x, y + 1), footer);
        hud.click(x, page.y, &state, &mut input, &mut 4, &land, &mut (0, 0));
        hud.sync_catalog_input(&state);
        assert_eq!(hud.page_offset, usize::from(columns));
        let full = find_build_hit(&hud, &name);
        assert_eq!(full.h, grid.size.1);
        assert!(full.y + full.h <= page.y);
        hud.scroll_sidebar(true);
        hud.sync_catalog_input(&state);
        assert_eq!(hud.page_offset, 0);
        hud.page_offset = usize::MAX;
        hud.sync_catalog_input(&state);
        assert_eq!(
            hud.page_offset,
            cameo_page_max_offset(total, grid.slots, usize::from(columns))
        );
        assert!(matches!(
            hud.hit_at(x, y + 1).unwrap().kind,
            HitKind::Consume
        ));
        assert!(!matches!(
            hud.hit_at(x, y).unwrap().kind,
            HitKind::Build { .. }
        ));
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_scroll_clips_both_edges_and_only_pages_snap_to_rows() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut c = Canvas::new();
    let mut input = Input::default();
    let state = state_with(
        1000,
        0,
        (0..43)
            .map(|i| structures_card(&format!("U{i:02}")))
            .collect(),
    );
    for (columns, folded) in (1..=3).flat_map(|n| [(n, false), (n, true)]) {
        let mut hud = Hud::default();
        let panel = touch::Panel::new(CANVAS_W, false, folded).with_columns(columns);
        let field = CANVAS_W - panel.reserve();
        hud.set_viewport(0, field, (field, CANVAS_H));
        hud.set_touch_panel(Some(panel));
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        let grid = hud.catalog_grid.unwrap();
        let (x, top) = grid.origin;
        let height = grid.size.1;
        let buttons = hud.touch.as_ref().unwrap().layout.unwrap().pages;
        let end = buttons[0].y;
        let step = usize::from(columns);
        let first = hud.hits[grid.first].type_id.clone();
        let second = hud.hits[grid.first + step].type_id.clone();
        let count = hud.hits.len();
        // The next tap may arrive before another paint.
        hud.scroll_cards(height - 1);
        hud.sync_catalog_input(&state);
        assert_eq!(hud.hits.len(), count);
        assert_eq!(hud.hit_at(x, top).unwrap().type_id, first);
        assert_eq!(hud.hit_at(x, top + 1).unwrap().type_id, second);
        assert_eq!(find_build_hit(&hud, &first).h, 1);
        assert!(!matches!(
            hud.hit_at(x, top - 1).unwrap().kind,
            HitKind::Build { .. }
        ));
        assert!(matches!(
            hud.hit_at(x, end - 1).unwrap().kind,
            HitKind::Build { .. }
        ));
        assert!(matches!(
            hud.hit_at(x, end).unwrap().kind,
            HitKind::PageDown
        ));
        hud.scroll_cards(2);
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        assert_eq!(hud.page_offset, step);
        assert_eq!(find_build_hit(&hud, &second).h, height - 1);
        let press = |hud: &mut Hud, input: &mut Input, i: usize| {
            let b = buttons[i];
            hud.click(b.x + 1, b.y + 1, &state, input, &mut 4, &land, &mut (0, 0));
            hud.sync_catalog_input(&state);
        };
        press(&mut hud, &mut input, 1);
        assert_eq!(hud.page_offset, step);
        assert_eq!(find_build_hit(&hud, &second).h, height);
        hud.scroll_cards(-1);
        hud.sync_catalog_input(&state);
        press(&mut hud, &mut input, 0);
        assert_eq!(hud.page_offset, step);
        assert_eq!(find_build_hit(&hud, &second).h, height);
        hud.scroll_cards(i32::MAX);
        hud.sync_catalog_input(&state);
        let last = hud.hit_at(x, end - 1).unwrap();
        assert_eq!(last.y + last.h, end);
        assert_eq!(last.h, height);
        assert!(matches!(last.kind, HitKind::Build { .. }));
        hud.scroll_cards(-1);
        hud.sync_catalog_input(&state);
        assert_eq!(hud.hit_at(x, end - 1).unwrap().h, height - 1);
        hud.scroll_cards(i32::MIN);
        hud.sync_catalog_input(&state);
        assert_eq!(find_build_hit(&hud, &first).h, height);
        assert_eq!(hud.hits.len(), count);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_scroll_preserves_partial_row_across_zoom_and_resets_on_tab_change() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    let mut input = Input::default();
    let catalog = (0..43)
        .map(|i| structures_card(&format!("U{i:02}")))
        .chain([vehicle_card("TRUCK", true)])
        .collect();
    let state = state_with(1000, 0, catalog);
    let panel = touch::Panel::new(CANVAS_W, false, false);
    let field = CANVAS_W - panel.reserve();
    hud.set_viewport(0, field, (field, CANVAS_H));
    hud.set_touch_panel(Some(panel));
    hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
    hud.scroll_wheel(-0.5);
    for columns in [2, 1, 3] {
        hud.set_touch_panel(Some(panel.with_columns(columns)));
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        let grid = hud.catalog_grid.unwrap();
        assert!((2 * hud.hits[grid.first].h - grid.size.1).abs() <= 3);
    }
    hud.sidebar_command(crate::commands::Command::Tab(TAB_VEHICLE), &mut input);
    hud.sync_catalog_input(&state);
    let grid = hud.catalog_grid.unwrap();
    assert_eq!(find_build_hit(&hud, "TRUCK").h, grid.size.1);
    hud.scroll_cards(40);
    assert_eq!(hud.row_inset.pixels, 0);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_zoom_keeps_the_first_unit_visible_and_rebinds_support_hits() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut c = Canvas::new();
    let mut input = Input::default();
    let mut hud = Hud {
        active_tab: TAB_VEHICLE,
        tabs: tabs::Tabs::showing(TAB_VEHICLE),
        page_offset: 5,
        ..Hud::default()
    };
    let panel = touch::Panel::new(CANVAS_W, false, false);
    let field = CANVAS_W - panel.reserve();
    hud.set_viewport(0, field, (field, CANVAS_H));
    let catalog = (0..25)
        .map(|i| vehicle_card(&format!("V{i:02}"), true))
        .chain([Card {
            tab: TAB_DEFENSE,
            ..structures_card("FORT")
        }])
        .collect();
    let mut state = state_with(1000, 0, catalog);
    if let BattleResponse::State { support, .. } = &mut state {
        *support = Some(Box::new([support_view("Drop", "DROP", 0, 10, true, false)]));
    }
    let mut previous = None;
    for (columns, expected) in [(1, 5), (3, 3), (2, 2)] {
        hud.set_touch_panel(Some(panel.with_columns(columns)));
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        let grid = hud.catalog_grid.unwrap();
        let (x, y) = grid.origin;
        assert_eq!(hud.page_offset, expected);
        if let Some(name) = previous.as_deref() {
            assert_eq!(find_build_hit(&hud, name).y, y);
        }
        previous = Some(hud.hits[grid.first].type_id.clone());
        assert!(!hud.touch_grid((x - 1, y)));
        assert!(!hud.touch_grid((x, y - 1)));
        assert!(!hud.touch_grid((x + grid.size.0 * i32::from(columns), y)));
        for column in 0..columns {
            let left = x + grid.size.0 * i32::from(column);
            let right = left + grid.size.0 - 1;
            assert!(hud.touch_grid((left, y)) && hud.touch_grid((right, y)));
            let hit = &hud.hits[grid.first + usize::from(column)];
            assert_eq!(hit.type_id, hud.hit_at(right, y).unwrap().type_id);
        }
        // A tab change before the next frame reuses the same painted cells.
        hud.sidebar_command(crate::commands::Command::Tab(TAB_DEFENSE), &mut input);
        hud.sync_catalog_input(&state);
        let support = support_hit_for(&hud, "Drop");
        assert_eq!((support.x, support.y), (x, y));
        let fort = find_build_hit(&hud, "FORT");
        let next = if columns == 1 {
            (x, y + grid.size.1)
        } else {
            (x + grid.size.0, y)
        };
        assert_eq!((fort.x, fort.y), next);
        hud.sidebar_command(crate::commands::Command::Tab(TAB_VEHICLE), &mut input);
        hud.page_offset = expected;
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_paging_follows_catalog_limits_and_restores_the_previous_plate() {
    let (root, lib) = test_lib();
    let land = empty_land(&lib);
    let mut hud = Hud::default();
    let panel = touch::Panel::new(CANVAS_W, false, false);
    let field = CANVAS_W - panel.reserve();
    hud.set_viewport(0, field, (field, CANVAS_H));
    hud.set_touch_panel(Some(panel));
    let mut c = Canvas::new();
    let input = Input::default();
    let catalog = (0..30)
        .map(|i| structures_card(&format!("ITEM{i}")))
        .collect();
    let state = state_with(1000, 0, catalog);
    let mut paint = |hud: &mut Hud| {
        hud.draw(&mut c, &lib, &state, &input, 4, &land, (0, 0));
        let pages = hud.touch.as_ref().unwrap().layout.unwrap().pages;
        pages.map(|r| {
            let x = r.x + r.w / 2;
            let y = r.y + r.h / 4;
            let hit = hud.hit_at(x, y).unwrap();
            (matches!(hit.kind, HitKind::Consume), sample_rgba(&c, x, y))
        })
    };
    let first = paint(&mut hud);
    assert!(!first[0].0 && first[1].0);
    hud.page_offset = 28;
    let last = paint(&mut hud);
    assert!(last[0].0 && !last[1].0);
    assert_ne!(first[0].1, last[0].1);
    assert_ne!(first[1].1, last[1].1);
    hud.page_offset = 0;
    assert_eq!(first, paint(&mut hud));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn touch_labels_keep_short_custom_names_and_drop_keyboard_help() {
    let (root, lib) = test_lib();
    let mut hud = Hud::default();
    hud.load_assets(&lib, Ini::default());
    let csf = &mut hud.assets.as_mut().unwrap().csf;
    for (key, value) in [
        ("tip:diplomacybutton", "外交按鈕"),
        ("tip:briefingbutton", "Mission Button"),
        ("txt_sell_mode", "回收模式"),
        ("tip:tab1", "指挥部"),
        ("tip:tab2", "Defences (D)"),
        ("tip:tab3", "A\nB"),
    ] {
        csf.insert(key.into(), value.into());
    }
    let style = TouchStyle::load(&hud);
    let mut art = theme::Artwork {
        style: &style,
        assets: hud.assets.as_ref(),
        cover: 0,
        campaign: false,
    };
    assert_eq!(art.caption(0), Some("外交"));
    art.campaign = true;
    assert_eq!(art.caption(0), Some("Mission"));
    assert_eq!(art.caption(4), Some("回收"));
    assert_eq!(art.caption(5), Some("指挥部"));
    assert_eq!(art.caption(6), None);
    assert_eq!(art.caption(7), None);
    let _ = fs::remove_dir_all(root);
}
