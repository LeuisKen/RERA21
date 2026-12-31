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
fn captions_follow_the_game_even_when_localization_archives_are_cross_packed() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let table = |s: &str| {
        format!("\u{feff}{s}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let open = |profile| Library::open(&[dir.to_owned()], profile).unwrap();
    let base = table("base");
    let expansion = table("expansion");
    for name in ProfileId::Yuri.runtime_archives() {
        write_bytes(&dir.join(name), &td_mix(&[("dummy", b"1")]));
    }
    write_bytes(
        &dir.join("language.mix"),
        &td_mix(&[("subtitlemd.txt", &expansion)]),
    );
    assert_eq!(open("ra2").movie_subtitles(), None);
    write_bytes(
        &dir.join("langmd.mix"),
        &td_mix(&[("subtitle.txt", &base), ("rulesmd.ini", b"expansion-only")]),
    );
    let classic = open("ra2");
    assert_eq!(classic.movie_subtitles(), Some("base"));
    assert!(!classic.has("rulesmd.ini"));
    assert_eq!(open("yuri").movie_subtitles(), Some("expansion"));

    write_bytes(
        &dir.join("language.mix"),
        &td_mix(&[("subtitle.txt", &table("local"))]),
    );
    assert_eq!(open("ra2").movie_subtitles(), Some("local"));
    assert_eq!(open("yuri").movie_subtitles(), None);
    write_bytes(&dir.join("SUBTITLE.TXT"), &table("override"));
    assert_eq!(open("ra2").movie_subtitles(), Some("override"));
    write_bytes(&dir.join("SUBTITLE.TXT"), b"broken");
    assert_eq!(open("ra2").movie_subtitles(), None);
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
    write_ra2_base(&root);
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
    assert!(lib.base.mounted.contains("expandmd01.mix"));
    assert!(lib.base.mounted.contains("cachemd.mix"));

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
    assert!(!lib.base.mounted.contains("ra2md.mix"));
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
    assert!(!lib.base.mounted.contains("maps01.mix"));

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

    for profile in ["ra2", "yuri"] {
        let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
        let mut movie = lib.movie_region(film).unwrap().open().unwrap();
        let expected = lib.read(film).unwrap();
        let mut bytes = Vec::new();
        movie.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
        assert!(movie.seek(SeekFrom::End(1)).is_err());
        movie.seek(SeekFrom::End(-1)).unwrap();
        assert_eq!(
            movie.seek(SeekFrom::Current(1)).unwrap(),
            expected.len() as u64
        );
        assert_eq!(movie.read(&mut [0]).unwrap(), 0);
        movie.rewind().unwrap();
        assert!(movie.seek(SeekFrom::Current(-1)).is_err());
        movie.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
    }
    fs::remove_file(root.join("movmd03.mix")).unwrap();
    let yuri = Library::open(std::slice::from_ref(&root), "yuri").unwrap();
    assert!(yuri.movie_region(film).is_err());
    write_bytes(&root.join(film), b"custom");
    let yuri = Library::open(std::slice::from_ref(&root), "yuri").unwrap();
    assert_eq!(yuri.movie_region(film).unwrap().len, 6);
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
    write_ra2_base(&root);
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
    write_ra2_base(&root);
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

fn write_yuri_expansion(root: &Path) {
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
}

fn write_yuri_base(root: &Path) {
    write_yuri_expansion(root);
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
fn yuri_requires_all_six_archives_before_loading_mods() {
    let dir = tempfile::tempdir().unwrap();
    let expansion = dir.path().join("expansion");
    let addon = dir.path().join("mod");
    write_yuri_expansion(&expansion);
    write_ra2_base(&addon);
    let roots = std::slice::from_ref(&expansion);
    let missing = "missing required pack: language.mix, ra2.mix, multi.mix";
    assert_eq!(Library::open(roots, "yuri").unwrap_err(), missing);
    assert_eq!(
        Library::open_with_mod(roots, "yuri", &addon).unwrap_err(),
        missing
    );

    write_ra2_base(&expansion);
    let names = [
        "langmd.mix",
        "ra2md.mix",
        "multimd.mix",
        "language.mix",
        "ra2.mix",
        "multi.mix",
    ];
    assert_eq!(ProfileId::Yuri.required(), &names[..3]);
    assert_eq!(ProfileId::Ra2.required(), &names[3..]);
    for name in names {
        let path = expansion.join(name);
        let saved = fs::read(&path).unwrap();
        write_bytes(&path, b"");
        assert_eq!(
            Library::open(roots, "yuri").unwrap_err(),
            format!("missing required pack: {name}")
        );
        write_bytes(&path, &saved);
    }
    write_bytes(&expansion.join("ra2.mix"), b"\x01");
    assert_eq!(
        Library::open(roots, "yuri").unwrap_err(),
        "failed to mount ra2.mix: mix truncated"
    );
}

#[test]
fn yuri_uses_a_complete_second_base_without_reordering_loose_files_or_mods() {
    let dir = tempfile::tempdir().unwrap();
    let md = dir.path().join("md");
    let base = dir.path().join("base");
    let addon = dir.path().join("mod");
    write_yuri_expansion(&md.join("game"));
    write_ra2_base(&base.join("game"));
    write_bytes(
        &md.join("game/language.mix"),
        &td_mix(&[("stale.ini", b"old")]),
    );
    write_bytes(
        &base.join("game/language.mix"),
        &td_mix(&[("lang.ini", b"classic"), ("base.ini", b"base")]),
    );
    write_bytes(&md.join("game/rulesmd.ini"), b"expansion");
    write_bytes(&base.join("game/rulesmd.ini"), b"base");
    write_bytes(&md.join("maps/scenario.map"), b"scenario");
    write_bytes(
        &base.join("maps/maps01.mix"),
        &td_mix(&[("classic.map", b"ra2")]),
    );
    write_bytes(&base.join("backup/hidden.ini"), b"unrelated");
    write_bytes(&addon.join("rulesmd.ini"), b"mod");
    let roots = [md, base];
    let lib = Library::open(&roots, "yuri").unwrap();
    assert_eq!(lib.read("lang.ini").unwrap(), b"L");
    assert_eq!(lib.read("base.ini").unwrap(), b"base");
    assert_eq!(lib.read("o.ini").unwrap(), b"1");
    assert_eq!(lib.read("rulesmd.ini").unwrap(), b"expansion");
    assert_eq!(lib.read("scenario.map").unwrap(), b"scenario");
    assert!(!lib.has("stale.ini"));
    assert!(!lib.has("hidden.ini"));
    assert!(!lib.has("classic.map"));
    let lib = Library::open_with_mod(&roots, "yuri", &addon).unwrap();
    assert_eq!(lib.read("rulesmd.ini").unwrap(), b"mod");
    assert_eq!(lib.read("base.ini").unwrap(), b"base");
}

#[test]
fn explicit_partial_roots_still_resolve_duplicate_packs_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let roots = ["first", "second", "third"].map(|name| dir.path().join(name));
    write_yuri_expansion(&roots[0]);
    write_bytes(
        &roots[0].join("language.mix"),
        &td_mix(&[("order.ini", b"first")]),
    );
    write_bytes(
        &roots[1].join("language.mix"),
        &td_mix(&[("order.ini", b"second")]),
    );
    write_bytes(
        &roots[1].join("ra2.mix"),
        &td_mix(&[("other.ini", b"second")]),
    );
    write_bytes(
        &roots[2].join("multi.mix"),
        &td_mix(&[("last.ini", b"third")]),
    );
    let lib = Library::open(&roots, "yuri").unwrap();
    assert_eq!(lib.read("order.ini").unwrap(), b"first");
    assert_eq!(lib.read("other.ini").unwrap(), b"second");
    assert_eq!(lib.read("last.ini").unwrap(), b"third");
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
fn unqualified_sprites_follow_the_map_and_preserve_layer_priority() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("base");
    let addon = tmp.path().join("addon");
    write_ra2_base(&root);
    write_bytes(
        &root.join("ra2.mix"),
        &td_mix(&[
            ("tem.mix", &td_mix(&[("object.shp", b"temperate")])),
            ("sno.mix", &td_mix(&[("object.shp", b"snow")])),
        ]),
    );
    write_bytes(&addon.join("tem.mix"), &td_mix(&[("object.shp", b"addon")]));
    let roots = std::slice::from_ref(&root);
    let mut base = Library::open(roots, "ra2").unwrap();
    base.select_theater("Temperate").unwrap();
    assert_eq!(base.read("object.shp").unwrap(), b"temperate");
    let mut lib = Library::open_with_mod(roots, "ra2", &addon).unwrap();
    assert!(!lib.has("object.shp"));
    for (theater, bytes) in [
        ("SNOW", b"snow".as_slice()),
        ("temperate", b"addon"),
        ("snow", b"snow"),
    ] {
        lib.select_theater(theater).unwrap();
        assert_eq!(lib.read("object.shp").unwrap(), bytes);
    }
    lib.select_theater("urban").unwrap();
    assert!(!lib.has("object.shp"));
}

#[test]
fn select_side_switches_chrome_and_reuses_mounts() {
    let root = temp_root("select-side-ra2");
    write_ra2_base(&root);

    let mut lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open ra2");
    assert!(lib.base.mounted.contains("sidec01.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");

    lib.select_side(1).expect("soviet");
    assert!(lib.base.mounted.contains("sidec02.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"SOVIET-RADAR");

    // Remount path must reuse the index (still mounted, no error).
    let before = lib.base.mounted.len();
    lib.select_side(1).expect("soviet again");
    assert_eq!(lib.base.mounted.len(), before);
    assert_eq!(lib.read("radar.shp").unwrap(), b"SOVIET-RADAR");

    lib.select_side(0).expect("allied again");
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");
    // Both side packs stay mounted after switching.
    assert!(lib.base.mounted.contains("sidec01.mix"));
    assert!(lib.base.mounted.contains("sidec02.mix"));

    assert!(lib.select_side(9).unwrap_err().contains("unknown faction"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn select_side_yuri_reads_radary_from_sidec02md() {
    let root = temp_root("select-side-yuri");
    write_yuri_base(&root);

    let mut lib = Library::open(std::slice::from_ref(&root), "yuri").expect("open yuri");
    assert!(lib.base.mounted.contains("sidec01.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"ALLIED-RADAR");

    lib.select_side(2).expect("yuri side");
    assert!(lib.base.mounted.contains("sidec02.mix"));
    assert!(lib.base.mounted.contains("sidec02md.mix"));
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
    assert!(!lib.base.mounted.contains("sidec01.mix"));
    assert!(!lib.base.mounted.contains("sidec02.mix"));
    assert_eq!(lib.read("radar.shp").unwrap(), b"LOOSE-RADAR");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mod_mounts_are_independent_and_use_one_data_source_for_all_reads() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let addon = root.path().join("mod");
    write_yuri_base(&base);
    write_bytes(&base.join("rulesmd.ini"), b"base rules");
    write_bytes(&base.join("ra2md.ini"), b"player");
    write_bytes(&base.join("keyboardmd.ini"), b"bindings");
    write_bytes(&base.join("unit.shp"), b"original picture");
    write_bytes(&base.join("shot.wav"), b"original sample");
    let package = addon.join("Expansion/ExpandMD01.MIX");
    write_bytes(
        &package,
        &td_mix(&[
            ("rulesmd.ini", b"mod rules"),
            ("ra2md.ini", b"ignored settings"),
            ("keyboardmd.ini", b"ignored bindings"),
            ("unit.shp", b"MODFRAMEpayload"),
            ("shot.wav", b"mod sample"),
            ("other.wav", b"sample"),
            ("cameomd.mix", &td_mix(&[("icon.shp", b"mod icon")])),
            ("isotemmd.mix", &td_mix(&[("clear01.tem", b"mod tile")])),
        ]),
    );
    write_bytes(&addon.join("ra2md.ini"), b"ignored");
    write_bytes(&addon.join("Ra2mD.Csf"), b"strings");
    write_bytes(&addon.join("Art/radar.shp"), b"loose mod chrome");
    let roots = std::slice::from_ref(&base);
    let lib = Library::open_with_mod(roots, "yuri", &addon).unwrap();
    assert_eq!(lib.read("RULESMD.INI").unwrap(), b"mod rules");
    assert_eq!(lib.read("exp.ini").unwrap(), b"EXPAND");
    assert_eq!(lib.read("ra2md.csf").unwrap(), b"strings");
    assert_eq!(lib.read("icon.shp").unwrap(), b"mod icon");
    assert_eq!(lib.read("CLEAR01.TEM").unwrap(), b"mod tile");
    assert_eq!(lib.read("radar.shp").unwrap(), b"loose mod chrome");
    assert_eq!(lib.read("ra2md.ini").unwrap(), b"player");
    assert_eq!(lib.read("KEYBOARDMD.INI").unwrap(), b"bindings");
    assert_eq!(lib.sprite_header("unit.shp"), Some((*b"MODFRAME", 15)));
    assert_eq!(lib.read("unit.shp").unwrap(), b"MODFRAMEpayload");
    assert!(lib.loose_sample("other.wav"));
    let (src, offset, len) = lib.audio_region("shot.wav").unwrap();
    assert_eq!(src, package);
    assert_eq!(read_file_range(&src, offset, len).unwrap(), b"mod sample");
    // A failed high-priority read must not fall through to a good base file.
    fs::remove_file(&package).unwrap();
    assert!(lib.read("unit.shp").is_err());
    let stock = Library::open(roots, "yuri").unwrap();
    assert_eq!(stock.read("rulesmd.ini").unwrap(), b"base rules");
    assert_eq!(stock.read("unit.shp").unwrap(), b"original picture");
    assert!(!stock.has("icon.shp"));
}

#[test]
fn mod_expansion_slots_precede_cache_then_local_with_loose_files_first() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let addon = root.path().join("mod");
    write_yuri_base(&base);
    for (name, value) in [
        ("expandmd00.mix", b"slot 00".as_slice()),
        ("expandmd02.mix", b"slot 02"),
        ("eXpaNdMd99.Mix", b"slot 99"),
    ] {
        write_bytes(
            &addon.join(name),
            &td_mix(&[("rulesmd.ini", value), ("artmd.ini", value)]),
        );
    }
    write_bytes(
        &addon.join("ECACHEmd40.MIX"),
        &td_mix(&[("rulesmd.ini", b"cache"), ("voxel.vxl", b"cache")]),
    );
    write_bytes(
        &addon.join("elocal01.mix"),
        &td_mix(&[("voxel.vxl", b"local"), ("ui.shp", b"local")]),
    );
    write_bytes(&addon.join("ARTMD.ini"), b"loose");
    let lib = Library::open_with_mod(&[base], "yuri", &addon).unwrap();
    assert_eq!(lib.read("rulesmd.ini").unwrap(), b"slot 99");
    assert_eq!(lib.read("artmd.ini").unwrap(), b"loose");
    assert_eq!(lib.read("voxel.vxl").unwrap(), b"cache");
    assert_eq!(lib.read("ui.shp").unwrap(), b"local");
}

#[test]
fn alternate_profiles_and_mod_sides_do_not_leak_inactive_chrome() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let addon = root.path().join("mod");
    write_yuri_base(&base);
    write_bytes(
        &addon.join("expandmd99.mix"),
        &td_mix(&[
            ("unique.shp", b"expansion only"),
            ("sidec01md.mix", &td_mix(&[("radar.shp", b"allied mod")])),
        ]),
    );
    write_bytes(
        &addon.join("expand01.mix"),
        &td_mix(&[("rules.ini", b"slot 01")]),
    );
    write_bytes(
        &addon.join("expand09.mix"),
        &td_mix(&[("rules.ini", b"slot 09")]),
    );
    let roots = std::slice::from_ref(&base);
    let classic = Library::open_with_mod(roots, "ra2", &addon).unwrap();
    assert_eq!(classic.read("rules.ini").unwrap(), b"slot 09");
    assert!(!classic.has("unique.shp"));
    let mut expansion = Library::open_with_mod(roots, "yuri", &addon).unwrap();
    assert!(expansion.has("unique.shp"));
    assert_eq!(expansion.read("radar.shp").unwrap(), b"allied mod");
    expansion.select_side(1).unwrap();
    assert_eq!(expansion.read("radar.shp").unwrap(), b"SOVIET-RADAR");
    expansion.select_side(2).unwrap();
    assert_eq!(expansion.read("radar.shp").unwrap(), b"YURI-MD-RADAR");
    expansion.select_side(0).unwrap();
    assert_eq!(expansion.read("radar.shp").unwrap(), b"allied mod");
}

#[test]
fn mod_maps_preserve_qualified_names_and_campaign_paths() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let addon = root.path().join("mod");
    write_yuri_base(&base);
    write_bytes(&addon.join("campaign/Test.map"), b"campaign");
    write_bytes(&addon.join("test.map"), b"multiplayer");
    write_bytes(&addon.join("Maps/another.yrm"), b"loose");
    write_bytes(&addon.join("other/another.yrm"), b"second");
    write_bytes(
        &addon.join("expandmd88.mix"),
        &td_mix(&[
            ("missionsmd.pkt", b"[MultiMaps]\n1=BURIED\n"),
            ("buried.yrm", b"catalog"),
            ("battlemd.ini", b"[Mission]\nScenario=Story.map\n"),
            ("campaign\\story.map", b"archive"),
        ]),
    );
    let lib = Library::open_with_mod(&[base], "yuri", &addon).unwrap();
    assert_eq!(lib.read("Campaign\\TEST.map").unwrap(), b"campaign");
    assert_eq!(lib.read("test.map").unwrap(), b"multiplayer");
    assert_eq!(lib.read("another.yrm").unwrap(), b"loose");
    assert_eq!(lib.read("other/another.yrm").unwrap(), b"second");
    assert_eq!(lib.read("campaign/story.map").unwrap(), b"archive");
    assert!(!lib.has("campaign/another.yrm"));
    let maps = lib.maps();
    for map in [
        "campaign/test.map",
        "test.map",
        "maps/another.yrm",
        "buried.yrm",
    ] {
        assert!(maps.iter().any(|n| n == map), "{maps:?}");
    }
}

#[test]
fn digest_tracks_content_and_profile_not_directory_or_player_settings() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let first = root.path().join("mod-a");
    let second = root.path().join("mod-b");
    write_yuri_base(&base);
    write_bytes(&first.join("maps/PARK.map"), b"map one");
    write_bytes(&first.join("rules.ini"), b"first");
    write_bytes(&second.join("Rules.INI"), b"first");
    write_bytes(&second.join("MAPS/park.MAP"), b"map one");
    let roots = std::slice::from_ref(&base);
    let digest = |profile, path: &Path| {
        Library::open_with_mod(roots, profile, path)
            .unwrap()
            .content_digest()
            .unwrap()
    };
    let original = digest("ra2", &first);
    write_bytes(&base.join("ra2.ini"), b"new player settings");
    write_bytes(&second.join("personal.ini"), b"user");
    assert_eq!(original, digest("ra2", &second));
    assert_ne!(original, digest("yuri", &first));
    write_bytes(&second.join("MAPS/park.MAP"), b"map two");
    assert_ne!(original, digest("ra2", &second));
    write_bytes(&second.join("MAPS/park.MAP"), b"map one");
    write_bytes(&second.join("Rules.INI"), b"other");
    assert_ne!(original, digest("ra2", &second));
    assert_eq!(original, digest("ra2", &first));
    let stock = Library::open(roots, "ra2").unwrap();
    assert_ne!(original, stock.content_digest().unwrap());
}

#[test]
fn mod_directories_must_be_separate_and_cannot_supply_a_missing_base() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("base");
    let addon = root.path().join("mod");
    write_ra2_base(&base);
    write_ra2_base(&addon);
    write_bytes(&base.join("child/rules.ini"), b"nested");
    let roots = std::slice::from_ref(&base);
    for invalid in [root.path(), &base, &base.join("child")] {
        let err = Library::open_with_mod(roots, "ra2", invalid).unwrap_err();
        assert!(err.contains("separate"), "{err}");
    }
    fs::remove_file(base.join("ra2.mix")).unwrap();
    assert!(
        Library::open_with_mod(roots, "ra2", &addon)
            .unwrap_err()
            .contains("missing required")
    );
}
