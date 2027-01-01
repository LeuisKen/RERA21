use super::*;
use crate::{config, game::Game, menu::font::Overlay, mod_session};

fn press(game: &mut Game, x: i32, y: i32) {
    for action in ["down", "up"] {
        game.pointer(action, x, y, false, false);
    }
}

fn link(game: &mut Game, profile: ProfileId, folder: &Path) {
    press(game, 200, 300);
    press(game, if profile == ProfileId::Ra2 { 500 } else { 924 }, 400);
    game.dropped_file(folder);
    let page = game.asset_page.as_ref().unwrap();
    assert!(page.tab == Tab::Local && !page.copy);
    assert_eq!(page.profile, profile);
    assert_eq!(Path::new(&page.local), folder);
    press(game, 700, 860);
}

fn select(game: &mut Game, profile: ProfileId) {
    press(game, if profile == ProfileId::Ra2 { 300 } else { 670 }, 400);
    let page = game.asset_page.as_ref().unwrap();
    assert!(page.tab == Tab::Storage);
    assert_eq!(page.profile, profile);
    assert!(page.slot(ProfileId::Ra2).ready && page.slot(ProfileId::Yuri).ready);
    assert_eq!(page.entries[page.index].profile, profile);
}

fn check_menu(game: &Game, profile: ProfileId) {
    assert!(game.in_shell() && game.asset_page.is_none() && !game.quit);
    let report: serde_json::Value = serde_json::from_str(&game.report()).unwrap();
    assert_eq!(report["page"], "main");
    assert_eq!(
        report["map"],
        config::default_map_for_profile(profile.name())
    );
    let last = mod_session::last().unwrap();
    assert_eq!(last.profile, profile);
    assert!(last.digest.is_none());
}

fn restart(profile: ProfileId, roots: &[PathBuf]) -> Game {
    // Resolve the normal startup choice before disabling the window and audio.
    let mut cfg = config::parse_from([], None).unwrap();
    assert_eq!(cfg.profile, profile.name());
    assert_eq!(cfg.roots, roots);
    cfg.offscreen = true;
    cfg.frames = Some(2);
    Game::new(cfg).unwrap()
}

fn manage(game: &mut Game, profile: ProfileId, roots: &[PathBuf]) {
    open_game_data(game, &mut Canvas::new());
    let page = game.asset_page.as_mut().unwrap();
    assert_eq!(page.profile, profile);
    assert_eq!(page.return_roots, roots);
    assert!(page.tab == Tab::Storage);
    page.interactive = true;
}

/// Supply separate ra2/ and yuri/ folders in RERA21_TEST_OUTPUT and an empty
/// RERA21_CONFIG_DIR. The game links both folders in place for this test.
#[test]
#[ignore = "requires separate local RA2 and Yuri archives and isolated settings"]
fn switch_installed_games_offscreen() {
    let output = PathBuf::from(std::env::var_os("RERA21_TEST_OUTPUT").unwrap());
    let ra2 = output.join("ra2").canonicalize().unwrap();
    let yuri = output.join("yuri").canonicalize().unwrap();
    let base = store::location().expect("set RERA21_CONFIG_DIR");
    assert!(
        base.is_absolute() && (!base.exists() || fs::read_dir(&base).unwrap().next().is_none())
    );
    let flags = ["--manage-assets", "--offscreen", "--frames=2"];
    let mut game = Game::new(config::parse_from(flags.map(String::from), None).unwrap()).unwrap();
    game.asset_page.as_mut().unwrap().interactive = true;
    let mut capture = capture_frames(&output, "switch");

    link(&mut game, ProfileId::Yuri, &yuri);
    capture(&mut game, "01-missing-base");
    let page = game.asset_page.as_ref().unwrap();
    let Some((message, true)) = &page.status else {
        panic!("Expected missing base game, got {:?}", page.status);
    };
    for &name in ProfileId::Ra2.required() {
        assert!(message.contains(name), "{message}");
    }
    assert!(store::entries(&base).unwrap().is_empty());
    assert!(mod_session::last().is_none());

    link(&mut game, ProfileId::Ra2, &ra2);
    capture(&mut game, "02-ra2-linked");
    let page = game.asset_page.as_ref().unwrap();
    assert!(page.tab == Tab::Storage && page.slot(ProfileId::Ra2).ready);
    assert!(!page.slot(ProfileId::Yuri).ready);
    let entries = store::entries(&base).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].profile, ProfileId::Ra2);
    assert_eq!(entries[0].path(&base).unwrap(), ra2);

    link(&mut game, ProfileId::Yuri, &yuri);
    capture(&mut game, "03-yuri-linked");
    assert!(mod_session::last().is_none());
    let entries = store::entries(&base).unwrap();
    assert_eq!(entries.len(), 2);
    for (profile, root) in [(ProfileId::Ra2, &ra2), (ProfileId::Yuri, &yuri)] {
        let entry = entries.iter().find(|e| e.profile == profile).unwrap();
        assert!(!entry.managed());
        assert_eq!(&entry.path(&base).unwrap(), root);
    }
    press(&mut game, 773, 300);
    select(&mut game, ProfileId::Ra2);
    capture(&mut game, "04-select-ra2");
    select(&mut game, ProfileId::Yuri);
    capture(&mut game, "05-select-yuri");
    press(&mut game, 980, 860);
    capture(&mut game, "06-yuri-menu");
    check_menu(&game, ProfileId::Yuri);

    let paired = [yuri, ra2.clone()];
    manage(&mut game, ProfileId::Yuri, &paired);
    capture(&mut game, "07-manage-yuri");
    {
        let mut reopened = restart(ProfileId::Yuri, &paired);
        capture(&mut reopened, "08-yuri-reopened");
        check_menu(&reopened, ProfileId::Yuri);
    }
    select(&mut game, ProfileId::Ra2);
    capture(&mut game, "09-switch-to-ra2");
    press(&mut game, 980, 860);
    capture(&mut game, "10-ra2-menu");
    check_menu(&game, ProfileId::Ra2);

    let classic = [ra2];
    manage(&mut game, ProfileId::Ra2, &classic);
    capture(&mut game, "11-manage-ra2");
    drop(game);
    let mut game = restart(ProfileId::Ra2, &classic);
    capture(&mut game, "12-ra2-reopened");
    check_menu(&game, ProfileId::Ra2);
    assert_eq!(store::entries(&base).unwrap().len(), 2);
}

fn capture_frames<'a>(output: &'a Path, prefix: &'a str) -> impl FnMut(&mut Game, &str) + 'a {
    let mut canvas = Canvas::new();
    let mut overlay = Overlay::new(canvas.w as u32, canvas.h as u32);
    move |game: &mut Game, name: &str| {
        let start = Instant::now();
        while game.asset_page.as_ref().is_some_and(|p| {
            p.job.is_some()
                || matches!(
                    p.discovery,
                    Discovery::Searching(_) | Discovery::Inspecting(_)
                )
        }) {
            assert!(start.elapsed() < Duration::from_secs(30), "{name}");
            canvas.labels.begin();
            let _ = game.frame(0., &mut canvas);
            std::thread::sleep(Duration::from_millis(8));
        }
        // The frame that consumes a completed job may have replaced the menu.
        canvas.labels.begin();
        let _ = game.frame(0., &mut canvas);
        overlay.update(&canvas.labels);
        let path = output.join(format!("{prefix}-{name}.png"));
        crate::platform::write_png(&path, &overlay.capture(&canvas)).unwrap();
    }
}

/// Exercise first-run drop, confirmation, both game menus and the existing MOD tab.
#[test]
#[ignore = "requires separate local RA2 and Yuri archives and isolated settings"]
fn guided_launch_offscreen() {
    let output = PathBuf::from(std::env::var_os("RERA21_TEST_OUTPUT").unwrap());
    let ra2 = output.join("ra2").canonicalize().unwrap();
    let yuri = output.join("yuri").canonicalize().unwrap();
    let base = store::location().expect("set RERA21_CONFIG_DIR");
    assert!(base.is_absolute() && !base.exists());
    let flags = ["--manage-assets", "--offscreen", "--frames=2"];
    let mut game = Game::new(config::parse_from(flags.map(String::from), None).unwrap()).unwrap();
    let mut first = Page::startup(ProfileId::Yuri, true);
    first.zh = true;
    assert!(matches!(first.discovery, Discovery::Prompt));
    game.asset_page = Some(Box::new(first));
    let mut capture = capture_frames(&output, "guide");
    capture(&mut game, "01-first");
    press(&mut game, 973, 860);
    press(&mut game, 1032, 300);
    assert!(game.asset_page.as_ref().unwrap().tab == Tab::Mods);
    capture(&mut game, "02-mods");
    press(&mut game, 193, 860);
    assert!(matches!(
        game.asset_page.as_ref().unwrap().discovery,
        Discovery::Prompt
    ));
    game.dropped_file(&yuri);
    capture(&mut game, "03-missing-base");
    let p = game.asset_page.as_ref().unwrap();
    assert!(
        p.guide.selected(ProfileId::Yuri).is_some() && p.guide.selected(ProfileId::Ra2).is_none()
    );
    game.dropped_file(&ra2);
    capture(&mut game, "04-pair");
    assert!(store::entries(&base).unwrap().is_empty());
    press(&mut game, 938, 860);
    capture(&mut game, "05-yuri");
    check_menu(&game, ProfileId::Yuri);
    let roots = [yuri, ra2.clone()];
    manage(&mut game, ProfileId::Yuri, &roots);
    capture(&mut game, "06-manager");
    select(&mut game, ProfileId::Ra2);
    press(&mut game, 980, 860);
    capture(&mut game, "07-classic");
    check_menu(&game, ProfileId::Ra2);
    drop(game);
    let classic = restart(ProfileId::Ra2, &[ra2]);
    check_menu(&classic, ProfileId::Ra2);
}
