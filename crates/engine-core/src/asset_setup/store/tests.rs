use super::*;
use crate::asset_setup::tests::source;
use std::io::Write;
use tempfile::tempdir;
use zip::{ZipWriter, write::SimpleFileOptions};

fn pack(path: &Path, inputs: &[(&str, &Path)]) {
    let mut archive = ZipWriter::new(File::create(path).unwrap());
    for (prefix, folder) in inputs {
        for item in fs::read_dir(folder).unwrap() {
            let item = item.unwrap();
            archive
                .start_file(
                    format!("{prefix}/{}", item.file_name().to_string_lossy()),
                    SimpleFileOptions::default(),
                )
                .unwrap();
            archive.write_all(&fs::read(item.path()).unwrap()).unwrap();
        }
    }
    archive.finish().unwrap();
}

#[test]
fn probing_is_independent_of_the_saved_base_and_never_stages_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let game = root.join("Game");
    let archive = root.join("download");
    let progress = Progress::default();
    for (id, flags) in [
        (ProfileId::Yuri, (false, true)),
        (ProfileId::Ra2, (true, true)),
    ] {
        source(&game, id);
        pack(&archive, &[("package/Game", &game)]);
        for path in [root, &game, &archive] {
            assert_eq!(detect(path, &progress).unwrap(), flags);
        }
    }
    fs::write(game.join("LANGMD.MIX"), b"broken").unwrap();
    pack(&archive, &[("game", &game)]);
    assert_eq!(detect(&archive, &progress).unwrap(), (true, false));
    assert_eq!(detect(root, &progress).unwrap(), (true, false));
    progress.cancel.store(true, Relaxed);
    assert!(detect(root, &progress).is_err());
    assert!(detect(&archive, &progress).is_err());
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn mixed_sources_publish_together_and_reopen_under_either_profile() {
    for launch in [ProfileId::Ra2, ProfileId::Yuri] {
        let tmp = tempdir().unwrap();
        let base = tmp.path().join("saved");
        let ra = tmp.path().join("ra");
        let md = tmp.path().join("md");
        let zip = tmp.path().join("data.zip");
        source(&ra, ProfileId::Ra2);
        source(&md, ProfileId::Yuri);
        let pair = match launch {
            ProfileId::Ra2 => {
                pack(&zip, &[("game", &ra)]);
                (Request::Import(zip), Request::Link(md))
            }
            ProfileId::Yuri => {
                pack(&zip, &[("game", &md)]);
                (Request::Link(ra), Request::Import(zip))
            }
        };
        let staged = prepare_pair(&base, launch, pair.0, pair.1, &Progress::default()).unwrap();
        assert!(entries(&base).unwrap().is_empty());
        let (mode, roots, library) = staged.commit(&base).unwrap();
        assert_eq!(library.profile(), launch);
        assert_eq!(mode, launch);
        assert_eq!(saved_in(&base, None), Some((launch, roots)));
        let saved = entries(&base).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved[0].managed() && !saved[1].managed());
        let (_, ra_roots) = saved_in(&base, Some("ra2")).unwrap();
        let (_, md_roots) = saved_in(&base, Some("yuri")).unwrap();
        assert_eq!(md_roots[1..], ra_roots);
        assert!(Library::open(&md_roots, "yuri").is_ok());
        assert!(Library::open(&ra_roots, "ra2").is_ok());
    }
}

#[test]
fn one_zip_can_supply_two_slots_without_extracting_the_base_twice() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let ra = tmp.path().join("ra");
    let md = tmp.path().join("md");
    let zip = tmp.path().join("both.zip");
    source(&ra, ProfileId::Ra2);
    source(&md, ProfileId::Yuri);
    fs::copy(ra.join("RA2.MIX"), ra.join("maps01.mix")).unwrap();
    fs::copy(md.join("RA2MD.MIX"), md.join("mapsmd03.mix")).unwrap();
    fs::copy(md.join("RA2MD.MIX"), md.join("EXPANDMD01.MIX")).unwrap();
    pack(&zip, &[("game", &ra), ("game", &md)]);
    let progress = Progress::default();
    let req = Request::Import(zip);
    let staged = prepare_pair(&base, ProfileId::Yuri, req.clone(), req, &progress).unwrap();
    let (_, roots, _) = staged.commit(&base).unwrap();
    assert_eq!(roots.len(), 2);
    assert!(!roots[0].join("ra2.mix").exists());
    assert!(roots[0].join("mapsmd03.mix").is_file());
    assert!(roots[0].join("expandmd01.mix").is_file());
    assert!(!roots[1].join("expandmd01.mix").exists());
    assert!(roots[1].join("maps01.mix").is_file());
    assert_eq!(saved_in(&base, Some("ra2")).unwrap().1, roots[1..]);
    let saved = entries(&base).unwrap();
    assert_eq!(saved.len(), 2);
    saved[0].verify(&base, &progress).unwrap();
    remove(&base, &saved[0]).unwrap();
    assert!(saved_in(&base, Some("yuri")).is_none());
    assert!(saved_in(&base, Some("ra2")).is_some());
}

#[test]
fn standalone_yuri_import_preserves_patch_priority_and_checks_its_receipt() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let game = tmp.path().join("game");
    source(&game, ProfileId::Ra2);
    source(&game, ProfileId::Yuri);
    let original = game.join("RA2MD.MIX");
    let mut data = fs::read(&original).unwrap();
    data[6..10].copy_from_slice(&rera21_assets::mix::hash_filename("patch.ini").to_le_bytes());
    fs::write(original, &data).unwrap();
    data[18..].copy_from_slice(b"fixed");
    fs::write(game.join("ExpandMD01.mix"), &data).unwrap();
    fs::write(game.join("expandmd02.mix"), &data).unwrap();
    let zip = tmp.path().join("game.zip");
    pack(&zip, &[("game", &game)]);
    let progress = Progress::default();
    for path in [game, zip] {
        let staged = prepare(&base, ProfileId::Yuri, Request::Import(path), &progress).unwrap();
        let (_, roots, library) = staged.commit(&base).unwrap();
        assert_eq!(library.read("patch.ini").unwrap(), b"fixed");
        assert!(!roots[0].join("expandmd02.mix").exists());
        let saved = entries(&base).unwrap();
        let entry = &saved[0];
        entry.verify(&base, &progress).unwrap();
        let patch = roots[0].join("expandmd01.mix");
        fs::write(&patch, b"damaged").unwrap();
        assert!(entry.verify(&base, &progress).is_err());
        remove(&base, entry).unwrap();
        assert!(!patch.exists());
    }
}

#[test]
fn failure_cancellation_and_failed_commit_discard_both_stages() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("saved");
    let ra = tmp.path().join("ra");
    let md = tmp.path().join("md");
    source(&ra, ProfileId::Ra2);
    let progress = Progress::default();
    prepare(&base, ProfileId::Ra2, Request::Link(ra.clone()), &progress)
        .unwrap()
        .commit(&base)
        .unwrap();
    let before = entries(&base).unwrap();
    let launch = || {
        prepare_pair(
            &base,
            ProfileId::Yuri,
            Request::Import(ra.clone()),
            Request::Import(md.clone()),
            &progress,
        )
    };
    let count = || fs::read_dir(base.join("packs")).unwrap().count();
    assert!(launch().is_err());
    assert_eq!(count(), 0);
    source(&md, ProfileId::Yuri);
    let abandoned = launch().unwrap();
    assert_eq!(count(), 2);
    drop(abandoned);
    assert_eq!(count(), 0);
    assert_eq!(entries(&base).unwrap(), before);
    let staged = launch().unwrap();
    fs::write(base.join("sources.json"), b"invalid").unwrap();
    assert!(staged.commit(&base).is_err());
    assert_eq!(count(), 0);
    assert_eq!(fs::read(base.join("sources.json")).unwrap(), b"invalid");
}

#[test]
fn explicit_pair_supersedes_prior_single_mode_without_losing_history() {
    for (old, launch) in [
        (ProfileId::Ra2, ProfileId::Yuri),
        (ProfileId::Yuri, ProfileId::Ra2),
    ] {
        let tmp = tempdir().unwrap();
        let base = tmp.path().join("settings");
        let first = tmp.path().join("first");
        let both = tmp.path().join("both");
        for folder in [&first, &both] {
            source(folder, ProfileId::Ra2);
            source(folder, ProfileId::Yuri);
        }
        let request = Request::Link(both.clone());
        let progress = Progress::default();
        let play = |mode| {
            prepare_pair(&base, mode, request.clone(), request.clone(), &progress)
                .unwrap()
                .commit(&base)
                .unwrap();
        };
        play(old);
        play(launch);
        assert_eq!(entries(&base).unwrap().len(), 1);
        prepare(&base, old, Request::Link(first.clone()), &progress)
            .unwrap()
            .commit(&base)
            .unwrap();
        assert_eq!(
            saved_in(&base, Some(old.name())).unwrap().1,
            [first.canonicalize().unwrap()]
        );
        play(launch);
        play(launch);
        let shared = [both.canonicalize().unwrap()];
        for mode in [ProfileId::Ra2, ProfileId::Yuri] {
            assert_eq!(saved_in(&base, Some(mode.name())).unwrap().1, shared);
        }
        assert_eq!(saved_in(&base, None).unwrap().0, launch);
        let history = entries(&base).unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(
            history[2].path(&base).unwrap(),
            first.canonicalize().unwrap()
        );
    }
}

#[test]
fn unreadable_bundled_base_uses_the_whole_separate_set_until_repaired() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().join("settings");
    let ra = tmp.path().join("base");
    let md = tmp.path().join("expansion");
    let addon = tmp.path().join("mod");
    source(&ra, ProfileId::Ra2);
    source(&md, ProfileId::Yuri);
    source(&md, ProfileId::Ra2);
    // Mark two otherwise valid language packs with different logical names.
    for (folder, name) in [(&ra, "separate.ini"), (&md, "bundled.ini")] {
        let language = folder.join("LANGUAGE.MIX");
        let mut data = fs::read(&language).unwrap();
        data[6..10].copy_from_slice(&rera21_assets::mix::hash_filename(name).to_le_bytes());
        fs::write(language, data).unwrap();
    }
    fs::write(md.join("RA2.MIX"), b"broken").unwrap();
    fs::write(md.join("rulesmd.ini"), b"expansion").unwrap();
    fs::write(ra.join("rulesmd.ini"), b"classic").unwrap();
    fs::create_dir(&addon).unwrap();
    fs::write(addon.join("rulesmd.ini"), b"mod").unwrap();
    let progress = Progress::default();
    assert_eq!(detect(&md, &progress).unwrap(), (false, true));
    assert!(prepare(&base, ProfileId::Yuri, Request::Link(md.clone()), &progress).is_err());
    let (_, roots, lib) = prepare_pair(
        &base,
        ProfileId::Yuri,
        Request::Link(ra.clone()),
        Request::Link(md.clone()),
        &progress,
    )
    .unwrap()
    .commit(&base)
    .unwrap();
    assert_eq!(
        roots,
        [md.canonicalize().unwrap(), ra.canonicalize().unwrap()]
    );
    assert_eq!(saved_in(&base, Some("yuri")).unwrap().1, roots);
    for game in [lib, Library::open(&roots, "yuri").unwrap()] {
        assert!(game.has("separate.ini") && !game.has("bundled.ini"));
        assert_eq!(game.read("rulesmd.ini").unwrap(), b"expansion");
    }
    let game = Library::open_with_mod(&roots, "yuri", &addon).unwrap();
    assert_eq!(game.read("rulesmd.ini").unwrap(), b"mod");

    fs::copy(ra.join("RA2.MIX"), md.join("RA2.MIX")).unwrap();
    assert_eq!(
        saved_in(&base, Some("yuri")).unwrap().1,
        [md.canonicalize().unwrap()]
    );
    let restored = Library::open(&roots, "yuri").unwrap();
    assert!(restored.has("bundled.ini") && !restored.has("separate.ini"));
}

#[test]
fn bundled_profiles_follow_reinstall_without_persisting_app_paths() {
    let data = tempdir().unwrap();
    let first = data.path().join("OriginalBundle");
    let second = data.path().join("ReinstalledBundle");
    source(&first, ProfileId::Yuri);
    assert!(with_bundle(Vec::new(), Some(&first)).is_empty());
    source(&first, ProfileId::Ra2);
    let list = with_bundle(Vec::new(), Some(&first));
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(Entry::bundled));
    let saved = serde_json::to_string(&list).unwrap();
    assert!(!saved.contains("OriginalBundle"));
    fs::rename(first, &second).unwrap();
    let restored = with_bundle(serde_json::from_str(&saved).unwrap(), Some(&second));
    assert_eq!(restored.len(), 2);
    for e in &restored {
        assert_eq!(
            registered_roots(data.path(), &restored, e.profile, e).unwrap(),
            std::slice::from_ref(&second)
        );
        assert!(remove(data.path(), e).is_err());
    }
    assert!(with_bundle(restored, None).is_empty());
}

#[test]
fn a_registered_source_keeps_priority_over_the_builtin_profile() {
    let data = tempdir().unwrap();
    let custom = data.path().join("Imported");
    let default = data.path().join("Bundled");
    source(&custom, ProfileId::Ra2);
    source(&default, ProfileId::Ra2);
    source(&default, ProfileId::Yuri);
    let entry = Entry {
        profile: ProfileId::Ra2,
        source: Source::Folder(custom),
        bytes: 0,
    };
    let list = with_bundle(vec![entry], Some(&default));
    assert_eq!(selected(data.path(), &list, ProfileId::Ra2), Some(0));
    let i = selected(data.path(), &list, ProfileId::Yuri).unwrap();
    assert!(list[i].bundled());
}
