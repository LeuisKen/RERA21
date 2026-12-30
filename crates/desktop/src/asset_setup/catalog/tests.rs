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
    let mislabeled = fetch("mislabeled");
    assert!(
        mislabeled
            .package(Yuri)
            .unwrap()
            .download(&Progress::default())
            .is_err()
    );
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
        assert!(pack.download_with(&agent, &progress).is_err(), "{suffix}");
        assert_eq!(progress.bytes.load(Relaxed), 0);
    }

    // The first mirror has a same-size broken ZIP. Only the valid fallback
    // counts toward the finished progress, for both profiles.
    let catalog = load_fixture("").unwrap();
    let base = tempfile::tempdir().unwrap();
    let mut expected = 0;
    for profile in [ProfileId::Ra2, ProfileId::Yuri] {
        let package = catalog.package(profile).unwrap();
        let file = package.download_with(&agent, &progress).unwrap();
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
