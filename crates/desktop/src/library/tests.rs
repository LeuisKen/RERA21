use super::*;
use rera21_assets::mix;
use std::io::Write;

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

pub(super) fn temp_root(label: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!("rera21-library-{}-{}", label, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn subtitle_tables_are_loose_assets_but_unrelated_text_files_are_not() {
    for name in ["subtitle.txt", "subtitlemd.txt"] {
        assert!(is_game_data_name(name) && is_loose_asset(name));
    }
    assert!(!is_game_data_name("notes.txt"));
    assert!(is_game_data_name("art.mix") && !is_loose_asset("art.mix"));
}

#[test]
fn normalize_rejects_traversal_and_absolute() {
    assert!(normalize_logical_path("ok.map").is_some());
    assert!(normalize_logical_path("../secret").is_none());
    assert!(normalize_logical_path("/abs.map").is_none());
    assert!(normalize_logical_path("a/../../b").is_none());
    assert!(normalize_logical_path("C:\\windows\\x.map").is_none());
    assert_eq!(
        normalize_logical_path("Maps\\XMP29U2.MAP").as_deref(),
        Some("maps/xmp29u2.map")
    );
}

#[test]
fn open_yuri_prefers_loose_over_mix_and_lists_catalog_maps() {
    let root = temp_root("yuri");
    let nested = td_mix(&[("inside.ini", b"NEST")]);
    let ra2md = td_mix(&[
        ("stage.shp", b"HEAD1234remaining"),
        ("small.shp", b"short"),
        ("cachemd.mix", nested.as_slice()),
        ("ntrlmd.mix", nested.as_slice()),
        ("conqmd.mix", nested.as_slice()),
        ("genermd.mix", nested.as_slice()),
        ("isogenmd.mix", nested.as_slice()),
        ("cameomd.mix", nested.as_slice()),
        ("buried.map", b"[Basic]\nName=buried\n"),
    ]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(&root.join("ra2md.mix"), &ra2md);
    write_bytes(
        &root.join("multimd.mix"),
        &td_mix(&[("xmp29u2.map", b"[Basic]\nName=XMP29U2\n")]),
    );
    write_bytes(&root.join("expandmd01.mix"), &td_mix(&[("exp.ini", b"E")]));
    write_bytes(
        &root.join("mpmapsmd.ini"),
        b"[MultiMaps]\n1=XMP29U2\n2=MISSING\n",
    );
    write_bytes(
        &root.join("multimd.ini"),
        b"[Campaign]\nScenario=ALL01UMD.MAP\nMap=SOV01TMD.YRM\n",
    );
    write_bytes(
        &root.join("ALL01UMD.MAP"),
        b"[Basic]\nPlayer=GDI\nName=ALL01\n",
    );
    write_bytes(
        &root.join("SOV01TMD.YRM"),
        b"[Basic]\nPlayer=Nod\nName=SOV01\n",
    );
    write_bytes(&root.join("loose.map"), b"[Basic]\nName=loose\n");
    // Loose override for a name also present as mix content (LOOSE_EXT only).
    write_bytes(&root.join("inside.ini"), b"LOOSE");

    let lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open yuri");
    assert_eq!(lib.sprite_header("STAGE.SHP"), Some((*b"HEAD1234", 17)));
    assert_eq!(lib.sprite_header("small.shp"), None);
    assert!(lib.has("xmp29u2.map"));
    assert!(lib.has("loose.map"));
    assert!(lib.has("buried.map"));
    assert!(lib.has("inside.ini"));
    assert_eq!(lib.read("inside.ini").unwrap(), b"LOOSE");
    assert!(lib.mounted.contains("expandmd01.mix"));
    assert!(lib.mounted.contains("cachemd.mix"));

    let maps = lib.maps();
    assert!(maps.iter().any(|m| m == "xmp29u2.map"), "{maps:?}");
    assert!(maps.iter().any(|m| m == "loose.map"), "{maps:?}");
    assert!(maps.iter().any(|m| m == "all01umd.map"), "{maps:?}");
    assert!(maps.iter().any(|m| m == "sov01tmd.yrm"), "{maps:?}");
    assert!(!maps.iter().any(|m| m.contains("missing")), "{maps:?}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn open_ra2_skips_md_packs_and_requires_base() {
    let root = temp_root("ra2");
    write_bytes(
        &root.join("language.mix"),
        &td_mix(&[("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice())]),
    );
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("load.mix", td_mix(&[("l.ini", b"1")]).as_slice()),
            ("local.mix", td_mix(&[("o.ini", b"1")]).as_slice()),
            ("neutral.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conquer.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("generic.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogen.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameo.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    write_bytes(&root.join("ra2md.mix"), &td_mix(&[("skip.ini", b"X")]));
    write_bytes(&root.join("mpmaps.ini"), b"[MultiMaps]\n1=XMP01TBR\n");
    write_bytes(&root.join("XMP01TBR.map"), b"[Basic]\nName=x\n");

    let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open ra2");
    assert!(lib.has("xmp01tbr.map"));
    assert!(!lib.mounted.contains("ra2md.mix"));
    let maps = lib.maps();
    assert!(maps.iter().any(|m| m == "xmp01tbr.map"), "{maps:?}");

    assert!(Library::open(std::slice::from_ref(&root), "yuri").is_err());
    assert!(lib.read("../etc/passwd").is_err());
    assert!(!lib.has("../etc/passwd"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn empty_mix_placeholders_are_skipped_and_do_not_hide_later_roots() {
    let first = temp_root("empty-mix-first");
    let second = temp_root("empty-mix-second");
    write_bytes(&first.join("language.mix"), &td_mix(&[("l.ini", b"1")]));
    write_bytes(&first.join("ra2.mix"), &td_mix(&[("r.ini", b"1")]));
    write_bytes(&first.join("maps01.mix"), b"");
    write_bytes(&first.join("multi.mix"), b"");

    // An empty required pack counts as missing.
    let err = Library::open(std::slice::from_ref(&first), "ra2").err();
    assert_eq!(err.as_deref(), Some("missing required pack: multi.mix"));

    write_bytes(&second.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    let lib = Library::open(&[first.clone(), second.clone()], "ra2").expect("open ra2");
    assert!(lib.has("m.ini"));
    assert!(!lib.mounted.contains("maps01.mix"));

    // Nonempty damaged packs are still reported.
    write_bytes(&second.join("maps02.mix"), b"\x01");
    let err = Library::open(&[first.clone(), second.clone()], "ra2").err();
    assert_eq!(
        err.as_deref(),
        Some("failed to mount maps02.mix: mix truncated")
    );

    let _ = fs::remove_dir_all(&first);
    let _ = fs::remove_dir_all(&second);
}

#[test]
fn an_expansion_reads_its_own_film_before_the_one_of_the_same_name() {
    let root = temp_root("films");
    let film = "a01_f00e.bik";
    write_bytes(&root.join("language.mix"), &td_mix(&[("l.ini", b"1")]));
    write_bytes(&root.join("ra2.mix"), &td_mix(&[("r.ini", b"1")]));
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(&root.join("ra2md.mix"), &td_mix(&[("m.ini", b"1")]));
    write_bytes(&root.join("multi.mix"), &td_mix(&[("u.ini", b"1")]));
    write_bytes(&root.join("multimd.mix"), &td_mix(&[("n.ini", b"1")]));
    write_bytes(
        &root.join("movies01.mix"),
        &td_mix(&[(film, b"base"), ("b.bik", b"only")]),
    );
    write_bytes(&root.join("movmd03.mix"), &td_mix(&[(film, b"expansion")]));
    let read = |profile, name| {
        Library::open(std::slice::from_ref(&root), profile)
            .unwrap()
            .read(name)
            .unwrap()
    };
    assert_eq!(read("yuri", film), b"expansion");
    assert_eq!(read("yuri", "b.bik"), b"only");
    assert_eq!(read("ra2", film), b"base");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn md_pack_and_side_helpers() {
    assert!(is_md_pack("ra2md.mix"));
    assert!(is_md_pack("expandmd01.mix"));
    assert!(is_md_pack("langmd.mix"));
    assert!(!is_md_pack("ra2.mix"));
    assert!(is_side_mix("sidec01.mix"));
    assert!(is_side_mix("sidec02md.mix"));
    assert!(!is_side_mix("cache.mix"));
    assert!(is_valid_multimap_stem("XMP29U2"));
    assert!(!is_valid_multimap_stem("a.map"));
    assert!(!is_valid_multimap_stem("../x"));
    assert!(is_campaign_map_path("campaign/all01umd.map"));
    assert!(!is_campaign_map_path("all01umd.map"));
    assert!(normalize_logical_path("campaign/../x.map").is_none());
}

#[test]
fn maps_keep_campaign_logical_path_and_pkt_multimaps() {
    let root = temp_root("campaign-path");
    let map_bytes = b"[Basic]\nPlayer=Americans\nName=ALL01\n";
    let crc = crc32_ieee(map_bytes);
    let campaign_json = format!(
        r#"{{"kind":"base","entries":[{{"path":"campaign/all01umd.map","size":{},"crc32":{}}}]}}"#,
        map_bytes.len(),
        crc
    );
    let pack = td_mix(&[
        ("campaign/all01umd.map", map_bytes.as_slice()),
        ("campaign.json", campaign_json.as_bytes()),
        ("xmp99u2.map", b"[Basic]\nName=XMP99\n"),
    ]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(
        &root.join("ra2md.mix"),
        &td_mix(&[
            ("cachemd.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("ntrlmd.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conqmd.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("genermd.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogenmd.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameomd.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
        ]),
    );
    write_bytes(&root.join("multimd.mix"), &pack);
    write_bytes(
        &root.join("missionsmd.pkt"),
        b"[MultiMaps]\n1=XMP99U2\n2=MISSING\n",
    );
    // Adjacent same-basename must not satisfy campaign/ logical reads.
    write_bytes(
        &root.join("all01umd.map"),
        b"[Basic]\nPlayer=Hijack\nName=LOOSE\n",
    );

    let lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open yuri");
    assert!(lib.has("campaign/all01umd.map"));
    assert_eq!(lib.read("campaign/all01umd.map").unwrap(), map_bytes);
    // Basename alone still resolves the loose file, not the campaign entry.
    assert_eq!(
        lib.read("all01umd.map").unwrap(),
        b"[Basic]\nPlayer=Hijack\nName=LOOSE\n"
    );

    let maps = lib.maps();
    assert!(
        maps.iter().any(|m| m == "campaign/all01umd.map"),
        "maps() must keep full campaign logical path: {maps:?}"
    );
    // Loose basename still listed separately when present as a loose map.
    assert!(maps.iter().any(|m| m == "all01umd.map"), "{maps:?}");
    assert!(maps.iter().any(|m| m == "xmp99u2.map"), "{maps:?}");
    assert!(!maps.iter().any(|m| m.contains("missing")), "{maps:?}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn campaign_json_rejects_duplicate_and_wrong_crc_on_read() {
    let root = temp_root("campaign-bad");
    let map_bytes = b"[Basic]\nPlayer=Americans\nName=ALL01\n";
    let campaign_json = format!(
        r#"{{"kind":"base","entries":[
                {{"path":"campaign/all01umd.map","size":{},"crc32":1}},
                {{"path":"campaign/all01umd.map","size":{},"crc32":1}}
            ]}}"#,
        map_bytes.len(),
        map_bytes.len()
    );
    let pack = td_mix(&[
        ("campaign/all01umd.map", map_bytes.as_slice()),
        ("campaign.json", campaign_json.as_bytes()),
    ]);
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(
        &root.join("ra2md.mix"),
        &td_mix(&[
            ("cachemd.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("ntrlmd.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conqmd.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("genermd.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogenmd.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameomd.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
        ]),
    );
    write_bytes(&root.join("multimd.mix"), &pack);
    let err = Library::open(std::slice::from_ref(&root), "yuri").expect_err("dup");
    assert!(err.contains("duplicate"), "{err}");

    let campaign_json = format!(
        r#"{{"kind":"base","entries":[{{"path":"campaign/all01umd.map","size":{},"crc32":1}}]}}"#,
        map_bytes.len()
    );
    let pack = td_mix(&[
        ("campaign/all01umd.map", map_bytes.as_slice()),
        ("campaign.json", campaign_json.as_bytes()),
    ]);
    write_bytes(&root.join("multimd.mix"), &pack);
    let lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open with bad crc meta");
    let err = lib.read("campaign/all01umd.map").expect_err("crc");
    assert!(err.contains("crc32"), "{err}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn open_accepts_directory_symlink_root() {
    let root = temp_root("symlink-target");
    write_bytes(&root.join("language.mix"), &td_mix(&[("c.ini", b"1")]));
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("load.mix", td_mix(&[("l.ini", b"1")]).as_slice()),
            ("local.mix", td_mix(&[("o.ini", b"1")]).as_slice()),
            ("neutral.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conquer.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("generic.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogen.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameo.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    write_bytes(&root.join("mpmaps.ini"), b"[MultiMaps]\n1=XMP01TBR\n");
    write_bytes(&root.join("XMP01TBR.map"), b"[Basic]\nName=x\n");

    let link = temp_root("symlink-link");
    let _ = fs::remove_dir_all(&link);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let lib = Library::open(std::slice::from_ref(&link), "ra2").expect("open via symlink");
        assert!(lib.has("xmp01tbr.map"));
        let _ = fs::remove_dir_all(&link);
    }
    #[cfg(not(unix))]
    {
        let _ = link;
    }

    let _ = fs::remove_dir_all(&root);
}

fn write_ra2_base(root: &Path) {
    write_bytes(&root.join("language.mix"), &td_mix(&[("c.ini", b"1")]));
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("load.mix", td_mix(&[("l.ini", b"1")]).as_slice()),
            ("local.mix", td_mix(&[("o.ini", b"1")]).as_slice()),
            ("neutral.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conquer.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("generic.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogen.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameo.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
            (
                "sidec01.mix",
                td_mix(&[("radar.shp", b"ALLIED-RADAR")]).as_slice(),
            ),
            (
                "sidec02.mix",
                td_mix(&[("radar.shp", b"SOVIET-RADAR")]).as_slice(),
            ),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
}

fn write_yuri_base(root: &Path) {
    write_bytes(&root.join("langmd.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(
        &root.join("ra2md.mix"),
        &td_mix(&[
            ("cachemd.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("ntrlmd.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conqmd.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("genermd.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogenmd.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameomd.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
            (
                "sidec02md.mix",
                td_mix(&[
                    ("radary.shp", b"YURI-RADAR-SHP"),
                    ("radaryuri.pal", b"YURI-RADAR-PAL"),
                    ("radar.shp", b"YURI-MD-RADAR"),
                ])
                .as_slice(),
            ),
        ]),
    );
    write_bytes(&root.join("multimd.mix"), &td_mix(&[("m.ini", b"1")]));
    write_bytes(
        &root.join("expandmd01.mix"),
        &td_mix(&[("exp.ini", b"EXPAND")]),
    );
    // Nested RA2 side packs via base language/ra2 (Yuri whole-install path).
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("load.mix", td_mix(&[("l.ini", b"1")]).as_slice()),
            ("local.mix", td_mix(&[("o.ini", b"1")]).as_slice()),
            ("neutral.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conquer.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("generic.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogen.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameo.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
            (
                "sidec01.mix",
                td_mix(&[("radar.shp", b"ALLIED-RADAR")]).as_slice(),
            ),
            (
                "sidec02.mix",
                td_mix(&[("radar.shp", b"SOVIET-RADAR")]).as_slice(),
            ),
        ]),
    );
    write_bytes(&root.join("language.mix"), &td_mix(&[("lang.ini", b"L")]));
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
}

#[test]
fn profile_radar_ini_priority_ignores_mixed_loose_files() {
    // Same mixed rules/art pair on disk: edition and chain follow open profile only.
    let root = temp_root("radar-profile-mixed");
    write_ra2_base(&root);
    write_yuri_base(&root);
    write_bytes(
        &root.join("rules.ini"),
        b"[General]\nRadarEventDurations=11\nEdition=ra2\n",
    );
    write_bytes(
        &root.join("rulesmd.ini"),
        b"[General]\nRadarEventDurations=22\nEdition=md\n",
    );
    write_bytes(&root.join("art.ini"), b"[Animations]\nTag=ra2\n");
    write_bytes(&root.join("artmd.ini"), b"[Animations]\nTag=md\n");

    let ra2 = Library::open(std::slice::from_ref(&root), "ra2").expect("open ra2");
    assert!(ra2.has("rulesmd.ini"), "mixed loose must still be visible");
    assert!(ra2.has("artmd.ini"));
    assert_eq!(ra2.rules_ini_names(), &["rules.ini", "rulesmd.ini"]);
    assert_eq!(ra2.art_ini_names(), &["art.ini", "artmd.ini"]);
    assert!(
        !ra2.uses_yuri_radar_events(),
        "RA2 must stay classic even when rulesmd.ini is present"
    );

    let yuri = Library::open(std::slice::from_ref(&root), "yuri").expect("open yuri");
    assert!(yuri.has("rules.ini"));
    assert!(yuri.has("art.ini"));
    assert_eq!(yuri.rules_ini_names(), &["rulesmd.ini", "rules.ini"]);
    assert_eq!(yuri.art_ini_names(), &["artmd.ini", "art.ini"]);
    assert!(yuri.uses_yuri_radar_events());

    // Profile switch on the same mixed tree flips both INI order and cue edition.
    assert_ne!(ra2.rules_ini_names(), yuri.rules_ini_names());
    assert_ne!(ra2.uses_yuri_radar_events(), yuri.uses_yuri_radar_events());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn select_side_switches_chrome_and_reuses_mounts() {
    let root = temp_root("select-side-ra2");
    write_ra2_base(&root);

    let mut lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open ra2");
    assert!(lib.mounted.contains("sidec01.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");

    lib.select_side(1).expect("soviet");
    assert!(lib.mounted.contains("sidec02.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"SOVIET-RADAR");

    // Remount path must reuse the index (still mounted, no error).
    let before = lib.mounted.len();
    lib.select_side(1).expect("soviet again");
    assert_eq!(lib.mounted.len(), before);
    assert_eq!(lib.read("radar.shp").unwrap(), b"SOVIET-RADAR");

    lib.select_side(0).expect("allied again");
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");
    // Both side packs stay mounted after switching.
    assert!(lib.mounted.contains("sidec01.mix"));
    assert!(lib.mounted.contains("sidec02.mix"));

    assert!(lib.select_side(9).unwrap_err().contains("unknown faction"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn select_side_yuri_reads_radary_from_sidec02md() {
    let root = temp_root("select-side-yuri");
    write_yuri_base(&root);

    let mut lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open yuri");
    assert!(lib.mounted.contains("sidec01.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");

    lib.select_side(2).expect("yuri side");
    assert!(lib.mounted.contains("sidec02.mix"));
    assert!(lib.mounted.contains("sidec02md.mix"));
    assert_eq!(lib.read("radary.shp").unwrap(), b"YURI-RADAR-SHP");
    assert_eq!(lib.read("radaryuri.pal").unwrap(), b"YURI-RADAR-PAL");
    // sidec02md is promoted ahead of sidec02 for overlapping names.
    assert_eq!(lib.read("radar.shp").unwrap(), b"YURI-MD-RADAR");

    // Prefer pack stays ahead of side chrome.
    assert_eq!(lib.read("exp.ini").unwrap(), b"EXPAND");

    lib.select_side(0).expect("back to allied");
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");
    // Yuri radar assets remain available once mounted.
    assert!(lib.has("radary.shp"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn select_side_missing_packs_and_loose_priority() {
    let root = temp_root("select-side-missing");
    write_bytes(&root.join("language.mix"), &td_mix(&[("c.ini", b"1")]));
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("cache.mix", td_mix(&[("c.ini", b"1")]).as_slice()),
            ("load.mix", td_mix(&[("l.ini", b"1")]).as_slice()),
            ("local.mix", td_mix(&[("o.ini", b"1")]).as_slice()),
            ("neutral.mix", td_mix(&[("n.ini", b"1")]).as_slice()),
            ("conquer.mix", td_mix(&[("q.ini", b"1")]).as_slice()),
            ("generic.mix", td_mix(&[("g.ini", b"1")]).as_slice()),
            ("isogen.mix", td_mix(&[("i.ini", b"1")]).as_slice()),
            ("cameo.mix", td_mix(&[("a.ini", b"1")]).as_slice()),
        ]),
    );
    write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));
    // Player loose override beats mounted side chrome.
    write_bytes(&root.join("radar.shp"), b"LOOSE-RADAR");

    let mut lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open");
    // No sidec* on disk: must not panic / error.
    lib.select_side(0).expect("missing allied");
    lib.select_side(1).expect("missing soviet");
    lib.select_side(2).expect("missing yuri");
    assert!(!lib.mounted.contains("sidec01.mix"));
    assert!(!lib.mounted.contains("sidec02.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"LOOSE-RADAR");

    let _ = fs::remove_dir_all(&root);
}
