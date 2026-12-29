use super::*;
use crate::config::{RANDOM_COUNTRY, seat_country_valid};
use rera21_assets::mix;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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
        push_u32(&mut bytes, mix::hash_filename(name));
        push_u32(&mut bytes, rel);
        push_u32(&mut bytes, payload.len() as u32);
        rel = rel.saturating_add(payload.len() as u32);
    }
    for (_, payload) in files {
        bytes.extend_from_slice(payload);
    }
    bytes
}

fn write_bytes(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(bytes).unwrap();
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "rera21-setup-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_pcx(r: u8, g: u8, b: u8) -> Vec<u8> {
    const HDR: usize = 128;
    let mut header = vec![0u8; HDR];
    header[0] = 0x0A;
    header[1] = 5;
    header[2] = 1;
    header[3] = 8;
    header[8..10].copy_from_slice(&1u16.to_le_bytes()); // xmax = 1 → width 2
    header[10..12].copy_from_slice(&1u16.to_le_bytes());
    header[65] = 1;
    header[66..68].copy_from_slice(&2u16.to_le_bytes());
    let mut body = vec![1u8, 1u8, 1u8, 1u8];
    let mut out = header;
    out.append(&mut body);
    out.push(0x0C);
    let mut pal = vec![0u8; 768];
    pal[0..3].copy_from_slice(&[255, 0, 255]); // magenta key
    pal[3..6].copy_from_slice(&[r, g, b]);
    out.extend_from_slice(&pal);
    out
}

fn open_lib(root: &Path) -> Library {
    super::super::tests::write_ra2_base(root);
    let nested = td_mix(&[("inside.bin", b"N")]);
    let ra2md = td_mix(&[
        ("cachemd.mix", nested.as_slice()),
        ("ntrlmd.mix", nested.as_slice()),
        ("conqmd.mix", nested.as_slice()),
        ("genermd.mix", nested.as_slice()),
        ("isogenmd.mix", nested.as_slice()),
        ("cameomd.mix", nested.as_slice()),
    ]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(&root.join("ra2md.mix"), &ra2md);
    write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"M")]));
    for name in FLAG_FILES {
        write_bytes(&root.join(name), &sample_pcx(20, 40, 200));
    }
    write_bytes(&root.join("cce_i.pcx"), &sample_pcx(40, 200, 40));
    write_bytes(&root.join("cue_i.pcx"), &sample_pcx(80, 80, 80));
    write_bytes(&root.join("trakgrip.pcx"), &sample_pcx(220, 200, 40));
    write_bytes(&root.join("dnarrowr.pcx"), &sample_pcx(220, 24, 24));
    write_bytes(&root.join("dnarrowp.pcx"), &sample_pcx(180, 16, 16));
    Library::open(&[root.to_path_buf()], "yuri").expect("open")
}

fn base_cfg(root: &Path) -> Config {
    Config {
        manage_mods: false,
        mod_id: None,
        roots: vec![root.to_path_buf()],
        profile: "yuri".into(),
        map: "xmp29u2.map".into(),
        campaign: false,
        difficulty: Default::default(),
        mission_globals: 0,
        faction_pinned: false,
        campaign_speed: crate::config::DEFAULT_CAMPAIGN_SPEED,
        faction: 0,
        speed: 6,
        direct: false,
        offscreen: false,
        frames: None,
        snapshot: None,
        script: None,
        setup: Default::default(),
    }
}

fn logic_canvas() -> Canvas {
    Canvas {
        labels: Default::default(),
        w: 800,
        h: 600,
        pixels: vec![0; 800 * 600 * 4],
    }
}

#[test]
fn loose_map_title_is_displayed_without_changing_the_load_path() {
    let root = temp_root("loose-map");
    let mut cfg = base_cfg(&root);
    cfg.map = "pass.mpr".into();
    write_bytes(
        &root.join(&cfg.map),
        "[Map]\nSize=0,0,2,3\nLocalSize=0,0,2,3\nTheater=TEMPERATE\n[Basic]\nName=雪山隘口 (4)\n"
            .as_bytes(),
    );
    let lib = open_lib(&root);
    let catalog = crate::menu::maps::Catalog::new(&lib, &cfg);
    assert_eq!(catalog.name(false), "pass.mpr");
    assert_eq!(catalog.display_label(false), "雪山隘口 (4)");
    let (_, _, title) = crate::menu::maps::load_preview(&lib, &cfg.map, None);
    let label =
        |cfg: &Config, name| crate::menu::battlefield_label(&lib, cfg, &Default::default(), name);
    assert_eq!(label(&cfg, title.as_deref()), "雪山隘口 (4)");
    cfg.campaign = true;
    assert_eq!(label(&cfg, title.as_deref()), label(&cfg, None));
    assert_eq!(cfg.map, "pass.mpr");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn setup_and_battle_share_the_local_name_without_importing_asset_identity() {
    let root = temp_root("local-name");
    write_bytes(
        &root.join("ra2md.ini"),
        b"[MultiPlayer]\nHandle=Imported Asset Player\n",
    );
    let lib = open_lib(&root);
    let cfg = base_cfg(&root);
    let panel = Panel::new(&lib);
    let mut hud = crate::hud::Hud::default();
    hud.configure_panel(&lib, &cfg, None);
    assert_ne!(panel.local_name, "Imported Asset Player");
    assert_eq!(hud.skirmish_player_name(0), panel.local_name);
    assert_ne!(hud.skirmish_player_name(1), panel.local_name);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn dropdown_country_and_color_conflict_write_config() {
    let root = temp_root("country-color");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);
    assert!(panel.flags[0].is_some());
    assert!(panel.check_on.is_some());
    assert!(panel.grip.is_some());
    assert!(panel.arrow.is_some());
    assert!(panel.arrow_press.is_some());
    assert_eq!(CPU_LABELS[1], "簡單的敵人");
    assert_eq!(FLAG_LABELS[4], "於盟友建造場旁建造");
    assert_eq!(SLIDER_LABELS[2], "部隊數");

    // Open country dropdown on human row and pick Russia (index 4).
    let cy = row_y(0);
    assert!(panel.pointer("down", COL_COUNTRY.0 + 8, cy + 4, &mut cfg, 4));
    assert!(panel.open.is_some());
    let country_h = dropdown_options(Field::Country, 4, "yuri") as i32 * DROP_ITEM_H;
    let country_y0 = dropdown_y(0, country_h);
    let opt_y = country_y0 + 4 * DROP_ITEM_H + 2;
    assert!(panel.pointer("down", COL_COUNTRY.0 + 8, opt_y, &mut cfg, 4));
    assert_eq!(cfg.setup.rows[0].country, 4);
    assert_eq!(cfg.faction, 1);
    assert!(panel.open.is_none());

    // Seat1 takes color 0 while human already has 0 → human is swapped away.
    // With 4 players the color list is 4 swatches + ???.
    cfg.setup.rows[0].color = 0;
    cfg.setup.rows[1].color = 8;
    assert!(panel.pointer("down", COL_COLOR.0 + 4, row_y(1) + 4, &mut cfg, 4));
    let color_h = dropdown_options(Field::Color, 4, "yuri") as i32 * DROP_ITEM_H;
    let color_y0 = dropdown_y(1, color_h);
    assert!(panel.pointer("down", COL_COLOR.0 + 4, color_y0 + 2, &mut cfg, 4));
    assert_eq!(cfg.setup.rows[1].color, 0);
    assert_ne!(cfg.setup.rows[0].color, 0);

    // Start conflict swaps (??? + 1..=4 → index 3 is start 3).
    cfg.setup.rows[0].start = 3;
    cfg.setup.rows[1].start = 0;
    assert!(panel.pointer("down", COL_START.0 + 4, row_y(1) + 4, &mut cfg, 4));
    let start_h = dropdown_options(Field::Start, 4, "yuri") as i32 * DROP_ITEM_H;
    let start_y0 = dropdown_y(1, start_h);
    assert!(panel.pointer(
        "down",
        COL_START.0 + 4,
        start_y0 + 3 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[1].start, 3);
    assert_eq!(cfg.setup.rows[0].start, 0);

    // Player-count caps: 2 seats → 3 color choices, 3 starts, 3 teams.
    assert_eq!(dropdown_options(Field::Color, 2, "yuri"), 3);
    assert_eq!(dropdown_options(Field::Start, 2, "yuri"), 3);
    assert_eq!(dropdown_options(Field::Team, 2, "yuri"), 3);
    assert_eq!(dropdown_options(Field::Color, 8, "yuri"), 9);
    assert_eq!(dropdown_options(Field::Start, 8, "yuri"), 9);
    assert_eq!(dropdown_options(Field::Team, 8, "yuri"), 5);
    assert_eq!(dropdown_options(Field::Country, 4, "yuri"), 11);
    assert_eq!(dropdown_options(Field::Country, 4, "ra2"), 10);

    // Grip right edge never past 480; runtime paint must fit "10000" in the value box.
    let gx = slider_grip_x(1.0, 10);
    assert!(gx - 5 + 10 <= SLIDER_GRIP_RIGHT);
    cfg.setup.credits = 10_000;
    let mut value_canvas = logic_canvas();
    panel.draw(&mut value_canvas, &cfg, 4, (0, 0));
    let credit_label = format!("{}", cfg.setup.credits);
    assert_eq!(credit_label.as_str(), "10000");
    let value_inner = SLIDER_VALUE_X1 - SLIDER_VALUE_X0 - 2;
    assert!(value_inner >= (credit_label.len() as i32) * 9);
    let track_y = SLIDER_YS[1] - SLIDER_H / 2;
    let mut lit = 0usize;
    for y in (track_y + 1)..(track_y + SLIDER_H - 1) {
        for x in (SLIDER_VALUE_X0 + 1)..(SLIDER_VALUE_X1 - 1) {
            let i = (y as usize * value_canvas.w + x as usize) * 4;
            // Glyphs may alpha-blend onto VALUE_BG; accept bright yellow-ish ink.
            if value_canvas.pixels[i] > 180 && value_canvas.pixels[i + 1] > 120 {
                lit += 1;
            }
        }
    }
    assert!(lit > 20, "max-credit digits must paint into the value box");

    panel.close();
    assert!(panel.open.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn skirmish_sliders_follow_profile_bounds_and_retain_player_choices() {
    let root = temp_root("dialog");
    write_bytes(
        &root.join("rules.ini"),
        b"[MultiplayerDialogSettings]\nMaxUnitCount=2\n",
    );
    write_bytes(
        &root.join("rulesmd.ini"),
        b"[MultiplayerDialogSettings]\nMinUnitCount=8\nUnitCount=320\nMaxUnitCount=512\n\
              MinMoney=2000\nMoney=13750\nMaxMoney=22000\nMoneyIncrement=250\n",
    );
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);
    panel.prepare(&mut cfg, &[]);
    assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (320, 13_750));
    let mid = (SLIDER_X0 + SLIDER_X1) / 2;
    for (x, count, money) in [
        (SLIDER_X0, 8, 2_000),
        (mid, 260, 12_000),
        (SLIDER_X1, 512, 22_000),
    ] {
        for y in [SLIDER_YS[1], SLIDER_YS[2]] {
            assert!(panel.pointer("down", x, y, &mut cfg, 2));
            assert!(panel.pointer("up", x, y, &mut cfg, 2));
        }
        assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (count, money));
    }
    assert_eq!(slider_position(260, 8, 512), 0.5);
    assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
    assert!(panel.pointer("move", SLIDER_X0 + 1, SLIDER_YS[1], &mut cfg, 2));
    assert!(panel.pointer("up", SLIDER_X0 + 1, SLIDER_YS[1], &mut cfg, 2));
    let mut reopened = Panel::new(&lib);
    reopened.prepare(&mut cfg, &[]);
    assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (512, 2_250));
    let rows = map_dialog(b"[multiplayerdialogsettings]\nMaxUnitCount=48\n").unwrap();
    reopened.prepare(&mut cfg, &rows);
    assert_eq!((cfg.setup.unit_count, cfg.setup.credits), (48, 2_250));
    let mut restored = base_cfg(&root);
    restored.setup.unit_count = 299;
    restored.setup.credits = 8_000;
    restored.setup.seed = Some(17);
    restored.speed = 7;
    reopened.prepare(&mut restored, &[]);
    assert_eq!(
        (restored.setup.unit_count, restored.setup.credits),
        (299, 8_000)
    );
    assert_eq!((restored.setup.seed, restored.speed), (Some(17), 7));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn skirmish_sliders_handle_zero_fixed_and_wide_ranges() {
    let classic = dialog_rules(None, &[]);
    assert_eq!((classic.unit_count, classic.money_increment), (10, 1_000));
    let rows = map_dialog(
        b"[MultiplayerDialogSettings]\nUnitCount=0\nMaxUnitCount=0\n\
              MinMoney=8000\nMaxMoney=5000\nMoneyIncrement=0\n",
    )
    .unwrap();
    let mp = dialog_rules(Some(&[]), &rows);
    assert_eq!((mp.unit_count, mp.max_unit_count), (0, 0));
    assert_eq!(
        (mp.min_money, mp.max_money, mp.money_increment),
        (8_000, 8_000, 1)
    );
    assert_eq!(slider_position(0, 0, 0), 0.0);
    assert_eq!(slider_value(SLIDER_X1, 0, 0, 1), 0);
    assert_eq!(slider_value(SLIDER_X1, 100, 550, 200), 550);
    assert_eq!(slider_value(i32::MIN, 10, u32::MAX, 1), 10);
    assert_eq!(slider_value(i32::MAX, 10, u32::MAX, 1), u32::MAX);
    assert_eq!(slider_value(SLIDER_X1, 10, u32::MAX, u32::MAX), u32::MAX);
}

#[test]
fn checkboxes_and_sliders_update_unique_config() {
    let root = temp_root("checks-sliders");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);
    assert_eq!(cfg.setup.flags, [true, true, true, false, true]);

    let (cx, cy) = CHECK_POS[3];
    assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
    assert_eq!(cfg.setup.flags, [true; 5]);

    let (cx, cy) = CHECK_POS[0];
    assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
    assert!(!cfg.setup.flags[0]);
    let (cx, cy) = CHECK_POS[4];
    assert!(panel.pointer("down", cx + 2, cy + 2, &mut cfg, 2));
    assert!(!cfg.setup.flags[4]);

    // Click left end of speed track → 0; drag to right → 9; release past edge keeps max.
    assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[0], &mut cfg, 2));
    assert_eq!(cfg.speed, 0);
    assert!(panel.pointer("move", SLIDER_X1, SLIDER_YS[0], &mut cfg, 2));
    assert_eq!(cfg.speed, 9);
    assert!(panel.pointer("move", SLIDER_X1 + 40, SLIDER_YS[0] - 80, &mut cfg, 2));
    assert_eq!(cfg.speed, 9);
    assert!(panel.pointer("up", SLIDER_X1 + 40, SLIDER_YS[0] - 80, &mut cfg, 2));
    assert!(panel.drag.is_none());
    assert_eq!(cfg.speed, 9);

    // Inclusive ends: click SLIDER_X0 / SLIDER_X1 directly for min / max credits.
    assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
    assert_eq!(cfg.setup.credits, 5_000);
    assert!(panel.pointer("up", SLIDER_X0, SLIDER_YS[1], &mut cfg, 2));
    assert!(panel.pointer("down", SLIDER_X1, SLIDER_YS[1], &mut cfg, 2));
    assert_eq!(cfg.setup.credits, 10_000);
    assert!(panel.pointer("up", SLIDER_X1, SLIDER_YS[1], &mut cfg, 2));

    assert!(panel.pointer("down", SLIDER_X0, SLIDER_YS[2], &mut cfg, 2));
    assert_eq!(cfg.setup.unit_count, 0);
    assert!(panel.pointer("up", SLIDER_X0, SLIDER_YS[2], &mut cfg, 2));
    assert!(panel.pointer("down", SLIDER_X1, SLIDER_YS[2], &mut cfg, 2));
    assert_eq!(cfg.setup.unit_count, 10);
    assert!(panel.pointer("up", SLIDER_X1, SLIDER_YS[2], &mut cfg, 2));
    assert!(panel.drag.is_none());

    let mut canvas = logic_canvas();
    panel.draw(&mut canvas, &cfg, 4, (COL_COUNTRY.0 + 2, row_y(0) + 2));
    assert_eq!(canvas.w, 800);
    assert_eq!(canvas.h, 600);

    // AI difficulty dropdown on seat 1.
    assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
    assert!(panel.pointer(
        "down",
        COL_PLAYER.0 + 4,
        row_y(1) + ROW_H + 3 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[1].cpu, 3);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ai_slot_close_reopen_resets_start_after_player_takes_old_point() {
    let root = temp_root("ai-close-reopen");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);

    // Seat 1 starts open with a fixed start that the human can later claim.
    cfg.setup.rows[1].cpu = 2;
    cfg.setup.rows[1].country = 4;
    cfg.setup.rows[1].color = 1;
    cfg.setup.rows[1].start = 3;
    cfg.setup.rows[1].team = 2;

    // Close AI slot → player cleared.
    assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
    let cpu_h = dropdown_options(Field::Cpu, 4, "yuri") as i32 * DROP_ITEM_H;
    let cpu_y0 = dropdown_y(1, cpu_h);
    assert!(panel.pointer("down", COL_PLAYER.0 + 4, cpu_y0 + 2, &mut cfg, 4));
    assert_eq!(cfg.setup.rows[1], Seat::default());

    // Human occupies the old start point while the AI seat is closed.
    cfg.setup.rows[0].start = 3;
    assert_eq!(cfg.setup.rows[1].start, 0);

    // Reopen as medium: random country/color/start, no team — no start clash.
    assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
    assert!(panel.pointer(
        "down",
        COL_PLAYER.0 + 4,
        cpu_y0 + 2 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[1].cpu, 2);
    assert_eq!(cfg.setup.rows[1].country, 10);
    assert_eq!(cfg.setup.rows[1].color, 8);
    assert_eq!(cfg.setup.rows[1].start, 0);
    assert_eq!(cfg.setup.rows[1].team, 0);
    assert_eq!(cfg.setup.rows[0].start, 3);
    assert!(find_start_owner(&cfg, 3, 0, 4).is_none());

    // Korea (country=8) is Allied, not Yuri.
    apply_dropdown(
        &mut cfg,
        OpenDrop {
            row: 0,
            field: Field::Country,
        },
        8,
        4,
    );
    assert_eq!(cfg.setup.rows[0].country, 8);
    assert_eq!(cfg.faction, 0);
    apply_dropdown(
        &mut cfg,
        OpenDrop {
            row: 0,
            field: Field::Country,
        },
        9,
        4,
    );
    assert_eq!(cfg.setup.rows[0].country, 9);
    assert_eq!(cfg.faction, 2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ai_slot_difficulty_change_keeps_other_options() {
    let root = temp_root("ai-difficulty-keep");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);

    cfg.setup.rows[1] = Seat {
        cpu: 1,
        country: 5,
        color: 3,
        start: 2,
        team: 1,
    };

    // Change easy → hard; country/color/start/team stay put.
    assert!(panel.pointer("down", COL_PLAYER.0 + 4, row_y(1) + 4, &mut cfg, 4));
    let cpu_h = dropdown_options(Field::Cpu, 4, "yuri") as i32 * DROP_ITEM_H;
    let cpu_y0 = dropdown_y(1, cpu_h);
    assert!(panel.pointer(
        "down",
        COL_PLAYER.0 + 4,
        cpu_y0 + 3 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[1].cpu, 3);
    assert_eq!(cfg.setup.rows[1].country, 5);
    assert_eq!(cfg.setup.rows[1].color, 3);
    assert_eq!(cfg.setup.rows[1].start, 2);
    assert_eq!(cfg.setup.rows[1].team, 1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ra2_country_pool_hides_yuri_for_human_and_ai() {
    let root = temp_root("ra2-country-pool");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    cfg.profile = "ra2".into();
    let mut panel = Panel::new(&lib);

    assert_eq!(dropdown_options(Field::Country, 4, "ra2"), 10);
    assert_eq!(COUNTRY_NAMES[9], "尤里");
    assert_eq!(COUNTRY_NAMES[10], "???");

    // Human: last RA2 option is random sentinel 10, never Yuri index 9.
    let country_h = dropdown_options(Field::Country, 4, "ra2") as i32 * DROP_ITEM_H;
    let country_y0 = dropdown_y(0, country_h);
    assert!(panel.pointer("down", COL_COUNTRY.0 + 8, row_y(0) + 4, &mut cfg, 4));
    assert!(panel.pointer(
        "down",
        COL_COUNTRY.0 + 8,
        country_y0 + 9 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[0].country, RANDOM_COUNTRY);
    assert_eq!(cfg.faction, 0);
    assert!(seat_country_valid("ra2", cfg.setup.rows[0].country));
    assert_eq!(country_display_index("ra2", cfg.setup.rows[0].country), 10);
    assert_eq!(
        COUNTRY_NAMES[country_display_index("ra2", cfg.setup.rows[0].country)],
        "???"
    );

    // Korea (index 8) stays Allied on RA2; there is no 9th concrete country.
    apply_dropdown(
        &mut cfg,
        OpenDrop {
            row: 0,
            field: Field::Country,
        },
        8,
        4,
    );
    assert_eq!(cfg.setup.rows[0].country, 8);
    assert_eq!(cfg.faction, 0);
    assert_eq!(country_display_index("ra2", 8), 8);
    assert_eq!(COUNTRY_NAMES[8], "韓國");

    // AI seat uses the same pool: last click writes RANDOM_COUNTRY.
    assert!(panel.pointer("down", COL_COUNTRY.0 + 8, row_y(1) + 4, &mut cfg, 4));
    let ai_y0 = dropdown_y(1, country_h);
    assert!(panel.pointer(
        "down",
        COL_COUNTRY.0 + 8,
        ai_y0 + 9 * DROP_ITEM_H + 2,
        &mut cfg,
        4
    ));
    assert_eq!(cfg.setup.rows[1].country, RANDOM_COUNTRY);
    assert!(seat_country_valid("ra2", cfg.setup.rows[1].country));

    // Out-of-pool Yuri index must not paint as Yuri under RA2.
    cfg.setup.rows[0].country = 9;
    assert_eq!(country_display_index("ra2", 9), 10);
    assert_eq!(COUNTRY_NAMES[country_display_index("ra2", 9)], "???");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn same_field_and_outside_clicks_dismiss_a_dropdown_without_changing_the_seat() {
    let root = temp_root("toggle-list");
    let lib = open_lib(&root);
    let mut cfg = base_cfg(&root);
    let mut panel = Panel::new(&lib);
    let initial = cfg.setup.rows[0].country;
    for (action, x, y) in [
        ("down", COL_COUNTRY.0 + 8, row_y(0) + 4),
        ("right", 10, 20),
        ("down", PANEL_RIGHT, 12),
    ] {
        panel.pointer("down", COL_COUNTRY.0 + 8, row_y(0) + 4, &mut cfg, 4);
        assert!(panel.open.is_some());
        panel.pointer(action, x, y, &mut cfg, 4);
        assert!(panel.open.is_none());
        assert_eq!(cfg.setup.rows[0].country, initial);
    }
    std::fs::remove_dir_all(root).unwrap();
}
