//! Native resource library: mount player-selected directories, seek MIX fragments.
//!
//! Directory loose files beat archive hits. MIX indexes use
//! [`rera21_assets::archive::Archive`] with bounded header reads only — packages
//! are never loaded whole into memory.

mod player;

use rera21_assets::archive::{Archive, Location};
use rera21_assets::ini::Ini;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const HEADER_PREFIX: usize = 787_000;
const MAX_BYTES: usize = 1 << 30;
const MAX_LOGICAL_PATH: usize = 2048;
const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 10_000;
const MAX_READ: usize = 64 * 1024 * 1024;
const MAX_CAMPAIGN_JSON: usize = 1024 * 1024;
const MAX_CAMPAIGN_ENTRIES: usize = 4096;

const LOOSE_EXT: &[&str] = &[
    "map", "mpr", "yrm", "ini", "pal", "shp", "sha", "vxl", "hva", "tem", "sno", "urb", "ubn",
    "lun", "des", "tmp", "pcx", "csf", "fnt", "idx", "bag", "wav", "pkt", "bik",
];

const RA2_NESTED: &[&str] = &[
    "audio.mix",
    "speech.mix",
    "cache.mix",
    "load.mix",
    "local.mix",
    "neutral.mix",
    "conquer.mix",
    "generic.mix",
    "isogen.mix",
    "cameo.mix",
];

const TERRAIN_NESTED_RA2: &[&str] = &[
    "isotemp.mix",
    "temperat.mix",
    "isosnow.mix",
    "snow.mix",
    "isourb.mix",
    "urban.mix",
];

const TERRAIN_NESTED_YURI: &[&str] = &[
    "isotemmd.mix",
    "isosnomd.mix",
    "snowmd.mix",
    "isourbmd.mix",
    "isoubnmd.mix",
    "isoubn.mix",
    "urbann.mix",
    "isodesmd.mix",
    "isodes.mix",
    "desert.mix",
    "isolunmd.mix",
    "isolun.mix",
    "lunar.mix",
    "isotemp.mix",
    "temperat.mix",
    "isosnow.mix",
    "snow.mix",
    "isourb.mix",
    "urban.mix",
];

const RA2_BASE: &[&str] = &["language.mix", "ra2.mix", "multi.mix"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProfileId {
    Ra2,
    Yuri,
}

impl ProfileId {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "ra2" => Some(Self::Ra2),
            "yuri" => Some(Self::Yuri),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ra2 => "ra2",
            Self::Yuri => "yuri",
        }
    }

    pub(crate) fn required(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => rera21_profiles::classic::RA2.module.required_local_archives,
            Self::Yuri => {
                rera21_profiles::classic::YURI
                    .module
                    .required_local_archives
            }
        }
    }

    fn prefer(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &[],
            Self::Yuri => &["expandmd01.mix", "localmd.mix", "loadmd.mix"],
        }
    }

    fn nested_prefer(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &[],
            Self::Yuri => &["localmd.mix", "loadmd.mix"],
        }
    }

    fn base(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &[],
            Self::Yuri => RA2_BASE,
        }
    }

    fn extras(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &[],
            Self::Yuri => &[
                "ui.mix",
                "ini.mix",
                "build-gen.mix",
                "anims.mix",
                "vxl.mix",
                "strings.mix",
                "cameo.mix",
                "isotemmd.mix",
                "isotemp.mix",
                "temperat.mix",
                "tem.mix",
            ],
        }
    }

    fn terrain_nested(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => TERRAIN_NESTED_RA2,
            Self::Yuri => TERRAIN_NESTED_YURI,
        }
    }

    fn nested_for(self, pack: &str) -> &'static [&'static str] {
        match (self, pack) {
            (Self::Ra2, "language.mix" | "ra2.mix") => RA2_NESTED,
            (Self::Yuri, "langmd.mix") => &["audiomd.mix", "speecmd.mix", "speechmd.mix"],
            (Self::Yuri, "ra2md.mix") => &[
                "cachemd.mix",
                "ntrlmd.mix",
                "conqmd.mix",
                "genermd.mix",
                "isogenmd.mix",
                "cameomd.mix",
            ],
            (Self::Yuri, "language.mix" | "ra2.mix") => RA2_NESTED,
            _ => &[],
        }
    }

    fn allow_md(self) -> bool {
        matches!(self, Self::Yuri)
    }

    fn map_exts(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &["map", "mpr"],
            Self::Yuri => &["map", "mpr", "yrm"],
        }
    }

    /// Base-pack skirmish catalog: one pkt per profile (never cross-read).
    fn missions_pkt(self) -> &'static str {
        match self {
            Self::Ra2 => "missions.pkt",
            Self::Yuri => "missionsmd.pkt",
        }
    }

    /// Catalog INIs for `maps()`: mpmaps(md)/multimd per card, plus mission* for campaign.
    fn map_catalog_inis(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &["mpmaps.ini", "multimd.ini", "mission.ini"],
            Self::Yuri => &[
                "mpmapsmd.ini",
                "mpmaps.ini",
                "multimd.ini",
                "missionmd.ini",
                "mission.ini",
            ],
        }
    }

    /// Rules INI load order: RA2 prefers classic, Yuri prefers md; missing falls through.
    fn rules_ini_names(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &["rules.ini", "rulesmd.ini"],
            Self::Yuri => &["rulesmd.ini", "rules.ini"],
        }
    }

    /// Art INI load order: same classic/md priority as rules.
    fn art_ini_names(self) -> &'static [&'static str] {
        match self {
            Self::Ra2 => &["art.ini", "artmd.ini"],
            Self::Yuri => &["artmd.ini", "art.ini"],
        }
    }

    /// Cue 55 / radar-event edition follows the open profile, not which INI files exist.
    fn uses_yuri_radar_events(self) -> bool {
        matches!(self, Self::Yuri)
    }
}

/// Authorized campaign map metadata from `campaign.json` (CRC checked on read).
#[derive(Clone, Debug)]
struct CampaignMeta {
    size: u64,
    crc32: u32,
}

#[derive(Debug)]
struct DiskFile {
    path: PathBuf,
    size: u64,
}

#[derive(Debug)]
struct Source {
    path: PathBuf,
}

#[derive(Debug)]
struct LooseEntry {
    path: PathBuf,
    size: u64,
    name: String,
}

/// Mounted game-data roots with ordered MIX indexes and directory overrides.
#[derive(Debug)]
pub struct Library {
    pub(crate) movie_audio: Option<crate::audio::MoviePort>,
    player_name: std::sync::OnceLock<String>,
    archive: Archive,
    sources: Vec<Source>,
    loose: HashMap<String, LooseEntry>,
    by_name: HashMap<String, DiskFile>,
    mounted: HashSet<String>,
    profile: ProfileId,
    /// Logical path → expected size/crc/archive for authorized campaign maps.
    campaign_meta: HashMap<String, CampaignMeta>,
    /// Full logical paths from player-authorized `campaign.json`.
    campaign_maps: Vec<String>,
}

fn action_lines_enabled(options: &Ini) -> bool {
    let raw = options
        .get("Options", "UnitActionLines")
        .unwrap_or("")
        .trim();
    !(raw.eq_ignore_ascii_case("no") || raw.eq_ignore_ascii_case("false") || raw == "0")
}

#[test]
fn unit_action_lines_default_to_visible_and_accept_profile_overrides() {
    for (value, visible) in [
        ("No", false),
        ("FALSE", false),
        ("0", false),
        ("Yes", true),
        ("", true),
        ("unknown", true),
    ] {
        let text = format!("[Options]\nUnitActionLines={value}\n");
        assert_eq!(
            action_lines_enabled(&Ini::parse(text.as_bytes()).unwrap()),
            visible
        );
    }
    assert!(action_lines_enabled(
        &Ini::parse(b"[Other]\nUnitActionLines=no\n").unwrap()
    ));
}

impl Library {
    /// Unmounted shell used only while choosing data. No filesystem access.
    pub(crate) fn empty(profile: ProfileId) -> Self {
        Self {
            movie_audio: None,
            player_name: Default::default(),
            archive: Archive::default(),
            sources: Vec::new(),
            loose: HashMap::new(),
            by_name: HashMap::new(),
            mounted: HashSet::new(),
            profile,
            campaign_meta: HashMap::new(),
            campaign_maps: Vec::new(),
        }
    }

    /// Open one or more player-selected resource directories for `profile` (`ra2` / `yuri`).
    ///
    /// Side chrome defaults to Allied (`sidec01`); theater packs use profile MIX order.
    pub fn open(roots: &[PathBuf], profile: &str) -> Result<Self, String> {
        let profile =
            ProfileId::parse(profile).ok_or_else(|| format!("unknown profile: {profile}"))?;
        if roots.is_empty() {
            return Err("no resource roots".into());
        }

        let mut by_name: HashMap<String, DiskFile> = HashMap::new();
        let mut loose: HashMap<String, LooseEntry> = HashMap::new();
        let mut limits = WalkLimits::default();

        for root in roots {
            walk_root(root, &mut by_name, &mut loose, &mut limits)?;
        }

        let mut lib = Self {
            loose,
            by_name,
            ..Self::empty(profile)
        };

        for name in profile.prefer() {
            lib.mount_top(name)?;
        }
        for name in profile.required() {
            if !lib.mount_top(name)? {
                return Err(format!("missing required pack: {name}"));
            }
            let nested = profile.nested_for(name);
            if !nested.is_empty() {
                lib.mount_nested(nested)?;
            }
        }
        if !profile.nested_prefer().is_empty() {
            lib.mount_nested(profile.nested_prefer())?;
        }
        for name in profile.base() {
            let _ = lib.mount_top(name)?;
            let nested = profile.nested_for(name);
            if !nested.is_empty() {
                lib.mount_nested(nested)?;
            }
        }
        for name in profile.extras() {
            let _ = lib.mount_top(name)?;
        }

        // Remaining top-level MIX (not side chrome) in a stable order. Both games
        // use the same names for different films, so an expansion's own packs
        // come before the ones it shares with the base game.
        let mut pending: Vec<String> = lib
            .by_name
            .keys()
            .filter(|k| k.ends_with(".mix"))
            .cloned()
            .collect();
        pending.sort_by_cached_key(|key| (!is_md_pack(key), key.clone()));
        for key in pending {
            if lib.mounted.contains(&key) {
                continue;
            }
            if is_side_mix(&key) {
                continue;
            }
            if !profile.allow_md() && is_md_pack(&key) {
                continue;
            }
            let _ = lib.mount_top(&key)?;
        }

        if !profile.terrain_nested().is_empty() {
            lib.mount_nested(profile.terrain_nested())?;
        }

        // Default side = 0 → sidec01 (Allied) when faction is unset/0.
        lib.mount_side("sidec01.mix")?;

        let prefer_mounted: Vec<&str> = profile
            .prefer()
            .iter()
            .copied()
            .filter(|n| lib.mounted.contains(&n.to_ascii_lowercase()))
            .collect();
        if !prefer_mounted.is_empty() {
            lib.archive.promote(&prefer_mounted);
        }

        lib.load_campaign_maps()?;

        Ok(lib)
    }

    /// Switch side chrome for `faction`: 0 Allied (`sidec01`), 1 Soviet
    /// (`sidec02`), 2 Yuri (`sidec02` plus `sidec02md` for `radary.shp` /
    /// `radaryuri.pal`).
    ///
    /// Reuses the existing disk index and already-mounted packages — does not
    /// rescan roots. Missing packs are skipped. Active side packs are promoted
    /// after profile prefer packs so player expansions keep priority; callers
    /// may switch back and forth.
    pub fn select_side(&mut self, faction: u8) -> Result<(), String> {
        match faction {
            0 => {
                self.mount_side("sidec01.mix")?;
            }
            1 => {
                self.mount_side("sidec02.mix")?;
            }
            2 => {
                // Yuri: sidec02md first (radar chrome), then sidec02.
                self.mount_side("sidec02md.mix")?;
                self.mount_side("sidec02.mix")?;
            }
            _ => return Err(format!("unknown faction: {faction}")),
        }

        let mut promote: Vec<&str> = self
            .profile
            .prefer()
            .iter()
            .copied()
            .filter(|n| self.mounted.contains(&n.to_ascii_lowercase()))
            .collect();
        match faction {
            2 => {
                if self.mounted.contains("sidec02md.mix") {
                    promote.push("sidec02md.mix");
                }
                if self.mounted.contains("sidec02.mix") {
                    promote.push("sidec02.mix");
                }
            }
            1 => {
                if self.mounted.contains("sidec02.mix") {
                    promote.push("sidec02.mix");
                }
            }
            0 => {
                if self.mounted.contains("sidec01.mix") {
                    promote.push("sidec01.mix");
                }
            }
            _ => unreachable!(),
        }
        if !promote.is_empty() {
            self.archive.promote(&promote);
        }
        Ok(())
    }

    /// Rules INI priority for this library's profile (RA2: classic first; Yuri: md first).
    pub fn rules_ini_names(&self) -> &'static [&'static str] {
        self.profile.rules_ini_names()
    }

    /// Art INI priority for this library's profile (RA2: classic first; Yuri: md first).
    pub fn art_ini_names(&self) -> &'static [&'static str] {
        self.profile.art_ini_names()
    }

    pub(crate) fn profile(&self) -> ProfileId {
        self.profile
    }

    pub(crate) fn uses_building_drop_for_unfold(&self) -> bool {
        self.profile == ProfileId::Ra2
    }

    /// Whether HUD radar cues use Yuri zero-based Action 55 indexing.
    ///
    /// Bound to the open profile only — presence of `rulesmd.ini` must not decide this.
    pub fn uses_yuri_radar_events(&self) -> bool {
        self.profile.uses_yuri_radar_events()
    }

    fn settings_directory() -> std::io::Result<PathBuf> {
        crate::settings::directory().ok_or_else(|| std::io::Error::other("Missing settings folder"))
    }

    // Store per-profile overrides outside the mounted game data. A missing
    // override inherits the player's existing [Options] ShowHidden setting.
    fn hidden_path(&self) -> std::io::Result<PathBuf> {
        Ok(Self::settings_directory()?.join(match self.profile {
            ProfileId::Ra2 => "show-hidden.ini",
            ProfileId::Yuri => "show-hidden-md.ini",
        }))
    }

    pub(crate) fn hidden_preference(&self) -> Option<bool> {
        let data = std::fs::read(self.hidden_path().ok()?).ok()?;
        let ini = Ini::parse(&data).ok()?;
        match ini
            .get("Options", "ShowHidden")?
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "yes" | "true" | "on" | "1" => Some(true),
            "no" | "false" | "off" | "0" => Some(false),
            _ => None,
        }
    }

    pub(crate) fn save_hidden_preference(&self, enabled: bool) -> std::io::Result<()> {
        let path = self.hidden_path()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let value = if enabled { "yes" } else { "no" };
        std::fs::write(&temp, format!("[Options]\nShowHidden={value}\n"))?;
        std::fs::rename(temp, path)
    }

    pub(crate) fn keyboard_file(&self) -> &'static str {
        match self.profile {
            ProfileId::Ra2 => "keyboard.ini",
            ProfileId::Yuri => "keyboardmd.ini",
        }
    }

    fn settings_file(&self) -> &'static str {
        match self.profile {
            ProfileId::Ra2 => "ra2.ini",
            ProfileId::Yuri => "ra2md.ini",
        }
    }

    /// The active profile determines the settings file, even in mixed asset roots.
    pub(crate) fn profile_settings(&self) -> Option<Ini> {
        self.read(self.settings_file())
            .ok()
            .and_then(|data| Ini::parse(&data).ok())
    }

    pub(crate) fn unit_action_lines(&self) -> bool {
        self.profile_settings()
            .is_none_or(|ini| action_lines_enabled(&ini))
    }

    /// Read a logical asset by name (directory loose files win over MIX).
    ///
    /// Prefers the full normalized logical path in the archive. Campaign paths
    /// never fall back to basename (adjacent same-name files are not package
    /// content). Non-campaign paths may fall back to basename. Authorized
    /// campaign maps verify size and CRC-32 on read.
    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let key =
            normalize_logical_path(name).ok_or_else(|| format!("invalid asset name: {name}"))?;

        let bytes = if !key.contains('/') {
            if let Some(hit) = self.loose.get(&key) {
                read_file_range(&hit.path, 0, hit.size)?
            } else {
                self.read_archive_bytes(&key, name)?
            }
        } else {
            self.read_archive_bytes(&key, name)?
        };

        if let Some(expected) = self.campaign_meta.get(&key) {
            if bytes.len() as u64 != expected.size {
                return Err(format!(
                    "campaign map size mismatch: {key} declared {} got {}",
                    expected.size,
                    bytes.len()
                ));
            }
            let actual = crc32_ieee(&bytes);
            if actual != expected.crc32 {
                return Err(format!(
                    "campaign map crc32 mismatch: {key} declared {} got {actual}",
                    expected.crc32
                ));
            }
        }
        Ok(bytes)
    }

    /// Read just the fixed prefix of a sprite and the size of its source entry.
    /// Keep the loose-file precedence and size checks of a full asset read.
    pub(crate) fn sprite_header(&self, name: &str) -> Option<([u8; 8], usize)> {
        let key = normalize_logical_path(name)?;
        if self.campaign_meta.contains_key(&key) {
            let bytes = self.read(name).ok()?;
            return Some((bytes.get(..8)?.try_into().ok()?, bytes.len()));
        }
        let (path, offset, len) =
            if let Some(hit) = self.loose.get(&key).filter(|_| !key.contains('/')) {
                (&hit.path, 0, usize::try_from(hit.size).ok()?)
            } else {
                let loc = self.locate_in_archive(&key)?;
                (
                    &self.sources.get(loc.source as usize)?.path,
                    loc.offset as u64,
                    loc.len,
                )
            };
        if !(8..=MAX_READ.min(MAX_BYTES)).contains(&len) {
            return None;
        }
        let bytes = read_file_range(path, offset, 8).ok()?;
        Some((bytes.try_into().ok()?, len))
    }

    pub(crate) fn loose_sample(&self, normalized: &str) -> bool {
        self.loose.contains_key(normalized)
    }

    /// Physical region for a streamed audio source, respecting loose overrides.
    pub(crate) fn audio_region(&self, name: &str) -> Option<(PathBuf, u64, u64)> {
        let key = normalize_logical_path(name)?;
        if let Some(entry) = self.loose.get(&key) {
            return Some((entry.path.clone(), 0, entry.size));
        }
        let loc = self.locate_in_archive(&key)?;
        Some((
            self.sources.get(loc.source as usize)?.path.clone(),
            loc.offset as u64,
            loc.len as u64,
        ))
    }

    /// True when a logical name resolves to a loose file or mounted MIX entry.
    pub fn has(&self, name: &str) -> bool {
        let Some(key) = normalize_logical_path(name) else {
            return false;
        };
        if !key.contains('/') && self.loose.contains_key(&key) {
            return true;
        }
        self.locate_in_archive(&key).is_some()
    }

    /// Loose maps plus catalog enumeration with existence checks.
    ///
    /// Catalogs: profile `missions*.pkt` [MultiMaps], then mpmaps/mission INIs,
    /// plus authorized `campaign.json` full logical paths.
    pub fn maps(&self) -> Vec<String> {
        let mut out: BTreeSet<String> = BTreeSet::new();
        let exts = self.profile.map_exts();

        for entry in self.loose.values() {
            let key = entry.name.to_ascii_lowercase();
            if is_map_name(&key, exts) {
                out.insert(key);
            }
        }

        self.collect_maps_from_ini(self.profile.missions_pkt(), exts, &mut out);

        for ini_name in self.profile.map_catalog_inis() {
            self.collect_maps_from_ini(ini_name, exts, &mut out);
        }

        for path in &self.campaign_maps {
            out.insert(path.clone());
        }

        out.into_iter().collect()
    }

    fn collect_maps_from_ini(&self, ini_name: &str, exts: &[&str], out: &mut BTreeSet<String>) {
        if !self.has(ini_name) {
            return;
        }
        let Ok(bytes) = self.read(ini_name) else {
            return;
        };
        let Ok(ini) = Ini::parse(&bytes) else {
            return;
        };

        if let Some(pairs) = ini.section("MultiMaps") {
            for (key, value) in pairs {
                if !key.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let stem = value.trim();
                if !is_valid_multimap_stem(stem) {
                    continue;
                }
                if let Some(path) = resolve_map_stem(self, stem, exts) {
                    out.insert(path);
                }
            }
        }

        for section in ini.names() {
            let sec = section.to_ascii_lowercase();
            if is_map_name(&sec, exts) && self.has(&sec) {
                out.insert(sec);
            }
            if let Some(pairs) = ini.section(section) {
                for (key, value) in pairs {
                    let candidates = map_value_candidates(key, value);
                    for raw in candidates {
                        if let Some(path) = normalize_map_candidate(self, raw, exts) {
                            out.insert(path);
                        }
                    }
                }
            }
        }
    }

    fn mount_top(&mut self, name: &str) -> Result<bool, String> {
        let key = name.to_ascii_lowercase();
        if self.mounted.contains(&key) {
            return Ok(true);
        }
        if !self.profile.allow_md() && is_md_pack(&key) {
            return Ok(false);
        }
        let Some(file) = self.by_name.get(&key) else {
            return Ok(false);
        };
        if file.size as usize > MAX_BYTES {
            return Err(format!("archive exceeds size limit: {key}"));
        }
        let total_len = file.size as usize;
        let prefix = read_file_range(&file.path, 0, file.size.min(HEADER_PREFIX as u64))?;
        let source = self.sources.len() as u32;
        self.sources.push(Source {
            path: file.path.clone(),
        });
        self.archive
            .mount(source, 0, &key, &prefix, total_len)
            .map_err(|e| format!("failed to mount {key}: {e}"))?;
        self.mounted.insert(key);
        Ok(true)
    }

    fn mount_nested(&mut self, names: &[&str]) -> Result<(), String> {
        for name in names {
            let key = name.to_ascii_lowercase();
            if self.mounted.contains(&key) {
                continue;
            }
            if !self.profile.allow_md() && is_md_pack(&key) {
                continue;
            }
            let Some(loc) = self.archive.locate(&key) else {
                continue;
            };
            if loc.len > MAX_BYTES {
                return Err(format!("archive exceeds size limit: {key}"));
            }
            let source = self
                .sources
                .get(loc.source as usize)
                .ok_or_else(|| format!("nested source missing: {key}"))?;
            let take = (loc.len as u64).min(HEADER_PREFIX as u64);
            let prefix = read_file_range(&source.path, loc.offset as u64, take)?;
            self.archive
                .mount(loc.source, loc.offset, &key, &prefix, loc.len)
                .map_err(|e| format!("failed to mount {key}: {e}"))?;
            self.mounted.insert(key);
        }
        Ok(())
    }

    fn mount_side(&mut self, name: &str) -> Result<(), String> {
        let _ = self.mount_top(name)?;
        self.mount_nested(&[name])
    }

    /// Prefer full logical path; non-campaign may fall back to basename. Campaign
    /// paths never use basename (avoids adjacent same-name loose/pack confusion).
    fn locate_in_archive(&self, key: &str) -> Option<Location> {
        if let Some(loc) = self.archive.locate(key) {
            return Some(loc);
        }
        if key.starts_with("campaign/") {
            return None;
        }
        let base = basename_key(key);
        if base != key {
            self.archive.locate(&base)
        } else {
            None
        }
    }

    fn read_archive_bytes(&self, key: &str, display: &str) -> Result<Vec<u8>, String> {
        let loc = self
            .locate_in_archive(key)
            .ok_or_else(|| format!("asset not found: {display}"))?;
        if (loc.len as u64) > MAX_READ as u64 || loc.len > MAX_BYTES {
            return Err(format!("asset exceeds size limit: {display}"));
        }
        let source = self
            .sources
            .get(loc.source as usize)
            .ok_or_else(|| format!("asset source missing: {display}"))?;
        read_file_range(&source.path, loc.offset as u64, loc.len as u64)
    }

    /// Load player-authorized `campaign.json` from the archive only (never a
    /// neighboring loose file). Validates size/crc/package ownership up front;
    /// map body CRC is checked on demand in [`Self::read`].
    fn load_campaign_maps(&mut self) -> Result<(), String> {
        let Some(loc) = self.archive.locate("campaign.json") else {
            return Ok(());
        };
        if loc.len > MAX_CAMPAIGN_JSON {
            return Err(format!("campaign.json exceeds {MAX_CAMPAIGN_JSON} bytes"));
        }
        let source = self
            .sources
            .get(loc.source as usize)
            .ok_or_else(|| "campaign.json source missing".to_string())?;
        let raw = read_file_range(&source.path, loc.offset as u64, loc.len as u64)?;
        let doc: Value =
            serde_json::from_slice(&raw).map_err(|e| format!("campaign.json invalid JSON: {e}"))?;
        let obj = doc
            .as_object()
            .ok_or_else(|| "campaign.json unknown type".to_string())?;
        match obj.get("kind").and_then(Value::as_str) {
            Some("base") => {}
            Some(other) => {
                return Err(format!("campaign.json unknown kind: {other}"));
            }
            None => {
                return Err(format!(
                    "campaign.json unknown kind: {}",
                    obj.get("kind")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "null".into())
                ));
            }
        }
        let entries = obj
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| "campaign.json entries must be an array".to_string())?;
        if entries.len() > MAX_CAMPAIGN_ENTRIES {
            return Err(format!(
                "campaign.json entry count exceeds {MAX_CAMPAIGN_ENTRIES}"
            ));
        }

        let expect_archive = loc.archive.clone();
        let expect_source = loc.source;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut meta = HashMap::new();

        for entry in entries {
            let entry = entry
                .as_object()
                .ok_or_else(|| "campaign.json entry invalid".to_string())?;
            let Some(path_raw) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            let Some(path) = normalize_logical_path(path_raw) else {
                continue;
            };
            if !is_campaign_map_path(&path) {
                continue;
            }
            if !seen.insert(path.clone()) {
                return Err(format!("campaign.json duplicate path: {path}"));
            }
            let size = json_nonneg_int(entry.get("size"))
                .ok_or_else(|| format!("campaign.json size invalid: {path}"))?;
            let expect_crc = json_crc32(entry.get("crc32"))
                .ok_or_else(|| format!("campaign.json crc32 invalid: {path}"))?;

            // Archive-only locate by full logical path — never basename / loose.
            let map_loc = self
                .archive
                .locate(&path)
                .ok_or_else(|| format!("campaign map missing: {path}"))?;
            if map_loc.archive != expect_archive {
                return Err(format!(
                    "campaign map source mismatch: {path} in {}, expected {expect_archive}",
                    map_loc.archive
                ));
            }
            if map_loc.source != expect_source {
                return Err(format!("campaign map source mismatch: {path}"));
            }
            if map_loc.len as u64 != size {
                return Err(format!(
                    "campaign map size mismatch: {path} declared {size} got {}",
                    map_loc.len
                ));
            }

            meta.insert(
                path.clone(),
                CampaignMeta {
                    size,
                    crc32: expect_crc,
                },
            );
            out.push(path);
        }

        self.campaign_meta = meta;
        self.campaign_maps = out;
        Ok(())
    }
}

#[derive(Default)]
struct WalkLimits {
    entries_seen: usize,
}

fn walk_root(
    root: &Path,
    by_name: &mut HashMap<String, DiskFile>,
    loose: &mut HashMap<String, LooseEntry>,
    limits: &mut WalkLimits,
) -> Result<(), String> {
    // Explicit root may be a directory symlink: canonicalize once, then scan
    // the real directory. Internal symlinks are still skipped in walk_dir.
    let root = resolve_root(root)?;
    walk_dir(&root, 0, by_name, loose, limits)
}

fn resolve_root(root: &Path) -> Result<PathBuf, String> {
    let meta = fs::symlink_metadata(root)
        .map_err(|_| format!("resource root not a directory: {}", root.display()))?;
    if meta.file_type().is_symlink() {
        let canon = fs::canonicalize(root).map_err(|e| {
            format!(
                "resource root symlink resolve failed: {}: {e}",
                root.display()
            )
        })?;
        if !is_scannable_dir(&canon) {
            return Err(format!("resource root not a directory: {}", root.display()));
        }
        return Ok(canon);
    }
    if !meta.is_dir() {
        return Err(format!("resource root not a directory: {}", root.display()));
    }
    Ok(root.to_path_buf())
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    by_name: &mut HashMap<String, DiskFile>,
    loose: &mut HashMap<String, LooseEntry>,
    limits: &mut WalkLimits,
) -> Result<(), String> {
    if depth > MAX_DEPTH || limits.entries_seen >= MAX_ENTRIES {
        return Ok(());
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut names: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    names.sort_by_key(|e| e.file_name());

    for entry in names {
        if limits.entries_seen >= MAX_ENTRIES {
            break;
        }
        limits.entries_seen += 1;

        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if file_type.is_symlink() {
            continue;
        }

        let path = entry.path();
        // Refuse path escape relative to the walk (symlinks already skipped).
        if path_has_traversal_component(&path) {
            continue;
        }

        if file_type.is_dir() {
            walk_dir(&path, depth + 1, by_name, loose, limits)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }

        let basename = match entry.file_name().into_string() {
            Ok(s) => s,
            Err(_) => continue,
        };
        let key = basename.to_ascii_lowercase();
        if !is_game_data_name(&key) {
            continue;
        }

        let meta = match fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let size = meta.len();
        if size as usize > MAX_BYTES {
            continue;
        }
        // Trimmed installs keep zero-byte placeholders such as maps01.mix. They
        // hold no index and must not hide a real pack found in a later root.
        if size == 0 && file_extension(&key) == Some("mix") {
            continue;
        }

        // First root / first discovery wins (case-insensitive).
        if by_name.contains_key(&key) {
            continue;
        }
        by_name.insert(
            key.clone(),
            DiskFile {
                path: path.clone(),
                size,
            },
        );

        if is_loose_asset(&key) {
            loose.insert(
                key,
                LooseEntry {
                    path,
                    size,
                    name: basename,
                },
            );
        }
    }
    Ok(())
}

fn is_scannable_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn path_has_traversal_component(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn is_game_data_name(name: &str) -> bool {
    let Some(ext) = file_extension(name) else {
        return false;
    };
    ext == "mix" || is_loose_asset(name)
}

fn is_loose_asset(name: &str) -> bool {
    if matches!(name, "subtitle.txt" | "subtitlemd.txt") {
        return true;
    }
    let Some(ext) = file_extension(name) else {
        return false;
    };
    ext != "mix" && LOOSE_EXT.contains(&ext)
}

fn is_map_name(name: &str, exts: &[&str]) -> bool {
    let Some(ext) = file_extension(name) else {
        return false;
    };
    exts.contains(&ext)
}

fn file_extension(name: &str) -> Option<&str> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let (_, ext) = base.rsplit_once('.')?;
    if ext.is_empty() {
        return None;
    }
    Some(ext)
}

fn is_md_pack(name: &str) -> bool {
    // MD pack stems end with "md" or "md" plus digits before ".mix".
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".mix") {
        return false;
    }
    let stem = &lower[..lower.len() - 4];
    if stem.ends_with("md") {
        return true;
    }
    let trimmed = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    trimmed.len() < stem.len() && trimmed.ends_with("md")
}

fn is_side_mix(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("sidec") && lower.ends_with(".mix")
}

fn is_valid_multimap_stem(stem: &str) -> bool {
    if stem.is_empty() {
        return false;
    }
    if stem.contains(['/', '\\', '.']) || stem.contains("..") {
        return false;
    }
    stem.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn resolve_map_stem(lib: &Library, stem: &str, exts: &[&str]) -> Option<String> {
    let lower = stem.to_ascii_lowercase();
    for ext in exts {
        let path = format!("{lower}.{ext}");
        if lib.has(&path) {
            return Some(path);
        }
    }
    // Support extensionless catalog hits when the logical name exists as-is.
    if lib.has(&lower) {
        return Some(lower);
    }
    None
}

fn map_value_candidates<'a>(key: &str, value: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    if key.eq_ignore_ascii_case("scenario") || key.eq_ignore_ascii_case("map") {
        out.push(value.trim());
    } else {
        let trimmed = value.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.ends_with(".map") || lower.ends_with(".mpr") || lower.ends_with(".yrm") {
            out.push(trimmed);
        }
    }
    out
}

fn normalize_map_candidate(lib: &Library, raw: &str, exts: &[&str]) -> Option<String> {
    let key = normalize_logical_path(raw)?;
    let base = basename_key(&key);
    if !is_map_name(&base, exts) {
        // Campaign-style stem without extension is not accepted here; MultiMaps handles stems.
        return None;
    }
    // Prefer full normalized logical path (keeps campaign/all01umd.map intact).
    if key.contains('/') {
        if lib.has(&key) {
            return Some(key);
        }
        // Non-campaign only: basename fallback after full-path miss.
        if !key.starts_with("campaign/") && lib.has(&base) {
            return Some(base);
        }
        return None;
    }
    if lib.has(&base) { Some(base) } else { None }
}

fn is_campaign_map_path(path: &str) -> bool {
    if !path.starts_with("campaign/") {
        return false;
    }
    matches!(file_extension(path), Some("map" | "mpr" | "yrm"))
}

fn json_nonneg_int(value: Option<&Value>) -> Option<u64> {
    let n = value?.as_u64()?;
    Some(n)
}

fn json_crc32(value: Option<&Value>) -> Option<u32> {
    let n = value?.as_u64()?;
    if n > u64::from(u32::MAX) {
        return None;
    }
    Some(n as u32)
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}

pub(crate) fn normalize_logical_path(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > MAX_LOGICAL_PATH || name.contains('\0') {
        return None;
    }
    if name.contains("://") {
        return None;
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' && name.as_bytes()[0].is_ascii_alphabetic() {
        // Drive-letter or scheme-like prefix (http:, file:, …).
        if name.as_bytes().get(2) == Some(&b'/')
            || name.as_bytes().get(2) == Some(&b'\\')
            || name[2..].contains(':')
        {
            return None;
        }
        // `C:foo` style
        return None;
    }
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') || normalized.starts_with("//") {
        return None;
    }
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts.is_empty() {
        return None;
    }
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return None;
        }
    }
    Some(
        parts
            .into_iter()
            .map(|p| p.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join("/"),
    )
}

fn basename_key(key: &str) -> String {
    key.rsplit('/').next().unwrap_or(key).to_string()
}

fn read_file_range(path: &Path, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    if len > MAX_READ as u64 || len as usize > MAX_BYTES {
        return Err("read exceeds size limit".into());
    }
    if path_has_traversal_component(path) {
        return Err("path traversal rejected".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("symlink rejected".into());
    }
    let file_len = meta.len();
    let end = offset
        .checked_add(len)
        .ok_or_else(|| "read range overflow".to_string())?;
    if end > file_len {
        return Err("read range out of bounds".into());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len as usize];
    if len > 0 {
        file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

#[cfg(test)]
mod tests;
