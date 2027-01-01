use super::super::tests::source;
use super::*;

#[test]
fn detects_whole_installations_in_order_without_combining_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let game = root.join("中文/game");
    let base = root.join("base");
    source(&game, ProfileId::Ra2);
    source(&game, ProfileId::Yuri);
    source(&base, ProfileId::Ra2);
    source(&root.join("expansion"), ProfileId::Yuri);
    source(&root.join("broken"), ProfileId::Ra2);
    fs::write(root.join("broken/RA2.MIX"), b"invalid").unwrap();
    let found = search(
        [root.clone(), base.clone(), root.clone()],
        &AtomicBool::new(false),
    );
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].path, base);
    assert!(found[0].ra2 && !found[0].yuri);
    assert_eq!(found[1].path, root.join("expansion"));
    assert!(!found[1].ra2 && found[1].yuri);
    assert_eq!(found[2].path, game);
    assert!(found[2].ra2 && found[2].yuri);
    assert!(search([root], &AtomicBool::new(true)).is_empty());
}

#[test]
fn a_root_never_steps_back_to_a_parent_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["Games", "Other", "..Games.."] {
        fs::create_dir(root.join(name)).unwrap();
        assert!(allowed_root(&root.join(name)), "{name}");
    }
    let mut text = root.join("Games").into_os_string();
    text.push("/../Other");
    assert!(!allowed_root(Path::new(&text)));
}

#[test]
fn games_libraries_check_renamed_installations_but_skip_unrelated_subtrees() {
    let tmp = tempfile::tempdir().unwrap();
    let games = tmp.path().canonicalize().unwrap().join("Games");
    source(&games.join("Other/inner"), ProfileId::Ra2);
    let renamed = games.join("custom");
    let game = games.join("RA2/game");
    source(&renamed, ProfileId::Ra2);
    source(&game, ProfileId::Ra2);
    let found = search([games], &AtomicBool::new(false));
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].path, renamed);
    assert_eq!(found[1].path, game);
}

#[test]
fn skips_unrelated_games_managed_copies_and_deep_or_hidden_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["common/Other", "pack/data", "a/b/c/d", ".hidden"] {
        source(&root.join(name), ProfileId::Ra2);
    }
    fs::write(root.join("pack/receipt.json"), b"{}").unwrap();
    let game = root.join("common/Command and Conquer Red Alert II");
    source(&game, ProfileId::Ra2);
    let found = search([root], &AtomicBool::new(false));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, game);
}

#[cfg(unix)]
#[test]
fn does_not_follow_directory_links_including_root_ancestors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    source(&root.join("outside/game"), ProfileId::Ra2);
    let games = root.join("games");
    fs::create_dir(&games).unwrap();
    let link = games.join("alias");
    std::os::unix::fs::symlink(root.join("outside"), &link).unwrap();
    assert!(search([games, link.join("game"), link], &AtomicBool::new(false)).is_empty());
}

fn record(base: &Path, request: store::Request) -> PathBuf {
    store::prepare(base, ProfileId::Ra2, request, &store::Progress::default())
        .unwrap()
        .commit(base)
        .unwrap()
        .1
        .remove(0)
}

#[test]
fn ranks_sources_deduplicates_and_revalidates_stale_records() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let base = home.join("config");
    let recent = home.join("Desktop/saved");
    let stale = home.join("old");
    let steam = home.join("Steam");
    let game = steam.join("steamapps/common/RA2");
    let settings = home.join("Settings");
    let library = home.join("EA");
    let ea = library.join("Renamed");
    let common = home.join("Westwood/RA2");
    let index = home.join("Elsewhere/Deep");
    let unpacked = home.join("Downloads/压缩包/我的游戏/data");
    for path in [
        &recent,
        &stale,
        &game,
        &ea,
        &common,
        &index,
        &unpacked,
        &index.join("child"),
    ] {
        source(path, ProfileId::Ra2);
    }
    record(&base, store::Request::Link(recent.clone()));
    record(&base, store::Request::Link(stale.clone()));
    fs::remove_file(stale.join("RA2.MIX")).unwrap();
    fs::create_dir_all(&settings).unwrap();
    fs::write(
        settings.join("user_1.ini"),
        format!(
            "user.downloadinplacedir={}",
            library.to_str().unwrap().trim_start_matches(r"\\?\")
        ),
    )
    .unwrap();
    let mut locations = Locations::for_home(Some(home));
    locations.steam.push(steam);
    locations.ea.push(settings);
    locations.common.push(game.clone());
    let progress = Progress::default();
    let mut search = Search::new(&progress);
    search.history(Some(&base));
    search.libraries(&mut locations);
    search.walk([common, index, game, stale], Origin::Index, 0);
    search.personal(locations.personal);
    let found = search.finish();
    assert_eq!(
        found.iter().map(|item| item.origin).collect::<Vec<_>>(),
        [
            Origin::History,
            Origin::Steam,
            Origin::Ea,
            Origin::Common,
            Origin::Index,
            Origin::Personal
        ]
    );
    assert_eq!(found[0].path, recent);
    assert_eq!(found[5].path, unpacked);
    assert_eq!(progress.hits.load(Relaxed), found.len());
    assert_eq!(store::entries(&base).unwrap().len(), 2);
}

#[test]
fn managed_history_keeps_its_receipt_and_is_never_relinked() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let base = home.join("storage");
    let orig = home.join("game");
    source(&orig, ProfileId::Ra2);
    let path = record(&base, store::Request::Import(orig));
    let scan = || {
        let progress = Progress::default();
        let mut search = Search::new(&progress);
        search.history(Some(&base));
        search.walk([path.clone()], Origin::Index, 0);
        search.finish()
    };
    let found = scan();
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].managed.as_ref(),
        store::entries(&base).unwrap().first()
    );
    fs::write(path.parent().unwrap().join("receipt.json"), b"{}").unwrap();
    assert!(scan().is_empty());
}

#[test]
fn exhausting_desktop_does_not_hide_other_personal_locations() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    for i in 0..=MAX_DIRS {
        fs::create_dir_all(home.join("Desktop").join(i.to_string())).unwrap();
    }
    for dir in ["Downloads", "Documents", "解压目录"] {
        source(&home.join(dir).join("custom"), ProfileId::Ra2);
    }
    let progress = Progress::default();
    let mut search = Search::new(&progress);
    search.personal(Locations::for_home(Some(home)).personal);
    assert_eq!(search.finish().len(), 3);
    assert!(progress.partial.load(Relaxed));
}

#[test]
fn split_package_preserves_the_authorized_boundary_on_scan_and_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().canonicalize().unwrap().join("bundle");
    let game = parent.join("GAME");
    source(&game, ProfileId::Ra2);
    fs::create_dir(parent.join("MAPS")).unwrap();
    let cancel = AtomicBool::new(false);
    let hits = search([parent.clone()], &cancel);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, parent);
    assert_eq!(search([game.clone()], &cancel)[0].path, game);
    let base = tmp.path().join("saved");
    record(&base, store::Request::Link(parent.clone()));
    let progress = Progress::default();
    let mut scan = Search::new(&progress);
    scan.history(Some(&base));
    scan.walk([game], Origin::Common, MAX_DEPTH);
    let hits = scan.finish();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, parent);
}

#[test]
fn finds_a_separate_expansion_before_and_after_registering_a_base() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let base = root.join("config");
    let ra = root.join("base");
    let md = root.join("expansion");
    source(&ra, ProfileId::Ra2);
    source(&md, ProfileId::Yuri);
    let scan = || {
        let progress = Progress::default();
        let mut search = Search::new(&progress);
        search.history(Some(&base));
        search.walk([md.clone()], Origin::Index, 0);
        search.finish()
    };
    let only = scan();
    assert_eq!(only.len(), 1);
    assert!(!only[0].ra2 && only[0].yuri);
    record(&base, store::Request::Link(ra.clone()));
    let hits = scan();
    assert_eq!(hits.len(), 2);
    assert!(hits[1].yuri && !hits[1].ra2);
    fs::remove_file(ra.join("RA2.MIX")).unwrap();
    let only = scan();
    assert_eq!(only.len(), 1);
    assert!(!only[0].ra2 && only[0].yuri);
}
