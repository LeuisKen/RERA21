use super::*;
use rera21_assets::mix::hash_filename;
use std::io::Write;
use zip::{ZipWriter, write::SimpleFileOptions};

const RULES: &[u8] = b"[Tank]\nCost=25\n";

fn wrap(path: &Path, items: &[(&str, &[u8])]) {
    let mut z = ZipWriter::new(File::create(path).unwrap());
    for &(name, bytes) in items {
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        if name == "link" {
            z.add_symlink("data", "elsewhere", opts).unwrap();
        } else {
            z.start_file(name, opts).unwrap();
            z.write_all(bytes).unwrap();
        }
    }
    z.finish().unwrap();
}

fn package(name: &str, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![1, 0];
    for n in [data.len() as u32, hash_filename(name), 0, data.len() as u32] {
        bytes.extend(n.to_le_bytes());
    }
    bytes.extend(data);
    bytes
}

fn preview(base: &Path, path: &Path, link: bool) -> Result<Prepared, String> {
    prepare(
        base,
        &[path.to_path_buf()],
        link,
        ProfileId::Ra2,
        &Progress::default(),
    )
}

#[test]
fn wrapped_zip_uses_metadata_excludes_settings_and_keeps_extensions_as_warnings() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let path = root.path().join("input.ZIP");
    wrap(
        &path,
        &[
            ("wrapper/Mods/RulesMD.ini", RULES),
            (
                "wrapper/Mods/modcd.ini",
                b"[General]\nName=Example\nVersion=1.2\n",
            ),
            ("wrapper/Mods/maps/New.YRM", b"map"),
            ("wrapper/Mods/Phobos.DLL", b"foreign"),
            ("wrapper/Mods/ARES.dll", b"foreign"),
            ("wrapper/Mods/Setup.EXE", b"foreign"),
            ("wrapper/Mods/ra2md.INI", b"private"),
            ("wrapper/Mods/keyboard.ini", b"private"),
            ("wrapper/Mods/multimd.mix", b"base"),
            ("wrapper/Mods/langmd.mix", b"base"),
            ("wrapper/Mods/ra2md.mix", b"base"),
            ("__MACOSX/wrapper/Mods/._RulesMD.ini", b"ignore"),
        ],
    );
    let original = fs::read(&path).unwrap();
    let prepared = preview(&base, &path, false).unwrap();
    assert_eq!(prepared.entry.profile, ProfileId::Yuri);
    assert_eq!(prepared.entry.name, "Example");
    assert_eq!(prepared.entry.version, "1.2");
    assert_eq!(prepared.entry.files, 3);
    assert_eq!(prepared.entry.content, ["INI", "Maps"]);
    assert_eq!(prepared.entry.extensions, ["Ares", "Phobos"]);
    assert!(entries(&base).unwrap().is_empty());
    let entry = prepared.commit(&base).unwrap();
    assert_eq!(
        entries(&base).unwrap().as_slice(),
        std::slice::from_ref(&entry)
    );
    let data = verify(&base, &entry, &Progress::default()).unwrap();
    assert_eq!(fs::read_dir(&data).unwrap().count(), 3);
    assert!(data.join("maps/New.YRM").is_file());
    assert!(remove(&base, &entry).unwrap());
    assert!(!data.exists());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn mod_metadata_rejects_invalid_fields_without_losing_valid_utf8() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let path = root.path().join("Example.zip");
    let mut data = b";\xff\n[General]\nName= ".to_vec();
    data.extend_from_slice("雪山 \nVersion=".as_bytes());
    data.extend_from_slice(b"\xd6\xd0\xce\xc4\n");
    wrap(&path, &[("rules.ini", RULES), ("modcd.ini", &data)]);
    let valid_name = preview(&base, &path, false).unwrap();
    assert_eq!(valid_name.entry.name, "雪山");
    assert!(valid_name.entry.version.is_empty());

    let data = b"[General]\nName=\xd6\xd0\xce\xc4\nVersion= 1.2 \n";
    wrap(&path, &[("rules.ini", RULES), ("modcd.ini", data)]);
    let invalid_name = preview(&base, &path, false).unwrap();
    assert_eq!(invalid_name.entry.name, "Example");
    assert_eq!(invalid_name.entry.version, "1.2");
}

#[test]
fn digest_ignores_location_order_wrapper_and_case_and_refuses_duplicates() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let path = root.path().join("input.zip");
    wrap(
        &path,
        &[("outer/Rules.ini", RULES), ("outer/logo.shp", b"art")],
    );
    let entry = preview(&base, &path, false).unwrap().commit(&base).unwrap();
    let source = root.path().join("files");
    fs::create_dir(&source).unwrap();
    let logo = source.join("Logo.shp");
    let ini = source.join("rules.INI");
    fs::write(&logo, b"art").unwrap();
    fs::write(&ini, RULES).unwrap();
    for paths in [
        vec![logo.clone(), ini.clone()],
        vec![ini.clone(), logo],
        vec![source.clone()],
    ] {
        let p = prepare(&base, &paths, false, ProfileId::Yuri, &Progress::default()).unwrap();
        assert_eq!(p.entry.detected, Some(ProfileId::Ra2));
        assert_eq!(p.entry.digest, entry.digest);
        let slot = p.path.clone();
        assert!(p.commit(&base).is_err());
        assert!(!slot.exists());
    }
    fs::write(&ini, b"[Tank]\nCost=26\n").unwrap();
    let modified = preview(&base, &source, false)
        .unwrap()
        .commit(&base)
        .unwrap();
    assert_ne!(modified.digest, entry.digest);
    assert_eq!(entries(&base).unwrap().len(), 2);
    assert!(remove(&base, &entry).unwrap());
    assert!(verify(&base, &modified, &Progress::default()).is_ok());
}

#[test]
fn linked_folders_are_rechecked_without_changing_or_removing_sources() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let folder = root.path().join("outer");
    let source = folder.join("mod");
    fs::create_dir_all(&source).unwrap();
    let ini = source.join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    let mut staged = preview(&base, &folder, true).unwrap();
    staged.entry.name = "External".into();
    let entry = staged.commit(&base).unwrap();
    assert!(!entry.managed());
    assert_eq!(
        verify(&base, &entry, &Progress::default()).unwrap(),
        source.canonicalize().unwrap()
    );
    fs::write(&ini, b"[Tank]\nCost=24\n").unwrap();
    assert!(verify(&base, &entry, &Progress::default()).is_err());
    assert!(remove(&base, &entry).unwrap());
    assert!(ini.exists());
    assert!(!base.join("mods").exists());
    fs::write(&ini, RULES).unwrap();
    let entry = preview(&base, &folder, true)
        .unwrap()
        .commit(&base)
        .unwrap();
    fs::rename(&folder, root.path().join("moved")).unwrap();
    assert!(verify(&base, &entry, &Progress::default()).is_err());
    assert!(remove(&base, &entry).unwrap());
    assert!(root.path().join("moved/mod/rules.ini").exists());
}

#[test]
fn standalone_mix_detects_rules_and_extension_entries_without_extracting_them() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let path = root.path().join("expansion.mix");
    fs::write(&path, package("rulesmd.ini", b"[ShieldTypes]\n0=Test\n")).unwrap();
    let entry = preview(&base, &path, false).unwrap().commit(&base).unwrap();
    assert_eq!(entry.extensions, ["Phobos"]);
    assert_eq!(entry.content, ["INI", "MIX"]);
    assert_eq!(entry.detected, Some(ProfileId::Yuri));
    let folder = verify(&base, &entry, &Progress::default()).unwrap();
    assert!(!folder.join("rulesmd.ini").exists());
    assert!(folder.join("expansion.mix").exists());
}

#[test]
fn invalid_entries_crc_and_broken_resource_structures_rollback() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let path = root.path().join("test.zip");
    for name in [
        "../evil.ini",
        r"dir\..\rules.ini",
        r"\server\dir\rules.ini",
        "/rules.ini",
        "C:/rules.ini",
        "nul.shp",
        "foo.ini:bar",
        "link",
        "RULES.INI",
    ] {
        wrap(&path, &[("rules.ini", RULES), (name, RULES)]);
        assert!(preview(&base, &path, false).is_err(), "{name}");
    }
    wrap(&path, &[("rules.ini", RULES)]);
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes.windows(RULES.len()).position(|s| s == RULES).unwrap();
    bytes[at + 1] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert!(preview(&base, &path, false).is_err());
    for name in ["rules.ini", "arTMD.ini", "bad.mix", "launcher.exe"] {
        wrap(&path, &[(name, b"invalid")]);
        assert!(preview(&base, &path, false).is_err());
    }
    assert!(!root.path().join("evil.ini").exists());
    assert!(entries(&base).unwrap().is_empty());
    assert_eq!(fs::read_dir(base.join("mods")).unwrap().count(), 0);
}

#[test]
fn cancelled_or_rejected_previews_cannot_publish_partial_installs() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let ini = root.path().join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    let p = Progress::default();
    p.cancel.store(true, Relaxed);
    assert!(prepare(&base, std::slice::from_ref(&ini), false, ProfileId::Ra2, &p).is_err());
    let staged = preview(&base, &ini, false).unwrap();
    let data = staged.path.clone();
    drop(staged);
    assert!(!data.exists());
    let staged = preview(&base, &ini, false).unwrap();
    let data = staged.path.clone();
    fs::write(base.join(INDEX), b"damaged").unwrap();
    assert!(staged.commit(&base).is_err());
    assert!(!data.exists());
    assert_eq!(fs::read(base.join(INDEX)).unwrap(), b"damaged");
    assert_eq!(fs::read(&ini).unwrap(), RULES);
}

#[test]
fn changed_or_unowned_managed_data_is_forgotten_but_never_deleted() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let ini = root.path().join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    for case in 0..4 {
        let entry = preview(&base, &ini, false).unwrap().commit(&base).unwrap();
        let folder = entry.path(&base).unwrap();
        let receipt = folder.parent().unwrap().join(RECEIPT);
        match case {
            0 => fs::write(folder.join("rules.ini"), b"[Tank]\nCost=32\n").unwrap(),
            1 => fs::write(&receipt, b"{}").unwrap(),
            2 => fs::write(folder.join("note.txt"), b"unrelated").unwrap(),
            _ => fs::create_dir(folder.join("unrelated")).unwrap(),
        }
        assert!(!remove(&base, &entry).unwrap());
        assert!(entries(&base).unwrap().is_empty());
        assert!(folder.join("rules.ini").exists() && receipt.exists());
    }
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_redirect_an_import_or_removal() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("game");
    let real = root.path().join("source");
    fs::create_dir(&real).unwrap();
    let ini = real.join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    let link = real.join("rulesmd.ini");
    symlink(&ini, &link).unwrap();
    assert!(preview(&base, &real, true).is_err());
    assert!(preview(&base, &link, false).is_err());
    fs::remove_file(&link).unwrap();
    let entry = preview(&base, &ini, false).unwrap().commit(&base).unwrap();
    let data = entry.path(&base).unwrap();
    fs::rename(&data, root.path().join("saved")).unwrap();
    symlink(&real, &data).unwrap();
    assert!(!remove(&base, &entry).unwrap());
    assert_eq!(fs::read(&ini).unwrap(), RULES);
}

#[test]
fn accepts_valid_empty_containers_and_custom_mode_inis_but_not_settings() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("storage");
    let zip = root.path().join("pack.zip");
    wrap(
        &zip,
        &[
            ("art.ini", RULES),
            ("expand99.mix", &[0; 10]),
            ("modcd.ini", b"[General]\nName=Example\nVersion=1.2\n"),
            ("rules.ini", RULES),
            ("Mods/Custom.ini", RULES),
            ("Desktop.ini", b"private"),
            ("show-hidden-md.ini", b"private"),
            ("spawn.ini", b"private"),
            ("user_1.ini", b"private"),
            ("personal.ini", b"private"),
        ],
    );
    let p = preview(&base, &zip, false).unwrap();
    assert_eq!(p.entry.files, 5);
    assert_eq!(p.entry.detected, Some(ProfileId::Ra2));
    assert!(p.path.join("Mods/Custom.ini").exists());
    assert_eq!(fs::read(p.path.join("expand99.mix")).unwrap(), [0; 10]);
    p.verify(&base, &Progress::default()).unwrap();
}

#[test]
fn review_rechecks_identity_and_cannot_erase_an_unrelated_replacement() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("storage");
    let src = root.path().join("source");
    fs::create_dir(&src).unwrap();
    let ini = src.join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    let progress = Progress::default();
    let linked = preview(&base, &src, true).unwrap();
    linked.verify(&base, &progress).unwrap();
    fs::write(&ini, b"[Tank]\nCost=26\n").unwrap();
    assert!(linked.verify(&base, &progress).is_err());
    let p = preview(&base, &ini, false).unwrap();
    let previous = p.path.parent().unwrap().to_owned();
    fs::rename(&previous, root.path().join("moved")).unwrap();
    fs::create_dir_all(&p.path).unwrap();
    let copy = p.path.join("rules.ini");
    fs::copy(&ini, &copy).unwrap();
    assert!(p.verify(&base, &progress).is_err());
    assert!(p.commit(&base).is_err());
    assert!(copy.exists());

    let p = preview(&base, &ini, false).unwrap();
    let added = p.path.join("notes.txt");
    fs::write(&added, b"personal notes").unwrap();
    drop(p);
    assert!(added.exists());
    assert!(entries(&base).unwrap().is_empty());
}

#[test]
fn desktop_metadata_does_not_change_the_mod_but_prevents_removal() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("storage");
    let ini = root.path().join("rules.ini");
    fs::write(&ini, RULES).unwrap();
    let entry = preview(&base, &ini, false).unwrap().commit(&base).unwrap();
    let metadata = entry.path(&base).unwrap().join(".DS_Store");
    fs::write(&metadata, b"finder").unwrap();
    verify(&base, &entry, &Progress::default()).unwrap();
    assert!(!remove(&base, &entry).unwrap());
    assert!(metadata.exists());
}

#[test]
fn extension_only_input_reports_the_missing_support_without_staging() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().join("storage");
    let dll = root.path().join("phobos.dll");
    fs::write(&dll, b"foreign").unwrap();
    let err = preview(&base, &dll, false).err().unwrap();
    assert!(err.contains("Phobos") && err.contains("正在火速适配中"));
    assert!(!base.join("mods").exists());
}
