use super::*;
use crate::{asset_setup::tests::source, canvas::Canvas};
use std::{
    fs,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn manager(base: &Path, roots: &[PathBuf]) -> Page {
    let mut page = Page::new(ProfileId::Ra2, roots, true, None);
    page.base = Some(base.to_owned());
    page.entries.clear();
    click(&mut page, 1038, 300);
    assert!(page.tab == Tab::Mods);
    page
}

fn click(page: &mut Page, x: i32, y: i32) {
    page.pointer("down", x, y);
    page.pointer("up", x, y);
}

fn finish(page: &mut Page) -> Option<Outcome> {
    let start = Instant::now();
    loop {
        let outcome = page.poll_mods();
        if !page.mods.busy() {
            return outcome;
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn review(page: &Page) -> &Entry {
    let Panel::Review(r) = &page.mods.panel else {
        panic!("No preview: {:?}", page.status)
    };
    &r.package.entry
}

#[test]
fn drop_review_cancel_edit_install_switch_and_restore() {
    let temp = tempdir().unwrap();
    let base = temp.path().join("settings");
    let game = temp.path().join("game");
    source(&game, ProfileId::Ra2);
    fs::write(game.join("rules.ini"), b"[Unit]\nCost=1").unwrap();
    let first = temp.path().join("A");
    fs::create_dir(&first).unwrap();
    fs::write(first.join("rules.ini"), b"[Unit]\nCost=2").unwrap();
    let mut p = manager(&base, std::slice::from_ref(&game));
    p.choose(&first);
    finish(&mut p);
    assert!(!review(&p).managed());
    click(&mut p, 483, 342);
    p.input("Trial");
    p.key("Tab");
    p.input("1.2");
    p.key("Enter");
    click(&mut p, 953, 528);
    finish(&mut p);
    assert!(review(&p).managed());
    assert_eq!(review(&p).name, "Trial");
    assert_eq!(review(&p).version, "1.2");
    let staged = review(&p).path(&base).unwrap();
    p.key("Escape");
    assert!(!staged.exists());
    assert!(mods::entries(&base).unwrap().is_empty());
    p.choose(&first);
    finish(&mut p);
    click(&mut p, 632, 866);
    finish(&mut p);
    assert_eq!(mods::entries(&base).unwrap().len(), 1);
    let rules = temp.path().join("rules.ini");
    let art = temp.path().join("art.ini");
    fs::write(&rules, b"[Unit]\nCost=3").unwrap();
    fs::write(&art, b"[Unit]\nImage=Changed").unwrap();
    p.choose(&art);
    p.choose(&rules);
    finish(&mut p);
    assert!(review(&p).managed());
    assert_eq!(review(&p).files, 2);
    click(&mut p, 987, 866);
    let Some(Outcome::PlayMod(ProfileId::Ra2, _, Some(entry), lib)) = finish(&mut p) else {
        panic!("{:?}", p.status)
    };
    assert_eq!(lib.read("rules.ini").unwrap(), b"[Unit]\nCost=3");
    assert_eq!(lib.read("art.ini").unwrap(), b"[Unit]\nImage=Changed");
    let managed = entry.path(&base).unwrap();
    drop(lib);
    let mut p = manager(&base, std::slice::from_ref(&game));
    assert_eq!(p.mods.entries.len(), 2);
    click(&mut p, 317, 530);
    click(&mut p, 987, 866);
    let Some(Outcome::PlayMod(_, _, Some(e), lib)) = finish(&mut p) else {
        panic!("{:?}", p.status)
    };
    assert!(!e.managed());
    assert_eq!(lib.read("rules.ini").unwrap(), b"[Unit]\nCost=2");
    assert!(!lib.has("art.ini"));
    drop(lib);
    p.choose(&first);
    finish(&mut p);
    click(&mut p, 987, 866);
    assert_eq!(p.mods.entries.len(), 2);
    assert_eq!(p.mods.selected, 1);
    click(&mut p, 676, 866);
    let Some(Outcome::PlayMod(_, _, None, lib)) = finish(&mut p) else {
        panic!("{:?}", p.status)
    };
    assert_eq!(lib.read("rules.ini").unwrap(), b"[Unit]\nCost=1");
    assert!(!lib.has("art.ini"));
    for count in [2, 1] {
        click(&mut p, 1015, 686);
        p.key("Escape");
        assert_eq!(p.mods.entries.len(), count);
        click(&mut p, 1015, 686);
        click(&mut p, 987, 866);
        finish(&mut p);
        assert_eq!(p.mods.entries.len(), count - 1);
    }
    assert!(!managed.exists());
    assert!(rules.is_file() && art.is_file());
    assert!(first.join("rules.ini").is_file());
    assert_eq!(fs::read(game.join("rules.ini")).unwrap(), b"[Unit]\nCost=1");
}

#[test]
fn extension_notices_and_mount_failures_leave_setup_usable() {
    let temp = tempdir().unwrap();
    let base = temp.path().join("settings");
    let game = temp.path().join("game");
    source(&game, ProfileId::Ra2);
    let folder = temp.path().join("Sample");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("rulesmd.ini"), b"[Phobos]\nEnabled=yes").unwrap();
    fs::write(folder.join("Ares.dll"), b"marker only").unwrap();
    let mut p = manager(&base, std::slice::from_ref(&game));
    p.zh = true;
    p.choose(&folder);
    finish(&mut p);
    assert_eq!(review(&p).profile, ProfileId::Yuri);
    assert!(p.diagnostics(review(&p)).contains("正在火速适配中"));
    assert_eq!(p.compatibility(review(&p)).0, "缺少依赖");
    assert!(
        !p.buttons()
            .iter()
            .any(|b| b.id == Action::Mod(Command::InstallPlay))
    );
    click(&mut p, 493, 439);
    assert_eq!(p.compatibility(review(&p)).0, "部分兼容");
    p.draw(&mut Canvas::new());
    click(&mut p, 632, 866);
    finish(&mut p);
    fs::rename(&folder, temp.path().join("moved")).unwrap();
    click(&mut p, 987, 866);
    assert!(finish(&mut p).is_none());
    assert!(matches!(p.status, Some((_, true))));
    assert_eq!(p.mods.entries.len(), 1);
    assert_eq!(p.compatibility(p.mods.selection().unwrap()).0, "加载失败");
    click(&mut p, 676, 866);
    assert!(matches!(
        finish(&mut p),
        Some(Outcome::PlayMod(_, _, None, _))
    ));
}

#[test]
fn modal_actions_require_explicit_input_and_offscreen_drops_are_inert() {
    let temp = tempdir().unwrap();
    let mut p = manager(temp.path(), &[]);
    p.interactive = false;
    p.choose(temp.path());
    assert!(p.mods.drops.is_empty());
    p.key("Enter");
    assert!(matches!(p.mods.panel, Panel::Import));
    p.key("Escape");
    assert!(!p.mods.modal());
    let (sender, result) = mpsc::channel();
    let progress = Arc::<Progress>::default();
    p.mods.worker = Some(Worker {
        stage: Stage::Import,
        progress: progress.clone(),
        result,
    });
    p.key("Escape");
    assert!(progress.cancel.load(Relaxed));
    assert!(sender.send(Err("Cancelled".into())).is_err());
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

#[test]
fn changes_after_preview_and_cancelled_install_never_publish() {
    let temp = tempdir().unwrap();
    let base = temp.path().join("settings");
    let folder = temp.path().join("Sample");
    fs::create_dir(&folder).unwrap();
    let rules = folder.join("rules.ini");
    fs::write(&rules, b"[Unit]\nCost=1").unwrap();
    let mut p = manager(&base, &[]);
    p.choose(&folder);
    finish(&mut p);
    assert!(!review(&p).managed());
    fs::write(&rules, b"[Unit]\nCost=2").unwrap();
    click(&mut p, 632, 866);
    finish(&mut p);
    assert!(matches!(p.status, Some((_, true))));
    assert!(mods::entries(&base).unwrap().is_empty());

    p.choose(&rules);
    finish(&mut p);
    assert!(review(&p).managed());
    click(&mut p, 632, 866);
    assert!(p.mods.busy());
    p.key("Escape");
    assert!(finish(&mut p).is_none());
    assert!(mods::entries(&base).unwrap().is_empty());
    assert!(rules.is_file());
}

#[test]
fn mod_dependencies_use_the_selected_game_and_its_paired_archives() {
    use crate::asset_setup::store;
    let temp = tempdir().unwrap();
    let base = temp.path().join("settings");
    let ra = temp.path().join("base");
    let md = temp.path().join("expansion");
    let folder = temp.path().join("mod");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("rulesmd.ini"), b"[Unit]\nCost=2").unwrap();
    for (id, path) in [(ProfileId::Ra2, &ra), (ProfileId::Yuri, &md)] {
        source(path, id);
        store::prepare(
            &base,
            id,
            store::Request::Link(path.clone()),
            &store::Progress::default(),
        )
        .unwrap()
        .commit(&base)
        .unwrap();
    }
    let ra = ra.canonicalize().unwrap();
    let md = md.canonicalize().unwrap();
    let mut page = manager(&base, std::slice::from_ref(&ra));
    page.entries = store::entries(&base).unwrap();
    page.show_mods();
    page.choose(&folder);
    finish(&mut page);
    assert!(page.slot(ProfileId::Yuri).ready);
    assert_eq!(review(&page).profile, ProfileId::Yuri);
    click(&mut page, 987, 866);
    let Some(Outcome::PlayMod(ProfileId::Yuri, roots, Some(_), lib)) = finish(&mut page) else {
        panic!("{:?}", page.status);
    };
    assert_eq!(lib.read("rulesmd.ini").unwrap(), b"[Unit]\nCost=2");
    assert_eq!(roots, [md, ra.clone()]);
    drop(lib);
    let mut page = Page::new(ProfileId::Yuri, &roots, true, None);
    page.base = Some(base.clone());
    page.entries = store::entries(&base).unwrap();
    page.show_mods();
    assert_eq!(page.mod_roots(ProfileId::Ra2), [ra]);
    page.activate(Action::Tab(Tab::Storage));
    click(&mut page, 300, 400);
    click(&mut page, 490, 674);
    click(&mut page, 942, 863);
    assert!(page.return_roots.is_empty());
    page.show_mods();
    assert!(!page.slot(ProfileId::Yuri).ready);
    assert!(page.mod_roots(ProfileId::Yuri).is_empty());
}
