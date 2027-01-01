mod switch;
use super::*;
use std::fs;
use std::time::{Duration, Instant};
use tempfile::tempdir;

pub(super) fn source(path: &Path, profile: ProfileId) {
    fs::create_dir_all(path).unwrap();
    // One five-byte record in a synthetic, unencrypted MIX.
    let mut mix = vec![1, 0];
    for n in [5u32, 123, 0, 5] {
        mix.extend(n.to_le_bytes());
    }
    mix.extend(b"hello");
    for name in profile.required() {
        fs::write(path.join(name.to_uppercase()), &mix).unwrap();
    }
}

pub(super) fn page(base: &Path) -> Page {
    let mut page = Page::new(ProfileId::Ra2, &[], true, None);
    page.base = Some(base.to_owned());
    page.entries = store::entries(base).unwrap();
    page
}

#[test]
fn host_choice_waits_for_an_interactive_file_page() {
    let dir = tempdir().unwrap();
    let mut page = page(dir.path());
    page.discovery = Discovery::Idle;
    assert!(page.accepts_choice());
    page.confirm = true;
    assert!(!page.accepts_choice());
    page.confirm = false;
    page.discovery = Discovery::Help;
    assert!(!page.accepts_choice());
    page.discovery = Discovery::Prompt;
    assert!(page.accepts_choice());
    page.interactive = false;
    assert!(!page.accepts_choice());
}

fn click(page: &mut Page, x: i32, y: i32) {
    page.pointer("down", x, y);
    page.pointer("up", x, y);
}

pub(super) fn wait(page: &mut Page) -> Option<Outcome> {
    let mut canvas = Canvas::new();
    let start = Instant::now();
    while page.job.is_some() {
        if let Some(outcome) = page.frame(&mut canvas) {
            return Some(outcome);
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(8));
    }
    None
}

#[test]
fn folder_or_mix_is_linked_in_place_and_unlink_never_touches_the_source() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("游戏 Data");
    let base = tmp.path().join("saved");
    source(&root, ProfileId::Ra2);
    let mut setup = page(&base);
    setup.choose(&root.join("RA2.MIX"));
    click(&mut setup, 970, 861);
    assert!(matches!(
        wait(&mut setup),
        Some(Outcome::Start(ProfileId::Ra2, _, _))
    ));
    assert_eq!(
        store::saved_in(&base, None),
        Some((ProfileId::Ra2, vec![fs::canonicalize(&root).unwrap()]))
    );
    assert!(store::saved_in(&base, Some("yuri")).is_none());
    let mut storage = page(&base);
    click(&mut storage, 773, 300);
    click(&mut storage, 490, 674);
    storage.key("Escape");
    assert_eq!(store::entries(&base).unwrap().len(), 1);
    click(&mut storage, 490, 674);
    click(&mut storage, 942, 863);
    assert!(store::entries(&base).unwrap().is_empty());
    assert!(root.join("RA2.MIX").is_file());
}

#[test]
fn removing_the_current_import_returns_to_setup_instead_of_reopening_deleted_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("original");
    let base = tmp.path().join("saved");
    source(&root, ProfileId::Ra2);
    let (_, path, _) = store::prepare(
        &base,
        ProfileId::Ra2,
        Request::Import(root.clone()),
        &Progress::default(),
    )
    .unwrap()
    .commit(&base)
    .unwrap();
    let path = path[0].clone();
    let mut storage = page(&base);
    storage.return_roots = vec![path.clone()];
    click(&mut storage, 773, 300);
    click(&mut storage, 490, 674);
    assert!(storage.confirm);
    storage.key("Escape");
    assert!(path.is_dir());
    assert!(!storage.return_roots.is_empty());
    click(&mut storage, 490, 674);
    click(&mut storage, 942, 863);
    assert!(!path.exists());
    assert!(storage.tab == Tab::Local);
    assert!(store::saved_in(&base, None).is_none());
    storage.key("Escape");
    assert!(matches!(
        storage.frame(&mut Canvas::new()),
        Some(Outcome::Quit)
    ));
    assert!(root.join("RA2.MIX").is_file());
}

#[test]
fn imported_yuri_detects_payload_damage_and_safely_removes_only_its_copy() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let root = tmp.path().join("data");
    source(&root, ProfileId::Yuri);
    source(&root, ProfileId::Ra2);
    fs::write(root.join("save.sav"), b"keep").unwrap();
    let mut setup = page(&base);
    click(&mut setup, 924, 402);
    setup.choose(&root);
    click(&mut setup, 1015, 622);
    setup.key("Enter");
    let Some(Outcome::Start(ProfileId::Yuri, path, _)) = wait(&mut setup) else {
        panic!("{:?}", setup.status)
    };
    assert_eq!(store::saved_in(&base, Some("yuri")).unwrap().1, path);
    let path = &path[0];
    assert!(!path.join("save.sav").exists());
    let mut storage = page(&base);
    click(&mut storage, 773, 300);
    click(&mut storage, 202, 664);
    assert!(wait(&mut storage).is_none());
    assert!(matches!(storage.status, Some((_, false))));
    let file = path.join("ra2md.mix");
    let mut broken = fs::read(&file).unwrap();
    *broken.last_mut().unwrap() = 1;
    fs::write(&file, broken).unwrap();
    click(&mut storage, 205, 666);
    assert!(wait(&mut storage).is_none());
    assert!(
        storage
            .status
            .as_ref()
            .unwrap()
            .0
            .contains("Checksum mismatch")
    );
    fs::write(path.join("my.map"), b"keep").unwrap();
    assert!(store::remove(&base, &storage.entries[0]).is_err());
    assert!(file.exists());
    fs::remove_file(path.join("my.map")).unwrap();
    store::remove(&base, &storage.entries[0]).unwrap();
    assert!(!path.exists());
    assert!(root.join("SAVE.SAV").exists() || root.join("save.sav").exists());
    assert!(root.join("RA2MD.MIX").exists());
}

#[test]
fn failed_or_abandoned_install_preserves_last_good_selection() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let root = tmp.path().join("original");
    source(&root, ProfileId::Ra2);
    let run = |req| store::prepare(&base, ProfileId::Ra2, req, &Progress::default());
    run(Request::Link(root.clone()))
        .unwrap()
        .commit(&base)
        .unwrap();
    let before = store::entries(&base).unwrap();
    let pending = run(Request::Import(root.clone())).unwrap();
    let staged = pending.roots[0].clone();
    drop(pending);
    assert!(!staged.exists());
    fs::write(root.join("RA2.MIX"), b"bad").unwrap();
    assert!(run(Request::Import(root.clone())).is_err());
    assert_eq!(store::entries(&base).unwrap(), before);
    assert_eq!(fs::read_dir(base.join("packs")).unwrap().count(), 0);
}

#[test]
fn untrusted_locations_cannot_redirect_deletion() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let root = tmp.path().join("original");
    source(&root, ProfileId::Ra2);
    let prepared = store::prepare(
        &base,
        ProfileId::Ra2,
        Request::Import(root.clone()),
        &Progress::default(),
    )
    .unwrap();
    let (_, path, _) = prepared.commit(&base).unwrap();
    let path = &path[0];
    let entry = store::entries(&base).unwrap().remove(0);
    let receipt = path.parent().unwrap().join("receipt.json");
    fs::write(&receipt, b"{}").unwrap();
    assert!(store::remove(&base, &entry).is_err());
    fs::write(receipt, serde_json::to_vec(&entry).unwrap()).unwrap();
    #[cfg(unix)]
    {
        fs::rename(path, path.with_extension("old")).unwrap();
        std::os::unix::fs::symlink(&root, path).unwrap();
        assert!(store::remove(&base, &entry).is_err());
    }
    assert!(root.join("RA2.MIX").exists());
}

#[test]
fn download_requires_explicit_valid_https_and_offscreen_input_has_no_side_effects() {
    for bad in [
        "http://example.org/x.zip",
        "file:///tmp/x",
        "https://user:pw@example.org/data.zip",
        "https://",
        "https://bad url",
    ] {
        assert!(!store::valid_url(bad));
    }
    assert!(store::valid_url("https://example.org/pack.zip?t=1"));
    let mut p = Page::new(ProfileId::Ra2, &[], false, None);
    click(&mut p, 620, 300);
    p.input("https://example.org/pack.zip");
    p.key("Enter");
    assert!(p.job.is_none());
    p.key("Ctrl+KeyA");
    p.input("hello");
    assert_eq!(p.url, "hello");
    assert!(p.local.is_empty());
    p.pointer("down", 205, 300);
    p.pointer("up", 1010, 300);
    assert!(p.tab == Tab::Web);
    p.key("Tab");
    assert!(p.tab == Tab::Storage);
}

/// Exercise the actual UI worker and mount with a local, player-supplied ZIP.
/// Run locally with RERA21_TEST_ZIP set. Keep data under the temporary test root.
#[test]
#[ignore = "requires a local RA2 ZIP"]
fn player_zip_to_menu_and_offline_reopen() {
    // Match the desktop startup stack when creating a battle in a debug test.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(import_and_reopen)
        .unwrap()
        .join()
        .unwrap();
}

fn open_game_data(game: &mut crate::game::Game, c: &mut Canvas) {
    // The menu accepts clicks only after the entrance animation finishes.
    let start = Instant::now();
    let mut elapsed = Duration::ZERO;
    loop {
        game.set_capture_time(start + elapsed);
        let _ = game.frame(15., c);
        game.presented();
        let state: serde_json::Value = serde_json::from_str(&game.report()).unwrap();
        if state["transitioning"] == false {
            assert_eq!(state["page"], "main");
            break;
        }
        elapsed += Duration::from_millis(15);
        assert!(elapsed < Duration::from_secs(5), "menu never became ready");
    }
    assert!(game.in_shell());
    assert!(game.asset_page.is_none());
    game.pointer("down", 1140, 554, false, false);
    game.pointer("up", 1140, 554, false, false);
}

fn import_and_reopen() {
    let zip = PathBuf::from(std::env::var_os("RERA21_TEST_ZIP").unwrap());
    let tmp = tempdir().unwrap();
    let base = tmp.path();
    let mut setup = page(base);
    setup.choose(&zip);
    assert!(setup.is_zip());
    click(&mut setup, 890, 860);
    let Some(Outcome::Start(profile, path, lib)) = wait(&mut setup) else {
        panic!("{:?}", setup.status)
    };
    assert_eq!(profile, ProfileId::Ra2);
    assert_eq!(store::saved_in(base, None).unwrap().1, path);
    assert!(lib.read("rules.ini").is_ok());
    let mut storage = page(base);
    click(&mut storage, 773, 300);
    click(&mut storage, 205, 663);
    wait(&mut storage);
    assert!(matches!(storage.status, Some((_, false))));
    let mut cfg = crate::config::parse_from(
        vec![
            "--profile=ra2".into(),
            "--assets".into(),
            path[0].display().to_string(),
            "--frames=2".into(),
            "--offscreen".into(),
        ],
        None,
    )
    .unwrap();
    let mut c = Canvas::new();
    let mut game = crate::game::Game::new(cfg.clone()).unwrap();
    open_game_data(&mut game, &mut c);
    assert!(game.asset_page.is_some());
    game.key("Escape");
    let _ = game.frame(0., &mut c);
    assert!(game.asset_page.is_none());
    cfg.direct = true;
    let mut direct = crate::game::Game::new(cfg).unwrap();
    let _ = direct.frame(0., &mut c);
    assert!(!direct.in_shell());
}

#[test]
fn setup_opens_without_mounting_assets_and_rejects_direct_play() {
    let flags = [
        "--manage-assets",
        "--profile=ra2",
        "--offscreen",
        "--frames=2",
    ];
    let cfg = crate::config::parse_from(flags.map(String::from), None).unwrap();
    assert!(cfg.roots.is_empty());
    let mut game = crate::game::Game::new(cfg).unwrap();
    let _ = game.frame(0.0, &mut Canvas::new());
    let page = game.asset_page.as_ref().unwrap();
    assert_eq!(page.profile, ProfileId::Ra2);
    assert!(!page.interactive);
    game.key("Escape");
    let _ = game.frame(0.0, &mut Canvas::new());
    assert!(game.quit);
    let conflict = ["--manage-assets", "--direct"].map(String::from);
    assert!(crate::config::parse_from(conflict, None).is_err());
}

pub(super) fn wait_for_scan(page: &mut Page) {
    let start = Instant::now();
    while matches!(
        page.discovery,
        Discovery::Searching(_) | Discovery::Inspecting(_)
    ) {
        page.poll_scan();
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
}

#[test]
fn first_run_requires_an_explicit_choice_and_allows_manual_setup() {
    let tmp = tempdir().unwrap();
    let mut p = Page::startup(ProfileId::Yuri, true);
    p.base = Some(tmp.path().into());
    assert!(matches!(p.discovery, Discovery::Prompt));
    p.key("Enter");
    p.input("not a path");
    p.pointer("down", 301, 358);
    p.pointer("up", 205, 865);
    assert!(matches!(p.discovery, Discovery::Prompt));
    assert!(p.local.is_empty());
    click(&mut p, 940, 864);
    assert!(!p.discovery.active() && p.job.is_none());
    assert!(p.tab == Tab::Local);
    p.choose(tmp.path());
    click(&mut p, 436, 850);
    assert!(matches!(p.discovery, Discovery::Prompt));
    p.key("Escape");
    assert!(!p.discovery.active());
    assert_eq!(p.local, tmp.path().to_str().unwrap());
    assert!(tmp.path().read_dir().unwrap().next().is_none());

    let mut headless = Page::startup(ProfileId::Ra2, false);
    headless.activate(Action::AskScan);
    assert!(!headless.discovery.active());
}

#[test]
fn cancelled_or_empty_scans_do_not_save_or_replace_a_source() {
    let tmp = tempdir().unwrap();
    let mut p = page(tmp.path());
    p.choose(tmp.path());
    p.activate(Action::AskScan);
    let (tx, rx) = mpsc::channel();
    let (finish, wait) = mpsc::channel();
    p.begin_scan(move |cancel| {
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        tx.send(cancel.cancel.load(Relaxed)).unwrap();
        Vec::new()
    });
    p.key("Escape");
    finish.send(()).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    p.poll_scan();
    assert!(!p.discovery.active() && p.status.is_none());
    p.activate(Action::AskScan);
    p.begin_scan(|_| Vec::new());
    wait_for_scan(&mut p);
    assert!(!p.discovery.active() && p.status.is_some());
    assert_eq!(p.local, tmp.path().to_str().unwrap());
    assert!(tmp.path().read_dir().unwrap().next().is_none());
}

#[test]
fn discovery_saves_only_the_confirmed_directory_after_validation() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("config");
    let ra2 = root.join("a");
    let both = root.join("b");
    source(&ra2, ProfileId::Ra2);
    source(&both, ProfileId::Ra2);
    source(&both, ProfileId::Yuri);
    let mut p = page(&base);
    p.profile = ProfileId::Yuri;
    p.activate(Action::AskScan);
    p.begin_scan(move |flag| scan::search([root], &flag.cancel));
    wait_for_scan(&mut p);
    assert!(matches!(p.discovery, Discovery::Found));
    assert_eq!(p.guide.selected(ProfileId::Yuri).unwrap().path, both);
    assert_eq!(p.guide.selected(ProfileId::Ra2).unwrap().path, both);
    click(&mut p, 301, 358); // Repeated scan click cannot launch a game.
    assert!(p.job.is_none());
    click(&mut p, 988, 352);
    assert_eq!(p.guide.selected(ProfileId::Ra2).unwrap().path, ra2);
    click(&mut p, 988, 352);
    assert_eq!(p.guide.selected(ProfileId::Ra2).unwrap().path, both);
    assert!(!base.exists());
    click(&mut p, 950, 862);
    assert!(
        matches!(wait(&mut p), Some(Outcome::Start(ProfileId::Yuri, ref path, _)) if *path == [both.clone()])
    );
    assert_eq!(
        store::saved_in(&base, None),
        Some((ProfileId::Yuri, vec![both]))
    );
    assert!(!base.join("packs").exists());
}

#[test]
fn setup_repaints_cleanly_after_hover_and_layout_changes() {
    let dir = tempdir().unwrap();
    let mut p = page(dir.path());
    let mut c = Canvas::new();
    c.labels.begin();
    p.draw(&mut c);
    let initial = c.pixels.clone();
    p.pointer("move", 950, 860);
    p.draw(&mut c);
    assert_ne!(c.pixels, initial);
    p.cancel_press();
    p.draw(&mut c);
    assert_eq!(c.pixels, initial);
    p.activate(Action::AskScan);
    p.draw(&mut c);
    assert_ne!(c.pixels, initial);
    p.key("Escape");
    p.draw(&mut c);
    assert_eq!(c.pixels, initial);
    assert!(dir.path().read_dir().unwrap().next().is_none());
}

#[test]
#[ignore = "writes setup previews to RERA21_TEST_OUTPUT"]
fn capture_asset_pages_without_assets() {
    use crate::menu::font::Overlay;
    let dir = tempdir().unwrap();
    let output = PathBuf::from(std::env::var_os("RERA21_TEST_OUTPUT").unwrap());
    let mut c = Canvas::new();
    let mut overlay = Overlay::new(c.w as u32, c.h as u32);
    let mut capture = |p: &mut Page, name: &str| {
        c.labels.begin();
        p.draw(&mut c);
        overlay.update(&c.labels);
        let path = output.join(format!("{name}.png"));
        crate::platform::write_png(&path, &overlay.capture(&c)).unwrap();
    };
    let mut p = page(dir.path());
    p.zh = true;
    p.profile = ProfileId::Yuri;
    p.guide.first_run = true;
    p.open_guide();
    capture(&mut p, "consent");
    p.zh = false;
    p.key("Tab");
    capture(&mut p, "consent-en");
    p.zh = true;
    if !catalog::configured() {
        click(&mut p, 520, 658);
        assert!(matches!(p.discovery, Discovery::Help));
        capture(&mut p, "help");
        p.key("Escape");
    }
    let path =
        PathBuf::from(if cfg!(windows) { r"C:\Games" } else { "/Games" }).join("Red Alert 2");
    let candidate = scan::Candidate {
        path: path.clone(),
        ra2: true,
        yuri: true,
        origin: scan::Origin::Steam,
        managed: None,
    };
    p.begin_scan(move |_| vec![candidate]);
    capture(&mut p, "searching");
    wait_for_scan(&mut p);
    capture(&mut p, "found");
    p.key("Escape");
    p.activate(Action::More);
    capture(&mut p, "local");
    p.activate(Action::Tab(Tab::Web));
    p.input("https://example.org/game.zip");
    p.key("Ctrl+KeyA");
    capture(&mut p, "url");
    p.activate(Action::Tab(Tab::Storage));
    capture(&mut p, "empty");
    p.entries.push(
        serde_json::from_value(serde_json::json!({
            "profile": "yuri", "source": {"Folder":path}, "bytes":314572800,
        }))
        .unwrap(),
    );
    capture(&mut p, "storage");
    p.activate(Action::Remove);
    capture(&mut p, "confirm");
    p.key("Escape");
    p.entries.push(serde_json::from_value(serde_json::json!({
        "profile": "ra2", "source": {"Import":{"slot":"pack-000000000001","crc":[]}}, "bytes":209715200,
    })).unwrap());
    p.activate(Action::Next);
    p.activate(Action::Remove);
    capture(&mut p, "remove");
    p.key("Escape");
    p.activate(Action::Tab(Tab::Local));
    p.zh = false;
    p.error("No game data found in this folder.");
    capture(&mut p, "local-en");
    p.status = None;
    let (_tx, result) = mpsc::channel();
    p.job = Some(Job {
        progress: Arc::default(),
        result,
        intent: Intent::Verify,
    });
    capture(&mut p, "checking");
    let progress = &p.job.as_ref().unwrap().progress;
    progress.downloading.store(true, Relaxed);
    progress.bytes.store(18 * 1048576, Relaxed);
    capture(&mut p, "download");
    assert!(dir.path().read_dir().unwrap().next().is_none());
}

/// Single logical record sufficient for the asset manager and the library.
fn campaign_pack(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![1, 0];
    let len = payload.len() as u32;
    for n in [len, rera21_assets::mix::hash_filename(name), 0, len] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(payload);
    bytes
}

#[test]
fn campaign_import_preserves_registered_content_and_verifies_the_receipt() {
    for zipped in [false, true] {
        let tmp = tempdir().unwrap();
        let base = tmp.path().join("saved");
        let bundle = tmp.path().join("bundle");
        let game = bundle.join("Game");
        let maps = bundle.join("Maps");
        source(&game, ProfileId::Ra2);
        fs::create_dir(&maps).unwrap();
        fs::write(
            game.join("RA2.MIX"),
            campaign_pack(
                "battle.ini",
                b"[Battles]\n1=ALL1\n2=SOV1\n[ALL1]\nScenario=ALLY.map\n[SOV1]\nScenario=RED.map\n",
            ),
        )
        .unwrap();
        fs::write(
            maps.join("MaPs01.MIX"),
            campaign_pack("ALLY.map", b"allied"),
        )
        .unwrap();
        fs::write(game.join("maps01.mix"), b"").unwrap();
        fs::write(maps.join("Red.MAP"), b"soviet").unwrap();
        fs::write(maps.join("unlisted.map"), b"no").unwrap();
        fs::write(maps.join("mapsmd03.mix"), b"no").unwrap();
        fs::write(maps.join("rules.ini"), b"no").unwrap();
        fs::create_dir(bundle.join("mod")).unwrap();
        fs::write(bundle.join("mod/rules.ini"), b"no").unwrap();
        let input = if zipped {
            use std::io::Write;
            let path = tmp.path().join("game.zip");
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for folder in ["Maps", "Game", "mod"] {
                for item in fs::read_dir(bundle.join(folder)).unwrap() {
                    let item = item.unwrap();
                    zip.start_file(
                        format!("bundle/{folder}/{}", item.file_name().to_string_lossy()),
                        zip::write::SimpleFileOptions::default(),
                    )
                    .unwrap();
                    zip.write_all(&fs::read(item.path()).unwrap()).unwrap();
                }
            }
            zip.finish().unwrap();
            path
        } else {
            let linked = store::prepare(
                &base,
                ProfileId::Ra2,
                Request::Link(bundle.clone()),
                &Progress::default(),
            )
            .unwrap();
            assert_eq!(linked.library.read("ally.map").unwrap(), b"allied");
            assert!(!linked.library.has("rules.ini"));
            let only = store::prepare(
                &base,
                ProfileId::Ra2,
                Request::Link(game.clone()),
                &Progress::default(),
            )
            .unwrap();
            assert!(!only.library.has("ally.map"));
            bundle.clone()
        };
        let prepared = store::prepare(
            &base,
            ProfileId::Ra2,
            Request::Import(input),
            &Progress::default(),
        )
        .unwrap();
        let entry = prepared.entry.clone();
        let (_, roots, lib) = prepared.commit(&base).unwrap();
        let path = roots[0].clone();
        assert_eq!(lib.read("ally.map").unwrap(), b"allied");
        assert_eq!(lib.read("red.map").unwrap(), b"soviet");
        assert_eq!(fs::read_dir(&path).unwrap().count(), 5);
        assert!(!lib.has("unlisted.map"));
        assert!(!lib.has("rules.ini"));
        let saved = store::saved_in(&base, Some("ra2")).unwrap().1;
        let reopened = Library::open(&saved, "ra2").unwrap();
        assert_eq!(reopened.read("ally.map").unwrap(), b"allied");
        assert_eq!(reopened.read("red.map").unwrap(), b"soviet");
        let verify = || {
            store::prepare(
                &base,
                ProfileId::Ra2,
                Request::Existing(entry.clone()),
                &Progress::default(),
            )
        };
        assert!(verify().is_ok());
        fs::write(path.join("red.map"), b"broken").unwrap();
        assert!(verify().is_err());
        fs::write(path.join("red.map"), b"soviet").unwrap();
        fs::write(
            path.join("maps01.mix"),
            campaign_pack("ALLY.map", b"broken"),
        )
        .unwrap();
        assert!(verify().is_err());
        fs::write(path.join("extra.map"), b"keep").unwrap();
        assert!(store::remove(&base, &entry).is_err());
        fs::remove_file(path.join("extra.map")).unwrap();
        store::remove(&base, &entry).unwrap();
        assert!(!path.exists());
        assert!(maps.join("Red.MAP").is_file());
    }
}

#[test]
fn campaign_import_only_mounts_the_profiles_optional_map_archives() {
    let tmp = tempdir().unwrap();
    let source_dir = tmp.path().join("source");
    let base = tmp.path().join("store");
    source(&source_dir, ProfileId::Ra2);
    source(&source_dir, ProfileId::Yuri);
    for (archive, mission) in [
        ("maps01.mix", "allied.map"),
        ("maps02.mix", "soviet.map"),
        ("mapsmd03.mix", "expansion.map"),
    ] {
        fs::write(
            source_dir.join(archive),
            campaign_pack(mission, b"scenario"),
        )
        .unwrap();
    }
    for profile in [ProfileId::Ra2, ProfileId::Yuri] {
        let prepared = store::prepare(
            &base,
            profile,
            Request::Import(source_dir.clone()),
            &Progress::default(),
        )
        .unwrap();
        assert_eq!(
            prepared.library.has("allied.map"),
            profile == ProfileId::Ra2
        );
        assert_eq!(
            prepared.library.has("soviet.map"),
            profile == ProfileId::Ra2
        );
        assert_eq!(
            prepared.library.has("expansion.map"),
            profile == ProfileId::Yuri
        );
        assert!(prepared.roots[0].join("language.mix").is_file());
    }
}

#[test]
fn separate_expansion_requires_a_registered_base_and_verifies_both_receipts() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let ra = tmp.path().join("base");
    let md = tmp.path().join("expansion");
    source(&ra, ProfileId::Ra2);
    source(&md, ProfileId::Yuri);
    let prepare = |id, req| store::prepare(&base, id, req, &Progress::default());
    for req in [Request::Link(md.clone()), Request::Import(md.clone())] {
        let err = prepare(ProfileId::Yuri, req).err().unwrap().to_string();
        assert!(
            ProfileId::Ra2
                .required()
                .iter()
                .all(|name| err.contains(name)),
            "{err}"
        );
        assert!(store::entries(&base).unwrap().is_empty());
    }
    let (_, original, _) = prepare(ProfileId::Ra2, Request::Import(ra.clone()))
        .unwrap()
        .commit(&base)
        .unwrap();
    let (_, roots, _) = prepare(ProfileId::Yuri, Request::Import(md.clone()))
        .unwrap()
        .commit(&base)
        .unwrap();
    assert_eq!(&roots[1..], &original);
    assert_eq!(store::saved_in(&base, Some("yuri")).unwrap().1, roots);
    assert_eq!(store::saved_in(&base, Some("ra2")).unwrap().1, original);
    let items = store::entries(&base).unwrap();
    let check = || prepare(ProfileId::Yuri, Request::Existing(items[0].clone()));
    check().unwrap();
    let file = original[0].join("ra2.mix");
    let mut bytes = fs::read(&file).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(file, bytes).unwrap();
    assert!(
        check()
            .err()
            .unwrap()
            .to_string()
            .contains("Checksum mismatch")
    );
    store::remove(&base, &items[1]).unwrap();
    assert!(store::saved_in(&base, Some("yuri")).is_none());
    assert!(roots[0].is_dir());
    prepare(ProfileId::Ra2, Request::Link(ra))
        .unwrap()
        .commit(&base)
        .unwrap();
    assert_eq!(check().unwrap().roots.len(), 2);
    store::remove(&base, &items[0]).unwrap();
    assert!(md.join("RA2MD.MIX").exists());
    assert!(store::saved_in(&base, Some("ra2")).is_some());
}

#[test]
fn both_modes_share_one_source_without_duplicating_its_receipt() {
    for id in [ProfileId::Ra2, ProfileId::Yuri] {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("all");
        let base = tmp.path().join("saved");
        source(&root, ProfileId::Ra2);
        source(&root, ProfileId::Yuri);
        for (file, text) in [("subtitle.txt", "ra2"), ("subtitlemd.txt", "yuri")] {
            let bytes: Vec<_> = format!("\u{feff}{text}")
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            fs::write(root.join(file), bytes).unwrap();
        }
        let req = match id {
            ProfileId::Ra2 => Request::Link(root),
            ProfileId::Yuri => Request::Import(root),
        };
        store::prepare(&base, id, req, &Progress::default())
            .unwrap()
            .commit(&base)
            .unwrap();
        let mut setup = page(&base);
        click(&mut setup, 773, 300);
        for (x, target) in [(670, ProfileId::Yuri), (300, ProfileId::Ra2)] {
            assert!(setup.slot(target).ready);
            click(&mut setup, x, 400);
            click(&mut setup, 980, 860);
            let Some(Outcome::Start(profile, roots, lib)) = wait(&mut setup) else {
                panic!("{:?}", setup.status)
            };
            assert_eq!(profile, target);
            assert_eq!(lib.profile(), target);
            assert_eq!(lib.movie_subtitles(), Some(target.name()));
            assert_eq!(roots.len(), 1);
            assert_eq!(
                store::saved_in(&base, Some(target.name())).unwrap().1,
                roots
            );
            assert_eq!(store::entries(&base).unwrap().len(), 1);
        }
        store::remove(&base, &setup.entries[0]).unwrap();
    }
}

#[test]
fn switching_to_shared_base_preserves_an_explicit_expansion() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let full = tmp.path().join("all");
    let md = tmp.path().join("expansion");
    source(&full, ProfileId::Ra2);
    source(&full, ProfileId::Yuri);
    source(&md, ProfileId::Yuri);
    for path in [&full, &md] {
        store::prepare(
            &base,
            ProfileId::Yuri,
            Request::Link(path.clone()),
            &Progress::default(),
        )
        .unwrap()
        .commit(&base)
        .unwrap();
    }
    let mut setup = page(&base);
    click(&mut setup, 773, 300);
    click(&mut setup, 300, 400);
    click(&mut setup, 980, 860);
    assert!(matches!(
        wait(&mut setup),
        Some(Outcome::Start(ProfileId::Ra2, _, _))
    ));
    assert_eq!(
        store::saved_in(&base, Some("yuri")).unwrap().1,
        [md.canonicalize().unwrap(), full.canonicalize().unwrap()]
    );
}

#[test]
fn first_run_pairs_separate_directories_in_both_orders_and_commits_on_play() {
    use ProfileId::*;
    for (scan_first, requested) in [(true, Yuri), (false, Ra2)] {
        let tmp = tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (ra, md, base) = (
            root.join("game-base"),
            root.join("expansion"),
            root.join("settings"),
        );
        source(&ra, Ra2);
        source(&md, Yuri);
        let mut p = page(&base);
        p.profile = requested;
        p.guide.first_run = true;
        p.open_guide();
        if scan_first {
            p.begin_scan(move |flag| scan::search([root], &flag.cancel));
        } else {
            p.choose(&md);
            wait_for_scan(&mut p);
            assert!(p.guide.selected(Ra2).is_none());
            assert!(!p.buttons().iter().any(|b| matches!(b.id, Action::Play(_))));
            p.choose(&ra.join("RA2.MIX"));
        }
        wait_for_scan(&mut p);
        assert!(matches!(p.discovery, Discovery::Found));
        assert_eq!(p.guide.selected(Ra2).unwrap().path, ra);
        assert_eq!(p.guide.selected(Yuri).unwrap().path, md);
        assert!(!base.exists());
        p.key("Enter");
        assert!(p.job.is_none());
        click(&mut p, 911, 855);
        assert!(matches!(wait(&mut p),Some(Outcome::Start(id,_,_)) if id==requested));
        assert_eq!(
            store::saved_in(&base, Some("yuri")).unwrap().1,
            [md, ra.clone()]
        );
        assert_eq!(store::saved_in(&base, Some("ra2")).unwrap().1, [ra]);
    }
}

#[test]
fn cancelling_a_queued_drop_or_prepared_pair_never_saves_it() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("settings");
    let mut p = page(&base);
    let ra = tmp.path().join("classic");
    let md = tmp.path().join("expansion");
    source(&ra, ProfileId::Ra2);
    source(&md, ProfileId::Yuri);
    p.guide.first_run = true;
    p.open_guide();
    p.choose(&ra);
    p.choose(&md);
    p.key("Escape");
    p.poll_scan();
    assert!(matches!(p.discovery, Discovery::Prompt));
    p.choose(&ra);
    p.choose(&md);
    wait_for_scan(&mut p);
    p.activate(Action::Play(ProfileId::Yuri));
    assert!(p.job.is_some());
    p.key("Escape");
    assert!(p.job.is_none());
    assert!(!base.exists());
    p.key("Escape");
    assert!(matches!(p.discovery, Discovery::Prompt));
    p.activate(Action::More);
    p.activate(Action::Tab(Tab::Mods));
    assert!(p.tab == Tab::Mods);
    p.key("Escape");
    assert!(matches!(p.discovery, Discovery::Prompt));
    assert!(!p.leave);
}

#[test]
fn guide_failed_replacement_preserves_the_previous_choice() {
    let tmp = tempdir().unwrap();
    let mut p = page(&tmp.path().join("config"));
    p.open_guide();
    let game = tmp.path().join("game");
    source(&game, ProfileId::Ra2);
    p.choose(&game);
    wait_for_scan(&mut p);
    p.choose(&tmp.path().join("missing.zip"));
    wait_for_scan(&mut p);
    assert!(matches!(p.status, Some((_, true))));
    assert_eq!(p.guide.selected(ProfileId::Ra2).unwrap().path, game);
    if !catalog::configured() {
        p.activate(Action::GetFiles);
        assert!(matches!(p.discovery, Discovery::Help));
        p.key("Escape");
        assert!(matches!(p.discovery, Discovery::Found));
    }
}

#[test]
#[ignore = "run with tools/test-resource-catalog.py"]
fn loopback_signed_catalog_from_first_run() {
    use crate::menu::font::Overlay;
    assert!(
        catalog::configured(),
        "compile with the fixture environment"
    );
    let dir = tempdir().unwrap();
    let base = dir.path();
    let mut p = page(base);
    let capture = |page: &mut Page, name: &str| {
        if let Some(output) = std::env::var_os("RERA21_TEST_OUTPUT") {
            let mut c = Canvas::new();
            let mut overlay = Overlay::new(c.w as u32, c.h as u32);
            c.labels.begin();
            page.draw(&mut c);
            overlay.update(&c.labels);
            let path = PathBuf::from(output).join(format!("{name}.png"));
            crate::platform::write_png(&path, &overlay.capture(&c)).unwrap();
        }
    };
    p.guide.first_run = true;
    p.zh = true;
    p.open_guide();
    capture(&mut p, "catalog-home");
    click(&mut p, 521, 653);
    wait_for_scan(&mut p);
    assert!(
        matches!(p.discovery, Discovery::Online(_, None)),
        "{:?}",
        p.status
    );
    capture(&mut p, "catalog-pick");
    click(&mut p, 324, 554);
    assert!(matches!(
        p.discovery,
        Discovery::Online(_, Some(ProfileId::Yuri))
    ));
    capture(&mut p, "catalog-confirm");
    p.key("Escape");
    assert!(matches!(p.discovery, Discovery::Online(_, None)));
    assert!(p.job.is_none() && fs::read_dir(base).unwrap().next().is_none());
    click(&mut p, 324, 554);
    click(&mut p, 980, 856);
    assert!(
        matches!(wait(&mut p), Some(Outcome::Start(ProfileId::Yuri, ref paths, _)) if paths.len()==2),
        "{:?}",
        p.status
    );
    assert_eq!(store::entries(base).unwrap().len(), 2);
    assert!(store::saved_in(base, Some("ra2")).is_some());
    assert!(store::saved_in(base, Some("yuri")).is_some());
    assert!(
        !fs::read_to_string(base.join("sources.json"))
            .unwrap()
            .contains("https://")
    );
}

#[test]
#[ignore = "run with tools/test-resource-catalog.py"]
fn loopback_signed_catalog_custom_download() {
    use ProfileId::Ra2;

    fn center(p: &Page, action: Action) -> (i32, i32) {
        let (x, y, w, h) = p.buttons().iter().find(|b| b.id == action).unwrap().rect;
        (x + w / 2, y + h / 2)
    }
    fn press(p: &mut Page, action: Action) {
        let (x, y) = center(p, action);
        click(p, x, y);
    }

    let origin = std::env::var("RERA21_TEST_HTTPS").unwrap();
    let default_url = format!("{origin}/ra2-corrupt.zip");
    let custom_url = format!("{origin}/custom.zip");
    let dir = tempdir().unwrap();
    let base = dir.path().join("settings");
    let mut p = page(&base);
    p.guide.first_run = true;
    p.open_guide();
    press(&mut p, Action::GetFiles);
    wait_for_scan(&mut p);
    press(&mut p, Action::PickDownload(Ra2));
    assert_eq!(p.guide.download_url(Ra2), default_url);
    assert!(
        p.buttons()
            .iter()
            .any(|b| b.id == Action::PasteDownload(Ra2))
    );
    let (x, y) = center(&p, Action::Download);

    press(&mut p, Action::DownloadField(Ra2));
    assert!(p.text_area().is_some());
    p.key("Ctrl+KeyA");
    p.input("http://invalid/");
    p.key("Backspace");
    assert_eq!(p.guide.download_url(Ra2), "http://invalid");
    p.key("Escape");
    assert!(p.text_area().is_none());
    p.input("unfocused");
    assert_eq!(p.guide.download_url(Ra2), "http://invalid");
    click(&mut p, x, y);
    assert!(p.job.is_none() && !base.exists());

    press(&mut p, Action::ResetDownload(Ra2));
    assert_eq!(p.guide.download_url(Ra2), default_url);
    press(&mut p, Action::DownloadField(Ra2));
    p.key("Ctrl+KeyA");
    // Exercise the same text input path as paste without accessing the system clipboard.
    p.input(&custom_url);
    assert_eq!(p.guide.download_url(Ra2), custom_url);
    assert!(p.job.is_none());
    press(&mut p, Action::Download);
    assert!(
        matches!(wait(&mut p), Some(Outcome::Start(Ra2, _, _))),
        "{:?}",
        p.status
    );
    let (_, paths) = store::saved_in(&base, Some("ra2")).unwrap();
    assert!(paths[0].join("maps01.mix").is_file());
    assert_eq!(store::entries(&base).unwrap().len(), 1);
    assert!(
        !fs::read_to_string(base.join("sources.json"))
            .unwrap()
            .contains(&custom_url)
    );
}

#[test]
fn complete_install_wins_and_optional_expansion_can_be_skipped() {
    use ProfileId::*;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("config");
    let both = root.join("c");
    source(&root.join("a"), Yuri);
    source(&root.join("b"), Ra2);
    source(&both, Ra2);
    source(&both, Yuri);
    let mut p = page(&base);
    p.guide.first_run = true;
    p.open_guide();
    p.begin_scan(move |flag| scan::search([root], &flag.cancel));
    wait_for_scan(&mut p);
    assert_eq!(p.guide.selected(Yuri).unwrap().path, both);
    assert_eq!(p.guide.selected(Ra2).unwrap().path, both);
    fs::remove_file(both.join("LANGMD.MIX")).unwrap();
    click(&mut p, 980, 530);
    assert!(p.guide.selected(Yuri).is_none());
    click(&mut p, 950, 862);
    assert!(matches!(wait(&mut p), Some(Outcome::Start(Ra2, _, _))));
    assert!(store::saved_in(&base, Some("yuri")).is_none());
}

#[test]
fn back_from_advanced_returns_home_then_exits() {
    let tmp = tempdir().unwrap();
    let mut p = page(tmp.path());
    p.guide.first_run = true;
    p.open_guide();
    p.activate(Action::More);
    p.key("Escape");
    assert!(matches!(p.discovery, Discovery::Prompt) && !p.leave);
    p.key("Escape");
    assert!(p.leave);
}

fn import_movie_pair(base: &Path, input: &Path) -> [Library; 2] {
    let req = Request::Import(input.to_owned());
    store::prepare_pair(
        base,
        ProfileId::Yuri,
        req.clone(),
        req,
        &Progress::default(),
    )
    .unwrap()
    .commit(base)
    .unwrap();
    let classic = store::saved_in(base, Some("ra2")).unwrap().1;
    let expansion = store::saved_in(base, Some("yuri")).unwrap().1;
    assert_eq!(classic.len(), 1);
    assert_eq!(&expansion[1..], &classic);
    for name in ["movies01.mix", "movies02.mix", "movmd03.mix"] {
        assert_eq!(
            classic[0].join(name).is_file(),
            name != "movmd03.mix",
            "{name}"
        );
        assert_eq!(
            expansion[0].join(name).is_file(),
            name == "movmd03.mix",
            "{name}"
        );
    }
    [
        Library::open(&classic, "ra2").unwrap(),
        Library::open(&expansion, "yuri").unwrap(),
    ]
}

#[test]
fn paired_import_separates_movie_discs_and_verifies_their_checksums() {
    use std::io::Write;

    let tmp = tempdir().unwrap();
    let game = tmp.path().join("Game");
    source(&game, ProfileId::Ra2);
    source(&game, ProfileId::Yuri);
    let film = "a01_f00e.bik";
    fs::write(game.join("Movies01.MIX"), campaign_pack(film, b"base")).unwrap();
    fs::write(
        game.join("movies02.mix"),
        campaign_pack("s01_f00e.bik", b"soviet"),
    )
    .unwrap();
    fs::write(game.join("movmd03.mix"), campaign_pack(film, b"expansion")).unwrap();
    let table = |text: &str| {
        format!("\u{feff}{text}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    fs::write(
        game.join("LANGMD.MIX"),
        campaign_pack("subtitle.txt", &table("classic")),
    )
    .unwrap();
    fs::write(game.join("SubtitleMD.txt"), table("expansion")).unwrap();

    let archive = tmp.path().join("game.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
    for item in fs::read_dir(&game).unwrap() {
        let item = item.unwrap();
        zip.start_file(
            format!("Game/{}", item.file_name().to_string_lossy()),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(&fs::read(item.path()).unwrap()).unwrap();
    }
    zip.finish().unwrap();

    for input in [game, archive] {
        let saved = tempdir().unwrap();
        let base = saved.path();
        let [ra2, yuri] = import_movie_pair(base, &input);
        assert_eq!(ra2.read(film).unwrap(), b"base");
        assert_eq!(yuri.read(film).unwrap(), b"expansion");
        assert_eq!(ra2.movie_subtitles(), Some("classic"));
        assert_eq!(yuri.movie_subtitles(), Some("expansion"));
        assert!(!ra2.has("subtitlemd.txt"));
        assert_eq!(ra2.read("s01_f00e.bik").unwrap(), b"soviet");
        assert_eq!(yuri.read("s01_f00e.bik").unwrap(), b"soviet");
        drop((ra2, yuri));

        let entries = store::entries(base).unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries {
            let verify = || {
                store::prepare(
                    base,
                    entry.profile,
                    Request::Existing(entry.clone()),
                    &Progress::default(),
                )
            };
            verify().unwrap();
            let name = match entry.profile {
                ProfileId::Ra2 => "movies01.mix",
                ProfileId::Yuri => "movmd03.mix",
            };
            let path = entry.path(base).unwrap().join(name);
            let mut bytes = fs::read(&path).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                verify().err().unwrap().to_string(),
                format!("Checksum mismatch: {name}")
            );
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(path, bytes).unwrap();
        }
    }
}

#[test]
#[ignore = "requires RERA21_ASSETS pointing to a combined install with all three movie discs"]
fn paired_copy_decodes_each_profiles_first_campaign_movie() {
    let input = PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
    let saved = tempdir().unwrap();
    let [ra2, yuri] = import_movie_pair(saved.path(), &input).map(|lib| {
        let direct = Library::open(std::slice::from_ref(&input), lib.profile().name()).unwrap();
        assert_eq!(lib.movie_subtitles(), direct.movie_subtitles());
        let region = lib.movie_region("a01_f00e.bik").unwrap();
        let mut movie =
            rera21_media::movie::open(region.open().unwrap(), region.len, true).unwrap();
        let frame = movie.next_frame().unwrap().unwrap();
        assert_eq!(frame.index, 0);
        let mut rgba = vec![0; frame.info.width * frame.info.height * 4];
        frame.rgba(&mut rgba).unwrap();
        (region.len, frame.info.width, frame.info.height)
    });
    assert_ne!(ra2, yuri);
}
