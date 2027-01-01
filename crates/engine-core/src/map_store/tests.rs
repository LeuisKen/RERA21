use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(not(target_arch = "wasm32"))]
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
};

const BASE: ProfileId = ProfileId::Ra2;
const EXPANSION: ProfileId = ProfileId::Yuri;

// One literal terrain record, with the rest of this sparse map left flat.
fn sample(title: &str) -> String {
    let mut chunk = vec![15, 0, 11, 0, 28, 5, 0, 6, 0];
    chunk.extend([0; 7]);
    chunk.extend([17, 0, 0]);
    format!(
        "[Basic]\nName={title}\nMultiplayerOnly=1\n[Map]\nTheater=TEMPERATE\nSize=0,0,8,8\nLocalSize=0,0,8,8\n[Waypoints]\n0=6005\n1=9008\n[IsoMapPack5]\n1={}\n",
        STANDARD.encode(chunk)
    )
}

#[test]
fn validate_scenario_before_publishing() {
    let text = sample("Plain");
    let snow = text.replace("TEMPERATE", "SNOW");
    let lunar = text.replace("TEMPERATE", "LUNAR");
    assert_eq!(
        inspect(BASE, snow.as_bytes(), "arena.map").unwrap().players,
        2
    );
    assert!(inspect(BASE, lunar.as_bytes(), "arena.map").is_err());
    assert!(inspect(EXPANSION, lunar.as_bytes(), "arena.map").is_ok());
    for bad in [
        text.replace("MultiplayerOnly=1", "Player=Americans"),
        text.replace("MultiplayerOnly=1", "MultiplayerOnly=no"),
        text.replace("MultiplayerOnly=1", "GameMode=coop, cooperative"),
        text.replace("1=9008", "1=6005"),
        text.replace("1=9008", "1=200001"),
        text.replace("1=9008", "3=9008"),
        text.replace("0,0,8,8", "-1,0,8,8"),
        text.replace("[IsoMapPack5]", "[Other]"),
        text.replace("[IsoMapPack5]", "[IsoMapPack5]\n2=not*base64"),
        format!("[RERA21]\nVersion=1\nSeats=160\nExtraOverlays=0\n{text}"),
        String::from("<html>Map not found</html>"),
    ] {
        assert!(inspect(BASE, bad.as_bytes(), "test.map").is_err(), "{bad}");
    }
}

#[test]
fn mission_waypoints_do_not_create_player_slots() {
    let scenario = sample("Fortress").replace("1=9008", "1=9008\n2=8008");
    let metadata =
        |fields| scenario.replace("MultiplayerOnly=1", &format!("MultiplayerOnly=1\n{fields}"));
    for fields in [
        "Player=Russians\nGameMode=specialmission\nMaxPlayer=1",
        "GameMode=SpecialMission, cooperative, ",
        "MaxPlayer=1",
        "MaxPlayers=1",
    ] {
        assert!(
            inspect(BASE, metadata(fields).as_bytes(), "scenario.map").is_err(),
            "{fields}"
        );
    }
    let mixed = metadata("GameMode=standard, cooperative\nMaxPlayer=2");
    assert_eq!(
        inspect(BASE, mixed.as_bytes(), "arena.map")
            .unwrap()
            .players,
        2
    );
    assert_eq!(
        inspect(BASE, scenario.as_bytes(), "arena.map")
            .unwrap()
            .players,
        3
    );
}

#[test]
fn only_explicit_export_metadata_unlocks_extra_starts() {
    let mut text = sample("Arena");
    let starts: String = (0..=CLASSIC_MAX_SEATS)
        .map(|i| format!("{i}={}\n", if i == 0 { 8001 } else { i * 1000 + 8 }))
        .collect();
    text = text.replace("0=6005\n1=9008\n", &starts);
    assert_eq!(
        inspect(BASE, text.as_bytes(), "test.map").unwrap().players,
        CLASSIC_MAX_SEATS
    );
    assert_eq!(map::exported_seats(text.as_bytes()), None);
    let map = map::Map::parse(text.as_bytes()).unwrap();
    let mut preview = map::preview(text.as_bytes()).unwrap();
    preview.width = 1;
    preview.height = 1;
    preview.rgb = vec![32, 150, 112];
    let rendered = map::encode_skirmish(&map, &preview, &[], "Nine").unwrap();
    let item = inspect(BASE, &rendered, "test.map").unwrap();
    assert_eq!(item.players, CLASSIC_MAX_SEATS + 1);
}

#[test]
fn identical_content_keeps_its_first_title_and_different_versions_coexist() {
    let temp = tempfile::tempdir().unwrap();
    let folder = in_settings(temp.path(), BASE).unwrap();
    let version = sample("");
    let first = save_to(&folder, BASE, "Arena.MPR", version.as_bytes(), "").unwrap();
    let again = save_to(&folder, BASE, "Renamed.map", version.as_bytes(), "Other").unwrap();
    assert_eq!(again.name, first.name);
    assert_eq!(again.title, "Arena");
    assert_eq!(again.preview().unwrap().waypoints.len(), 2);
    let second = save_to(&folder, BASE, "Arena.MPR", sample("Beta").as_bytes(), "").unwrap();
    assert_ne!(second.name, first.name);
    assert_eq!(collect(BASE, &folder, false).unwrap().len(), 2);
    assert!(is_managed(&first.name));
    let other = in_settings(temp.path(), EXPANSION).unwrap();
    assert!(collect(EXPANSION, &other, false).unwrap().is_empty());
    assert!(stored_bytes(&other, &first.name).is_err());
    for _ in 0..2 {
        move_to_trash(&folder, &first.name).unwrap();
        assert_eq!(collect(BASE, &folder, false).unwrap().len(), 1);
        assert!(!folder.join(&first.name).exists());
        save_to(&folder, BASE, "Arena.mpr", version.as_bytes(), "").unwrap();
    }
    let history = fs::read_dir(folder.join("Trash")).unwrap();
    let mut count = 0;
    for bin in history {
        count += 1;
        let bin = bin.unwrap().path();
        assert_eq!(stored_bytes(&bin, &first.name).unwrap(), version.as_bytes());
        assert_eq!(cached_item(&bin, &first.name).unwrap().title, "Arena");
    }
    assert_eq!(count, 2);
}

#[test]
fn path_controls_and_existing_files_cannot_be_overwritten() {
    let temp = tempfile::tempdir().unwrap();
    let folder = in_settings(temp.path(), BASE).unwrap();
    let data = sample("Test");
    let key = content_key(data.as_bytes());
    let path = folder.join(&key);
    fs::write(&path, b"existing").unwrap();
    assert!(save_to(&folder, BASE, "test.map", data.as_bytes(), "").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    assert!(stored_bytes(&folder, &key).is_err());
    for name in [
        "../x.map",
        "C:\\x.map",
        "/tmp/x.map",
        "..\\x.map",
        "x.map\0",
        "y.yrm",
    ] {
        assert!(save_to(&folder, BASE, name, data.as_bytes(), "").is_err());
        assert!(stored_bytes(&folder, name).is_err());
        assert!(move_to_trash(&folder, name).is_err());
    }
    let too_large = folder.join("oversize.map");
    File::create(&too_large)
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert!(scan(BASE, &too_large).is_err());
}

#[test]
fn recursive_lookup_is_profile_scoped_and_rechecks_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let inner = temp.path().join("a/b/c");
    fs::create_dir_all(&inner).unwrap();
    let path = inner.join("coast.MPR");
    fs::write(&path, sample("Coast")).unwrap();
    fs::write(inner.join("arena.YRM"), sample("Arena")).unwrap();
    fs::write(inner.join("readme.map"), b"no map").unwrap();
    fs::write(inner.join("flag.txt"), sample("Flag")).unwrap();
    let rows = scan(BASE, temp.path()).unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.title, "Coast");
    assert_eq!(row.players, 2);
    assert_eq!(materialize(row).unwrap(), sample("Coast").as_bytes());
    assert_eq!(scan(EXPANSION, temp.path()).unwrap().len(), 2);
    fs::write(&path, sample("Delta")).unwrap();
    assert!(materialize(row).is_err());
    assert!(row.preview().is_none());
}

fn pack(entries: &[&[u8]]) -> Vec<u8> {
    let mut bytes = (entries.len() as u16).to_le_bytes().to_vec();
    let size: usize = entries.iter().map(|data| data.len()).sum();
    bytes.extend((size as u32).to_le_bytes());
    let mut offset = 0u32;
    for (index, data) in entries.iter().enumerate() {
        bytes.extend((index as u32 + 1).to_le_bytes());
        bytes.extend(offset.to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        offset += data.len() as u32;
    }
    for entry in entries {
        bytes.extend_from_slice(entry);
    }
    bytes
}

#[test]
fn loose_files_and_packs_reappear_intact_after_recycling_the_managed_copy() {
    let temp = tempfile::tempdir().unwrap();
    let folder = in_settings(temp.path(), BASE).unwrap();
    let arena = sample("Arena");
    let coast = sample("Coast");
    let bytes = pack(&[arena.as_bytes(), b"[General]\nSpeed=1", coast.as_bytes()]);
    let bundle = folder.join("collection.MMX");
    let loose = folder.join("duplicate.mpr");
    fs::write(&bundle, &bytes).unwrap();
    fs::write(&loose, &arena).unwrap();
    let nested = folder.join("subfolder");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("nested.map"), sample("Inland")).unwrap();
    assert_eq!(scan(BASE, &bundle).unwrap().len(), 2);
    assert_eq!(scan(BASE, &folder).unwrap().len(), 3);
    let rows = collect(BASE, &folder, false).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|item| !item.installed()));
    let source = rows.iter().find(|item| item.title == "Coast").unwrap();
    assert!(source.preview().is_some());
    let payload = materialize(source).unwrap();
    assert_eq!(payload, coast.as_bytes());
    let saved = save_to(&folder, BASE, &source.name, &payload, &source.title).unwrap();
    let rows = collect(BASE, &folder, false).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().filter(|item| item.installed()).count(), 1);
    assert!(move_to_trash(&folder, "collection.MMX").is_err());
    assert!(move_to_trash(&folder, "duplicate.mpr").is_err());
    move_to_trash(&folder, &saved.name).unwrap();
    let rows = collect(BASE, &folder, false).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|item| !item.installed()));
    assert_eq!(fs::read(&bundle).unwrap(), bytes);
    assert_eq!(fs::read(&loose).unwrap(), arena.as_bytes());
    fs::write(&bundle, pack(&[arena.as_bytes()])).unwrap();
    assert!(materialize(source).is_err());
}

#[cfg(unix)]
#[test]
fn links_in_sources_and_managed_folders_are_not_followed() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let map = source.path().join("demo.mpr");
    fs::write(&map, sample("Outside")).unwrap();
    symlink(&map, temp.path().join("link.map")).unwrap();
    symlink(source.path(), temp.path().join("maps")).unwrap();
    assert!(scan(BASE, temp.path()).unwrap().is_empty());
    assert!(in_settings(temp.path(), BASE).is_err());
    fs::remove_file(temp.path().join("maps")).unwrap();
    let folder = in_settings(temp.path(), BASE).unwrap();
    let key = content_key(sample("Outside").as_bytes());
    symlink(&map, folder.join(&key)).unwrap();
    assert!(stored_bytes(&folder, &key).is_err());
    assert!(move_to_trash(&folder, &key).is_err());
    assert!(map.is_file());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn loopback_manifest_and_download_preserve_the_origin_and_verify_content() {
    let map = sample("Local");
    let digest = format!("{:x}", Sha256::digest(map.as_bytes()));
    let manifest = serde_json::json!({"items":[
        {"path":"map/my map.mpr","title":"First","playerCount":2,"bytes":map.len(),"sha256":digest},
        {"path":"map/my map.mpr","title":"Duplicate"},
        {"path":"map/x.yrm"},
        {"path":"map/other.map","profile":"yuri"},
        {"path":"map/too-big.map","bytes":MAX_BYTES+1},
        {"path":"../map.mpr"},
        {"path":"/user.map"},
        {"path":"dir/%2e%2e/user.map"},
        {"path":"https://example.invalid/map.mpr"},
        {"path":"dir/bad.map","sha256":"broken"}
    ]});
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/res", listener.local_addr().unwrap());
    let handler = std::thread::spawn(move || {
        for (expected, body) in [
            ("/res/maps/manifest.json", manifest.to_string()),
            ("/res/maps/map/my%20map.mpr", map),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.split_whitespace().nth(1), Some(expected));
            for line in reader.lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let rows = remote(BASE, &base).unwrap();
    assert_eq!(rows.len(), 1);
    let item = &rows[0];
    assert!(item.preview().is_none());
    let bytes = materialize(item).unwrap();
    handler.join().unwrap();
    assert!(item.verify(sample("Other").as_bytes()).is_err());
    assert!(item.verify(&bytes[..bytes.len() - 1]).is_err());
    let root = tempfile::tempdir().unwrap();
    let saved = save_to(root.path(), BASE, &item.name, &bytes, &item.title).unwrap();
    assert_eq!(saved.title, "First");
    assert_eq!(stored_bytes(root.path(), &saved.name).unwrap(), bytes);
}

#[test]
#[ignore = "requires a supplied directory of local skirmish maps"]
fn player_maps_round_trip() {
    let source = PathBuf::from(std::env::var_os("RERA21_TEST_MAP_DIR").unwrap());
    let temp = tempfile::tempdir().unwrap();
    for profile in [BASE, EXPANSION] {
        let entries = scan(profile, &source).unwrap();
        assert!(!entries.is_empty());
        let root = in_settings(temp.path(), profile).unwrap();
        for entry in &entries {
            let data = materialize(entry).unwrap();
            let stored = save_to(&root, profile, &entry.name, &data, &entry.title).unwrap();
            assert_eq!(stored_bytes(&root, &stored.name).unwrap(), data);
            assert_eq!(stored.players, entry.players);
        }
        println!(
            "{} validated={} installed={}",
            profile.name(),
            entries.len(),
            collect(profile, &root, false).unwrap().len()
        );
    }
}
