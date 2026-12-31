use super::*;
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::{env, fs};

const URL: &str = "https://server.invalid/catalog";

fn setup() -> (Config<'static>, Ed25519KeyPair, Value) {
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let signer = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
    let public_key = STANDARD.encode(signer.public_key().as_ref());
    let cfg = Config::new(URL, &public_key, "").unwrap();
    let manifest = json!({
        "version":1, "channel":"stable", "expires":123,
        "ra2": {
            "name":"Red Alert 2", "bytes":3,
            "sha256":format!("{:x}", Sha256::digest(b"abc")),
            "mirrors":["https://server.invalid/game.zip?download=1"]
        }
    });
    (cfg, signer, manifest)
}

fn signed(signer: &Ed25519KeyPair, data: &Value) -> Vec<u8> {
    let raw = serde_json::to_vec_pretty(data).unwrap();
    serde_json::to_vec(&json!({
        "payload": STANDARD.encode(&raw),
        "signature": STANDARD.encode(signer.sign(&raw).as_ref())
    }))
    .unwrap()
}

#[test]
fn optional_config_needs_a_secure_url_channel_and_raw_public_key() {
    let key = STANDARD.encode([1u8; 32]);
    assert!(Config::new(URL, &key, "beta-1.0").is_some());
    assert!(Config::new(URL, &key, "../stable").is_none());
    assert!(Config::new(URL, "", "stable").is_none());
    assert!(Config::new(URL, &STANDARD.encode([1; 31]), "stable").is_none());
    for url in [
        "",
        "http://server.invalid",
        "https://a@server.invalid",
        "file:///tmp",
        "https://server.invalid/#info",
    ] {
        assert!(Config::new(url, &key, "stable").is_none());
    }
}

#[test]
fn signature_binds_exact_payload_and_expiry_is_exclusive() {
    let (cfg, signer, data) = setup();
    let original = signed(&signer, &data);
    let result = cfg.verify(&original, 122).unwrap();
    assert!(result.package(ProfileId::Yuri).is_none());
    let pack = result.package(ProfileId::Ra2).unwrap();
    assert_eq!(pack.name, "Red Alert 2");
    assert_eq!(pack.host(), "server.invalid");
    assert_eq!(pack.bytes, 3);
    assert!(cfg.verify(&original, 123).is_err());
    let mut envelope: Value = serde_json::from_slice(&original).unwrap();
    envelope["payload"] = json!(STANDARD.encode(serde_json::to_vec(&data).unwrap()));
    assert!(
        cfg.verify(&serde_json::to_vec(&envelope).unwrap(), 121)
            .is_err()
    );
    let (other, _, _) = setup();
    assert!(other.verify(&original, 121).is_err());
}

#[test]
fn signed_but_wrong_or_unsafe_entries_are_rejected() {
    let (cfg, signer, data) = setup();
    for (path, value) in [
        ("/channel", json!("test")),
        ("/version", json!(2)),
        ("/ra2", Value::Null),
        ("/ra2/name", json!("\n")),
        ("/ra2/bytes", json!(0)),
        ("/ra2/bytes", json!(LIMIT + 1)),
        ("/ra2/sha256", json!("xyz")),
        ("/ra2/mirrors", json!([])),
        ("/ra2/mirrors", json!([URL, "http://server.invalid/zip"])),
        (
            "/ra2/mirrors",
            json!(["https://a:b@server.invalid/game.zip"]),
        ),
    ] {
        let mut modified = data.clone();
        *modified.pointer_mut(path).unwrap() = value;
        assert!(
            cfg.verify(&signed(&signer, &modified), 100).is_err(),
            "{path}"
        );
    }
}

#[test]
fn only_a_signed_expansion_bundle_can_supply_its_own_base() {
    use super::super::discovery::Guide;
    use ProfileId::{Ra2, Yuri};
    let (cfg, signer, mut data) = setup();
    let guide = Guide::default();
    data["yuri"] = data["ra2"].clone();
    let split = cfg.verify(&signed(&signer, &data), 120).unwrap();
    assert!(guide.can_offer(&split, Yuri));
    assert!(!guide.bundled_base(&split, Yuri));
    data["ra2"]["includes_ra2"] = json!(true);
    assert!(cfg.verify(&signed(&signer, &data), 120).is_err());
    data["ra2"] = Value::Null;
    let expansion = cfg.verify(&signed(&signer, &data), 120).unwrap();
    assert!(!guide.can_offer(&expansion, Yuri));
    data["yuri"]["includes_ra2"] = json!(true);
    let bundle = cfg.verify(&signed(&signer, &data), 120).unwrap();
    assert!(guide.can_offer(&bundle, Yuri));
    assert!(guide.bundled_base(&bundle, Yuri));
    assert!(!guide.can_offer(&bundle, Ra2));
}

#[test]
fn signed_mirrors_keep_their_trust_policy_after_editing() {
    let (cfg, signer, mut data) = setup();
    let default = "https://server.invalid/game.zip?download=1";
    let backup = "https://other.invalid/game.zip";
    data["ra2"]["mirrors"] = json!([default, backup]);
    let catalog = cfg.verify(&signed(&signer, &data), 120).unwrap();
    let package = catalog.package(ProfileId::Ra2).unwrap();
    assert_eq!(package.default_url(), default);
    for url in [default, backup] {
        assert!(!package.is_custom(&format!("  {url}\n")));
    }
    assert!(package.is_custom("https://server.invalid/game.zip?download=2"));
    assert!(package.is_custom("https://other.invalid/Game.zip"));
    for url in [
        "",
        "http://example.invalid",
        "https://u:p@example.invalid/game.zip",
        "https://example.invalid/#ignored",
    ] {
        assert!(!https(url));
    }
}

#[test]
fn streaming_checks_both_size_and_digest_and_respects_cancellation() {
    let (cfg, signer, data) = setup();
    let catalog = cfg.verify(&signed(&signer, &data), 120).unwrap();
    let package = catalog.package(ProfileId::Ra2).unwrap();
    let progress = Progress::default();
    let mut result = Vec::new();
    package
        .copy_verified(&b"abc"[..], &mut result, &progress)
        .unwrap();
    assert_eq!(result, b"abc");
    assert_eq!(progress.bytes.load(Relaxed), 3);
    for bad in ["", "ab", "xyz", "abcd"] {
        assert!(
            package
                .copy_verified(bad.as_bytes(), std::io::sink(), &progress)
                .is_err()
        );
    }
    progress.cancel.store(true, Relaxed);
    assert!(
        package
            .copy_verified(&b"abc"[..], &mut result, &progress)
            .is_err()
    );
    assert_eq!(result, b"abc");
}

#[test]
#[ignore = "uses the signed loopback HTTPS fixture"]
fn loopback_signed_catalog_custom_zip_uses_its_actual_contents() {
    use ProfileId::{Ra2, Yuri};
    let server = env::var("RERA21_TEST_HTTPS").unwrap();
    let key = env::var("RERA21_RESOURCE_PUBLIC_KEY").unwrap();
    let agent = client(10);
    let fetch = |suffix: &str| {
        let url = format!("{server}/catalog{suffix}");
        Config::new(&url, &key, "stable")
            .unwrap()
            .fetch(&agent, &Progress::default())
            .unwrap()
    };
    let split = fetch("");
    let full = fetch("-bundled");
    let ra = split.package(Ra2).unwrap();
    let md = split.package(Yuri).unwrap();
    let bundled = full.package(Yuri).unwrap();
    for (package, name, base) in [
        (ra, "bundled", true),
        (md, "bundled", true),
        (bundled, "yuri", false),
    ] {
        let url = format!("  {server}/{name}.zip  ");
        assert!(package.is_custom(&url));
        let progress = Progress::default();
        let (zip, includes_base) = package.download_from(&url, &progress).unwrap();
        assert_eq!(includes_base, base);
        assert_eq!(
            progress.bytes.load(Relaxed),
            zip.as_file().metadata().unwrap().len()
        );
        assert!(!progress.downloading.load(Relaxed));
    }
    let progress = Progress::default();
    for (package, path) in [
        (ra, "yuri.zip"),
        (md, "ra2.zip"),
        (ra, "redirect"),
        (ra, "catalog"),
    ] {
        let url = format!("{server}/{path}");
        assert!(package.is_custom(&url));
        assert!(package.download_from(&url, &progress).is_err());
        assert_eq!(progress.bytes.load(Relaxed), 0);
        assert!(!progress.downloading.load(Relaxed));
    }
    // A valid ZIP at a signed backup address must still match its declared bytes.
    let wrong = fetch("-wrong-size");
    let signed = wrong.package(Ra2).unwrap();
    let backup = format!("  {server}/ra2.zip  ");
    assert!(!signed.is_custom(&backup));
    assert!(signed.download_from(&backup, &progress).is_err());
    progress.cancel.store(true, Relaxed);
    assert!(
        md.download_from(&format!("{server}/bundled.zip"), &progress)
            .is_err()
    );
    assert_eq!(progress.bytes.load(Relaxed), 0);
}

#[test]
#[ignore = "uses the signed loopback HTTPS fixture"]
fn loopback_signed_catalog_bundle_preserves_local_base_and_supports_retry() {
    use super::super::{
        Action, Discovery, Outcome,
        tests::{page, source, wait, wait_for_scan},
    };
    use ProfileId::{Ra2, Yuri};
    let server = env::var("RERA21_TEST_HTTPS").unwrap();
    let key = env::var("RERA21_RESOURCE_PUBLIC_KEY").unwrap();
    let fetch = |suffix: &str| {
        let url = format!("{server}/catalog-{suffix}");
        Config::new(&url, &key, "stable")
            .unwrap()
            .fetch(&client(10), &Progress::default())
            .unwrap()
    };
    for suffix in ["mislabeled", "missing-base"] {
        let invalid = fetch(suffix);
        let wrong = invalid.package(Yuri).unwrap();
        assert!(
            wrong
                .download_from(wrong.default_url(), &Progress::default())
                .is_err(),
            "{suffix}"
        );
    }
    let catalog = fetch("bundled");
    assert!(catalog.package(Ra2).is_none());
    for local in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("settings");
        let root = tmp.path().join("local");
        let mut p = page(&base);
        p.open_guide();
        if local {
            source(&root, Ra2);
            p.choose(&root);
            wait_for_scan(&mut p);
        }
        assert_eq!(p.guide.bundled_base(&catalog, Yuri), !local);
        p.discovery = Discovery::Online(Box::new(catalog.clone()), None);
        p.scan_action(Action::PickDownload(Yuri));
        p.scan_action(Action::Download);
        let progress = p.job.as_ref().unwrap().progress.clone();
        p.key("Escape");
        assert!(progress.cancel.load(Relaxed));
        assert!(store::entries(&base).unwrap().is_empty());
        p.scan_action(Action::Download);
        let Some(Outcome::Start(Yuri, roots, _)) = wait(&mut p) else {
            panic!("{:?}", p.status)
        };
        assert_eq!(roots.len(), 2);
        assert_eq!(store::entries(&base).unwrap().len(), 2);
        assert_eq!(store::saved_in(&base, Some("ra2")).unwrap().1, roots[1..]);
        assert_eq!(store::saved_in(&base, Some("yuri")).unwrap().1, roots);
        if local {
            assert_eq!(roots[1], root.canonicalize().unwrap());
        }
    }
}

#[test]
#[ignore = "uses the signed loopback HTTPS fixture"]
fn loopback_signed_catalog_combined_expansion_retains_patch_on_reopen() {
    use super::super::{
        Action, Discovery, Outcome,
        tests::{page, wait},
    };
    use crate::library::Library;
    use ProfileId::{Ra2, Yuri};

    let server = env::var("RERA21_TEST_HTTPS").unwrap();
    let key = env::var("RERA21_RESOURCE_PUBLIC_KEY").unwrap();
    let url = format!("{server}/catalog-both");
    let catalog = Config::new(&url, &key, "stable")
        .unwrap()
        .fetch(&client(10), &Progress::default())
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let mut p = page(base);
    p.zh = false;
    p.open_guide();
    assert!(p.guide.can_offer(&catalog, Ra2));
    assert!(p.guide.can_offer(&catalog, Yuri));
    p.discovery = Discovery::Online(Box::new(catalog), None);
    p.scan_action(Action::PickDownload(Yuri));
    assert!(p.guide.download_url(Ra2).is_empty());
    let default_url = format!("{server}/complete.zip");
    assert_eq!(p.guide.download_url(Yuri), default_url);

    // A replacement URL may supply only the expansion. Never commit an
    // incomplete pair or silently fetch a second package.
    p.scan_action(Action::DownloadField(Yuri));
    p.input(&format!("{server}/yuri.zip"));
    p.scan_action(Action::Download);
    assert!(wait(&mut p).is_none());
    assert!(matches!(&p.status, Some((s, true)) if s.starts_with(store::MISSING_BASE)));
    assert!(store::entries(base).unwrap().is_empty());

    p.scan_action(Action::ResetDownload(Yuri));
    assert_eq!(p.guide.download_url(Yuri), default_url);
    p.scan_action(Action::Download);
    let Some(Outcome::Start(Yuri, roots, library)) = wait(&mut p) else {
        panic!("{:?}", p.status);
    };
    assert_eq!(library.read("test.ini").unwrap(), b"patch");
    let (_, expansion) = store::saved_in(base, Some("yuri")).unwrap();
    let (_, classic) = store::saved_in(base, Some("ra2")).unwrap();
    assert_eq!(expansion, roots);
    assert_eq!(classic, roots[1..]);
    assert!(roots[0].join("expandmd01.mix").is_file());
    assert!(!roots[1].join("expandmd01.mix").exists());
    let yuri = Library::open(&expansion, "yuri").unwrap();
    let ra2 = Library::open(&classic, "ra2").unwrap();
    assert_eq!(yuri.read("test.ini").unwrap(), b"patch");
    assert_eq!(ra2.read("test.ini").unwrap(), b"hello");
}

#[test]
#[ignore = "uses the signed loopback HTTPS fixture"]
fn loopback_signed_catalog() {
    let server = env::var("RERA21_TEST_HTTPS").unwrap();
    let key = env::var("RERA21_RESOURCE_PUBLIC_KEY").unwrap();
    let agent = client(10);
    let progress = Progress::default();
    let load_fixture = |suffix: &str| {
        let url = format!("{server}/catalog{suffix}");
        Config::new(&url, &key, "stable")
            .unwrap()
            .fetch(&agent, &progress)
    };
    for suffix in [
        "-tampered",
        "-bad-signature",
        "-bad-channel",
        "-bad-version",
        "-expired",
        "-http",
        "-redirect",
        "-oversize",
        "-malformed",
    ] {
        assert!(load_fixture(suffix).is_err(), "{suffix}");
    }
    for suffix in [
        "-corrupt",
        "-truncated",
        "-extra",
        "-missing",
        "-wrong-size",
        "-redirect-package",
    ] {
        let catalog = load_fixture(suffix).unwrap();
        let pack = catalog.package(ProfileId::Ra2).unwrap();
        assert!(
            pack.download_with(&agent, pack.default_url(), &progress)
                .is_err(),
            "{suffix}"
        );
        assert_eq!(progress.bytes.load(Relaxed), 0);
    }

    // The first mirror has a same-size broken ZIP. Only the valid fallback
    // counts toward the finished progress, for both profiles.
    let catalog = load_fixture("").unwrap();
    let base = tempfile::tempdir().unwrap();
    let mut expected = 0;
    for profile in [ProfileId::Ra2, ProfileId::Yuri] {
        let package = catalog.package(profile).unwrap();
        let (file, has_base) = package
            .download_with(&agent, package.default_url(), &progress)
            .unwrap();
        assert_eq!(has_base, profile == ProfileId::Ra2);
        expected += package.bytes;
        assert_eq!(progress.bytes.load(Relaxed), expected);
        assert!(!progress.downloading.load(Relaxed));
        let request = store::Request::Import(file.path().to_owned());
        store::prepare(base.path(), profile, request, &Progress::default())
            .unwrap()
            .commit(base.path())
            .unwrap();
    }
    let entries = fs::read_to_string(base.path().join("sources.json")).unwrap();
    assert!(!entries.contains("https://"));
    assert_eq!(
        store::saved_in(base.path(), Some("yuri")).unwrap().1.len(),
        2
    );
}
