//! Fingerprint the inputs used to open a LAN battlefield. Do not hash the
//! installation directory, saved preferences, language packs or menu assets.
use super::{
    Config, Ini, Library, Sections, generated, load_art_sections_optional, load_rules_sections,
    skirmish_ai,
};
use rera21_profiles::seats::RandomMap;
use sha2::{Digest, Sha256};

fn field(hash: &mut Sha256, data: &[u8]) {
    hash.update((data.len() as u64).to_le_bytes());
    hash.update(data);
}

// Sections is a BTreeMap, but each section is a sequence, including repeated
// keys. The order of those rows determines type indices and AI script actions.
fn sections(hash: &mut Sha256, data: &Sections) {
    hash.update((data.len() as u64).to_le_bytes());
    for (name, entries) in data {
        field(hash, name.as_bytes());
        hash.update((entries.len() as u64).to_le_bytes());
        for (key, value) in entries {
            field(hash, key.as_bytes());
            field(hash, value.as_bytes());
        }
    }
}

pub(crate) fn digest(lib: &mut Library, cfg: &Config) -> Result<[u8; 32], String> {
    let profile = lib.profile().name();
    if !cfg.profile.eq_ignore_ascii_case(profile) || cfg.campaign {
        return Err("LAN game profile mismatch".into());
    }
    let mut hash = Sha256::new();
    hash.update(b"rera21-lan-scenario-v1\0");
    field(&mut hash, profile.as_bytes());
    sections(&mut hash, &load_rules_sections(lib, profile)?);
    sections(
        &mut hash,
        &load_art_sections_optional(lib, profile).unwrap_or_default(),
    );

    let name = cfg.map.trim();
    let map;
    let theater = if generated::parse(name).is_some() {
        // The canonical recipe contains its generator version and seed. Include
        // its local budget and theater inputs without rolling the whole map twice.
        hash.update(b"generated\0");
        field(&mut hash, name.as_bytes());
        let recipe = RandomMap::parse(name);
        if recipe.is_some() {
            let budget = if profile == "ra2" {
                "rmg.ini"
            } else {
                "rmgmd.ini"
            };
            field(&mut hash, &lib.read(budget).unwrap_or_default());
        }
        map = Ini::default();
        if recipe.is_some_and(|r| r.snow) {
            "SNOW"
        } else {
            "TEMPERATE"
        }
    } else {
        hash.update(b"authored\0");
        let bytes = lib.read(name)?;
        field(&mut hash, &bytes);
        map = Ini::parse(&bytes)?;
        map.get("Map", "Theater").ok_or("map missing Theater")?
    };
    let terrain = crate::terrain::theater_ini_name(theater, profile)?;
    field(&mut hash, &lib.read(terrain)?);
    let mut ai = Sections::new();
    skirmish_ai::attach(lib, profile, &map, &mut ai);
    sections(&mut hash, &ai);
    Ok(hash.finalize().into())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::library::ProfileId;
    use std::{fs, path::Path};

    fn fixture(root: &Path) {
        // Minimal, valid single-entry archive. Simulation inputs are loose.
        let mut archive = vec![1, 0, 1, 0, 0, 0];
        archive.extend_from_slice(&rera21_assets::mix::hash_filename("stub.bin").to_le_bytes());
        archive.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, 42]);
        for file in ProfileId::Yuri.runtime_archives() {
            fs::write(root.join(file), &archive).unwrap();
        }
        for (file, contents) in [
            ("sample.map", "[Map]\nTheater=TEMPERATE\n"),
            ("temperat.ini", "[General]\nClearTile=1\n"),
            ("temperatmd.ini", "[General]\nClearTile=1\n"),
            ("rules.ini", "[VehicleTypes]\n0=A\n1=B\n"),
            ("rulesmd.ini", "[VehicleTypes]\n0=A\n1=B\n"),
            ("art.ini", "[A]\nFoundation=2x2\n"),
            ("artmd.ini", "[A]\nFoundation=2x2\n"),
            ("ai.ini", "[AITriggerTypes]\nFirst=Classic\n"),
            ("aimd.ini", "[AITriggerTypes]\nFirst=Alpha\n"),
        ] {
            fs::write(root.join(file), contents).unwrap();
        }
    }

    fn fingerprint(root: &Path, profile: &str, map: &str) -> [u8; 32] {
        let mut lib = Library::open(&[root.to_owned()], profile).unwrap();
        let cfg = crate::config::parse_from(
            ["--profile", profile, "--map", map].map(str::to_owned),
            None,
        )
        .unwrap();
        digest(&mut lib, &cfg).unwrap()
    }

    #[test]
    fn matched_content_is_path_independent_and_order_sensitive() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let root = second.path();
        fixture(first.path());
        fixture(root);
        let original = fingerprint(first.path(), "yuri", "sample.map");
        let classic = fingerprint(root, "ra2", "sample.map");
        assert_eq!(original, fingerprint(root, "yuri", "sample.map"));
        for (file, replacement) in [
            ("rulesmd.ini", "[VehicleTypes]\n1=B\n0=A\n"),
            ("artmd.ini", "[A]\nFoundation=3x3\n"),
            ("aimd.ini", "[AITriggerTypes]\nFirst=Beta\n"),
            ("temperatmd.ini", "[General]\nClearTile=2\n"),
        ] {
            fs::write(root.join(file), replacement).unwrap();
            assert_ne!(original, fingerprint(root, "yuri", "sample.map"), "{file}");
            assert_eq!(classic, fingerprint(root, "ra2", "sample.map"), "{file}");
            fs::copy(first.path().join(file), root.join(file)).unwrap();
        }
        fs::write(
            root.join("sample.map"),
            "[Map]\nTheater=TEMPERATE\n[Waypoints]\n0=1001\n",
        )
        .unwrap();
        assert_ne!(original, fingerprint(root, "yuri", "sample.map"));
        let recipe = RandomMap::new(12, 42).name();
        let generated = fingerprint(root, "yuri", &recipe);
        assert_ne!(
            generated,
            fingerprint(root, "yuri", &RandomMap::new(12, 43).name())
        );
        fs::write(root.join("rmgmd.ini"), "[General]\nMaxTrees=25\n").unwrap();
        assert_ne!(generated, fingerprint(root, "yuri", &recipe));
    }
}
