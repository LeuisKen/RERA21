//! Fingerprint the inputs used to open a LAN battlefield. Do not hash the
//! installation directory, saved preferences, language packs or menu assets.
use super::{Config, Library, Sections};
use rera21_match::battle::TerrainAnimation;
use rera21_profiles::seats::RandomMap;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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

/// Only created for a LAN game. Capture the resolved inputs on the loader
/// thread, before the UI mounts the local player's faction-specific assets.
pub(super) struct Inputs {
    hash: Sha256,
    // Some effect lookups originate from hash tables. A sheet can be shared
    // by many clips, so hash each directory once, in logical filename order.
    sheets: BTreeMap<String, usize>,
}

impl Inputs {
    pub(super) fn begin(lib: &Library, cfg: &Config) -> Result<Option<Box<Self>>, String> {
        if cfg.setup.lan_humans == 0 || cfg!(target_arch = "wasm32") {
            return Ok(None);
        }
        let profile = lib.profile().name();
        if !cfg.profile.eq_ignore_ascii_case(profile) || cfg.campaign {
            return Err("LAN game profile mismatch".into());
        }
        let mut hash = Sha256::new();
        hash.update(b"rera21-lan-scenario-v2\0");
        field(&mut hash, profile.as_bytes());
        let name = cfg.map.trim();
        if super::generated::parse(name).is_some() {
            hash.update(b"generated\0");
            field(&mut hash, name.as_bytes());
            if RandomMap::parse(name).is_some() {
                let budget = if profile == "ra2" {
                    "rmg.ini"
                } else {
                    "rmgmd.ini"
                };
                field(&mut hash, &lib.read(budget).unwrap_or_default());
            }
        } else {
            hash.update(b"authored\0");
        }
        Ok(Some(Box::new(Self {
            hash,
            sheets: BTreeMap::new(),
        })))
    }

    pub(super) fn authored(&mut self, bytes: &[u8]) {
        field(&mut self.hash, bytes);
    }

    pub(super) fn generated(&mut self, placements: &Sections) {
        sections(&mut self.hash, placements);
    }

    /// Final rules include the actual buildup and deployment frame counts,
    /// map overrides and reachable AI scripts used by StartRequest.
    pub(super) fn bindings(
        &mut self,
        lib: &Library,
        theater: &str,
        rules: &Sections,
        art: Option<&Sections>,
        animations: &[TerrainAnimation],
    ) -> Result<(), String> {
        let terrain = crate::terrain::theater_ini_name(theater, lib.profile().name())?;
        field(&mut self.hash, &lib.read(terrain)?);
        sections(&mut self.hash, rules);
        if let Some(art) = art {
            sections(&mut self.hash, art);
        } else {
            self.hash.update(0u64.to_le_bytes());
        }
        // A complete animated ore-source cycle can produce a deposit.
        self.hash.update((animations.len() as u64).to_le_bytes());
        for clip in animations {
            self.hash.update(clip.x.to_le_bytes());
            self.hash.update(clip.y.to_le_bytes());
            self.hash.update(clip.frames.to_le_bytes());
        }
        Ok(())
    }

    pub(super) fn sheet(&mut self, file: String, frames: usize) {
        self.sheets.insert(file, frames);
    }

    pub(super) fn lightning_lift(&mut self, lift: u16) {
        self.hash.update(lift.to_le_bytes());
    }

    pub(super) fn ground_effect(&mut self, name: &str, delay: u32, wide: bool) {
        field(&mut self.hash, name.as_bytes());
        self.hash.update(delay.to_le_bytes());
        self.hash.update([u8::from(wide)]);
    }

    pub(super) fn finish(mut self) -> [u8; 32] {
        self.hash.update(b"effect-sheets\0");
        self.hash.update((self.sheets.len() as u64).to_le_bytes());
        for (file, frames) in self.sheets {
            field(&mut self.hash, file.as_bytes());
            self.hash.update((frames as u64).to_le_bytes());
        }
        self.hash.finalize().into()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::super::{
        Ini, generated, load_art_sections_optional, load_rules_sections, skirmish_ai, smudges,
    };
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
        let lib = Library::open(&[root.to_owned()], profile).unwrap();
        let mut cfg = crate::config::parse_from(
            ["--profile", profile, "--map", map].map(str::to_owned),
            None,
        )
        .unwrap();
        assert!(Inputs::begin(&lib, &cfg).unwrap().is_none());
        cfg.setup.lan_humans = 3;
        let mut inputs = Inputs::begin(&lib, &cfg).unwrap().unwrap();
        let ini = if generated::parse(map).is_some() {
            inputs.generated(&Sections::new());
            Ini::default()
        } else {
            let bytes = lib.read(map).unwrap();
            inputs.authored(&bytes);
            Ini::parse(&bytes).unwrap()
        };
        let mut rules = load_rules_sections(&lib, profile).unwrap();
        skirmish_ai::attach(&lib, profile, &ini, &mut rules);
        let art = load_art_sections_optional(&lib, profile).unwrap();
        inputs
            .bindings(&lib, "TEMPERATE", &rules, Some(&art), &[])
            .unwrap();
        let art = Ini::from_sections(&art);
        let mut effects = smudges::Timings::new(&lib, &art, Some(&mut inputs));
        effects.ticks("NUKEBALL");
        inputs.finish()
    }

    #[test]
    fn changed_warhead_delay_is_rejected_but_recolored_pixels_are_compatible() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fixture(root);
        let render = |frames: u8, pixel: u8| {
            let mut bytes = vec![0, 0, 1, 0, 1, 0, frames, 0];
            let offset = 8 + 24 * u32::from(frames);
            for i in 0..u32::from(frames) {
                bytes.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
                bytes.extend_from_slice(&[0; 12]);
                bytes.extend_from_slice(&(offset + i).to_le_bytes());
            }
            bytes.extend(vec![pixel; usize::from(frames)]);
            fs::write(root.join("nukeball.shp"), bytes).unwrap();
            fingerprint(root, "yuri", "sample.map")
        };
        let original = render(6, 5);
        assert_eq!(original, render(6, 7));
        assert_ne!(original, render(7, 5));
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
