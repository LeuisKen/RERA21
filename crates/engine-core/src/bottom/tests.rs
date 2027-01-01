use super::*;
use rera21_assets::mix;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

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
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.push(1);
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
    // index 1 = yellow (6-bit)
    pal[3] = 63;
    pal[4] = 56;
    pal[5] = 20;
    // index 2 = cyan for hover frame
    pal[6] = 0;
    pal[7] = 63;
    pal[8] = 63;
    pal
}

fn temp_root(label: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "rera21-bottom-{}-{}-{}",
        label,
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_ra2(root: &std::path::Path) -> Library {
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
    Library::open(std::slice::from_ref(&root.to_path_buf()), "ra2").expect("open")
}

fn sample(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let i = (y as usize * c.w + x as usize) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

#[test]
fn missing_assets_draw_nothing_and_hit_none() {
    let root = temp_root("empty");
    let lib = open_ra2(&root);
    let bar = Bar::new(&lib);
    let mut c = Canvas::new();
    let clear = [9, 18, 27, 255];
    c.clear(clear);
    let before = c.pixels.clone();
    bar.draw(&mut c, (40, 940));
    assert_eq!(
        c.pixels, before,
        "must not invent chrome when SHPs are absent"
    );
    assert!(bar.hit(40, 940).is_none());
    assert!(bar.hit(0, 928).is_none());
    assert!(bar.hit(100, 100).is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn message_strip_uses_closed_caps_and_does_not_tile_the_command_background() {
    let root = temp_root("dialog");
    write_bytes(&root.join("sidebar.pal"), &solid_pal());
    let open = [1; 4];
    let closed = [2; 4];
    write_bytes(
        &root.join("lendcap.shp"),
        &raw_shp(2, 2, &[&open, &open, &closed]),
    );
    write_bytes(&root.join("rendcap.shp"), &raw_shp(2, 2, &[&open]));
    write_bytes(&root.join("lspacer.shp"), &raw_shp(2, 2, &[&open]));
    write_bytes(&root.join("bttnbkgd.shp"), &raw_shp(2, 2, &[&closed]));
    let mut bar = Bar::new(&open_ra2(&root));
    bar.set_width(1539);
    let mut canvas = Canvas::new();
    canvas.clear([0, 0, 0, 255]);
    bar.draw_message_strip(&mut canvas, (0, 0));
    assert_eq!(sample(&canvas, 0, BAR_Y0), [252, 224, 80, 255]);
    assert_eq!(sample(&canvas, 2, BAR_Y0), [0, 0, 0, 255]);
    assert_eq!(sample(&canvas, BATTLE_W - 4, BAR_Y0), [0, 252, 252, 255]);
    assert_eq!(sample(&canvas, BATTLE_W - 2, BAR_Y0), [252, 224, 80, 255]);
    canvas.resize(1707, 960);
    canvas.clear([0, 0, 0, 255]);
    bar.draw_commands(&mut canvas, (-1, -1), false);
    assert_eq!(sample(&canvas, 1537, BAR_Y0), [252, 224, 80, 255]);
    assert_eq!(sample(&canvas, 1539, BAR_Y0), [0, 0, 0, 255]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn draws_real_chrome_and_maps_hits_to_keys() {
    let root = temp_root("full");
    write_bytes(&root.join("sidebar.pal"), &solid_pal());

    const CAP_H: i16 = 32;
    const TILE_W: i16 = 52;
    const TILE_H: i16 = 32;
    let cap_px = vec![1u8; (CAP_W as usize) * (CAP_H as usize)];
    let tile_px = vec![1u8; (TILE_W as usize) * (TILE_H as usize)];
    let btn0 = vec![1u8; (BTN_W * BTN_H) as usize];
    let btn1 = vec![2u8; (BTN_W * BTN_H) as usize];

    write_bytes(
        &root.join("lendcap.shp"),
        &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
    );
    write_bytes(
        &root.join("rendcap.shp"),
        &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
    );
    write_bytes(
        &root.join("bttnbkgd.shp"),
        &raw_shp(TILE_W, TILE_H, &[&tile_px]),
    );
    for (name, _) in BUTTONS {
        write_bytes(
            &root.join(name),
            &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0, &btn1]),
        );
    }

    let lib = open_ra2(&root);
    let mut bar = Bar::new(&lib);
    let start = (BATTLE_W - 2 * CAP_W) % i32::from(TILE_W);
    let first = start + CAP_W;
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    bar.draw(&mut c, (-1, -1));

    // Left end cap and first button must paint opaque palette colors.
    assert_ne!(sample(&c, start + 1, BAR_Y0 + 1), [0, 0, 0, 255]);
    assert_ne!(sample(&c, first + 1, BAR_Y0 + 1), [0, 0, 0, 255]);
    assert_ne!(sample(&c, BATTLE_W - 2, BAR_Y0 + 1), [0, 0, 0, 255]);

    let expected = [
        Command::Team(Team::Select, 1),
        Command::Team(Team::Select, 2),
        Command::TypeSelect,
        Command::DeployObject,
        Command::GuardObject,
        Command::PlanningMode,
    ];
    let tips = [
        "tip:team01",
        "tip:team02",
        "tip:typeselect",
        "tip:deploy",
        "tip:guard",
        "tip:planningmode",
    ];
    for (i, key) in expected.iter().enumerate() {
        let x = first + (i as i32) * BTN_W + BTN_W / 2;
        let y = BAR_Y0 + BTN_H / 2;
        assert_eq!(bar.hit(x, y), Some(*key), "slot {i}");
        assert_eq!(bar.tip_at(x, y).unwrap().0, tips[i]);
    }

    // Decorative strip / outside battle width: no command.
    assert!(bar.hit(CAP_W / 2, BAR_Y0 + 1).is_none());
    assert!(bar.hit(BATTLE_W - CAP_W / 2, BAR_Y0 + 1).is_none());
    assert!(bar.hit(first + 6 * BTN_W + 10, BAR_Y0 + 1).is_none());
    assert!(bar.hit(40, 10).is_none());

    // Press swaps to the second frame (cyan vs yellow).
    let idle = sample(&c, first + 1, BAR_Y0 + 1);
    let mut hovered = Canvas::new();
    hovered.clear([0, 0, 0, 255]);
    bar.draw(&mut hovered, (first + 1, BAR_Y0 + 1));
    let hot = sample(&hovered, first + 1, BAR_Y0 + 1);
    assert_ne!(
        idle, hot,
        "hover must use the second SHP frame when present"
    );

    let thumb = (first - 1, BAR_Y0 + 1);
    let closed = (BATTLE_W - 2 * CAP_W, BAR_Y0 + 1);
    assert!(!bar.same_control((start - 1, thumb.1), thumb));
    assert!(!bar.same_control(thumb, (first, thumb.1)));
    assert!(bar.same_control(thumb, (start, thumb.1)));
    assert_eq!(bar.tip_at(thumb.0, thumb.1).unwrap().0, "tip:thumbopen");
    assert_eq!(bar.toggle_thumb(thumb), Some(false));
    assert_eq!(bar.tip_at(closed.0, closed.1).unwrap().0, "tip:thumbclosed");
    assert_eq!(bar.hit(first, thumb.1), None);
    assert_eq!(bar.tip_at(first, thumb.1), None);
    assert_eq!(bar.toggle_thumb(thumb), None);
    assert_eq!(bar.toggle_thumb(closed), Some(true));
    assert_eq!(bar.hit(first, thumb.1), Some(expected[0]));
    bar.disable();
    assert_eq!(bar.tip_at(closed.0, closed.1), None);
    assert_eq!(bar.toggle_thumb(closed), None);
    assert_eq!(bar.hit(first, thumb.1), None);
    assert_eq!(bar.tip_at(first, thumb.1), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn skips_missing_button_without_shifting_fake_hits() {
    let root = temp_root("partial");
    write_bytes(&root.join("sidebar.pal"), &solid_pal());
    const CAP_H: i16 = 32;
    let cap_px = vec![1u8; (CAP_W as usize) * (CAP_H as usize)];
    let btn0 = vec![1u8; (BTN_W * BTN_H) as usize];
    write_bytes(
        &root.join("lendcap.shp"),
        &raw_shp(CAP_W as i16, CAP_H, &[&cap_px]),
    );
    // Only first and third icons present; others stay absent.
    write_bytes(
        &root.join("button00.shp"),
        &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0]),
    );
    write_bytes(
        &root.join("button03.shp"),
        &raw_shp(BTN_W as i16, BTN_H as i16, &[&btn0]),
    );

    let lib = open_ra2(&root);
    let bar = Bar::new(&lib);
    // Packed layout: Digit1 then KeyT (missing slots do not invent placeholders).
    assert_eq!(
        bar.hit(CAP_W + BTN_W / 2, BAR_Y0 + 1),
        Some(Command::Team(Team::Select, 1))
    );
    assert_eq!(
        bar.hit(CAP_W + BTN_W + BTN_W / 2, BAR_Y0 + 1),
        Some(Command::TypeSelect)
    );
    assert_eq!(
        bar.tip_at(CAP_W + BTN_W + BTN_W / 2, BAR_Y0 + 1).unwrap().0,
        "tip:typeselect"
    );
    assert!(bar.hit(CAP_W + 2 * BTN_W + BTN_W / 2, BAR_Y0 + 1).is_none());

    let mut c = Canvas::new();
    let clear = [3, 4, 5, 255];
    c.clear(clear);
    bar.draw(&mut c, (-1, -1));
    // No rendcap / tile / remaining buttons → those pixels stay cleared.
    assert_eq!(sample(&c, BATTLE_W - 2, BAR_Y0 + 1), clear);
    let _ = fs::remove_dir_all(&root);
}
