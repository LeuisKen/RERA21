//! CLI / environment configuration for the native desktop binary.

use rera21_match::battle::Random;
use rera21_profiles::classic;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const DEFAULT_PROFILE: &str = "yuri";
const DEFAULT_MAP_YURI: &str = "XMP29U2.map";
const DEFAULT_MAP_RA2: &str = "MP29U2.map";
pub(crate) const DEFAULT_SPEED: u32 = 6;
const DEFAULT_FACTION: u8 = 0;
pub(crate) const MAX_SPEED: u32 = 9;
pub(crate) const SPEED_SIX_HZ: u32 = 80;

pub(crate) fn speed_label(level: u32) -> String {
    match level {
        MAX_SPEED => "不限速".to_owned(),
        _ => level.to_string(),
    }
}
const MAX_FACTION: u8 = 2;

/// Default skirmish map for a rules pack (RA2 stock vs Yuri expansion).
pub fn default_map_for_profile(profile: &str) -> &'static str {
    if profile.eq_ignore_ascii_case("ra2") {
        DEFAULT_MAP_RA2
    } else {
        DEFAULT_MAP_YURI
    }
}

/// Wire / lobby sentinel: random country (matches match opening).
pub const RANDOM_COUNTRY: u8 = 10;

/// One skirmish seat: human (row 0, `cpu == 0`) or AI / closed.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Seat {
    /// 0 off (or human on row 0), 1 easy, 2 medium, 3 hard.
    pub cpu: u8,
    /// 0 America .. 9 Yuri, 10 random.
    pub country: u8,
    /// 0..7 fixed colors, 8 random.
    pub color: u8,
    /// 0 random, 1..8 start locations.
    pub start: u8,
    /// 0 none, 1..4 teams.
    pub team: u8,
}

/// Skirmish setup shared by the menu and battle start.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Setup {
    pub credits: u32,
    pub unit_count: u32,
    /// Keep player choices when the shell is recreated after a match.
    pub(crate) skirmish_sliders_initialized: bool,
    /// Setup checkboxes: [0] short/quick game (wired), [1] MCV redeploy,
    /// [2] crates, [3] superweapons, [4] ally-build.
    pub flags: [bool; 5],
    #[serde(default)]
    pub assists: rera21_match::battle::SkirmishAssists,
    pub rows: [Seat; 8],
    /// Explicit `--seed`, or a once-per-start host seed; `None` → CRC32 of map name.
    pub seed: Option<u32>,
}

impl Default for Setup {
    fn default() -> Self {
        let mut rows = [Seat::default(); 8];
        // TODO(compat): unsaved player defaults fix country=America and color=blue.
        // Full replacement needs persisted last-used country/color (and whether a
        // missing prefs file should still force America/blue vs profile defaults).
        rows[0] = Seat {
            cpu: 0,
            country: 0,
            color: 0,
            start: 0,
            team: 0,
        };
        // Seat 1: medium CPU, random country / color; remaining seats closed.
        rows[1] = Seat {
            cpu: 2,
            country: 10,
            color: 8,
            start: 0,
            team: 0,
        };
        Self {
            credits: 10_000,
            unit_count: 10,
            skirmish_sliders_initialized: false,
            // Superweapons are opt-in for a new skirmish.
            flags: [true, true, true, false, true],
            assists: Default::default(),
            rows,
            seed: None,
        }
    }
}

impl Setup {
    /// Map setup row → raw owner side: 0→0, 1→1, 2..=7→4..=9.
    pub fn side_for_row(row: usize) -> u8 {
        match row {
            0 => 0,
            1 => 1,
            2..=7 => (row as u8).saturating_add(2),
            _ => 0,
        }
    }

    /// Resolve `RANDOM_COUNTRY` for enabled seats once from `seed`.
    ///
    /// Each random seat draws `0..=country_count-1` in row order via match
    /// [`Random`]. Fixed picks and closed seats are left unchanged. Does not
    /// mutate `self`.
    pub fn resolve_random_countries(&self, seed: u32, country_count: u8) -> [u8; 8] {
        let cap = country_count.max(1);
        let mut rng = Random::from_seed(seed);
        let mut out = [0u8; 8];
        for (row, seat) in self.rows.iter().enumerate() {
            if !seat_active(row, *seat) {
                out[row] = seat.country;
                continue;
            }
            if seat.country == RANDOM_COUNTRY {
                out[row] = rng.range_inclusive(0, u32::from(cap.saturating_sub(1))) as u8;
            } else {
                out[row] = seat.country;
            }
        }
        out
    }

    /// Write resolved countries onto enabled seats only (closed rows untouched).
    pub fn apply_countries(&mut self, countries: &[u8; 8]) {
        for (row, seat) in self.rows.iter_mut().enumerate() {
            if !seat_active(row, *seat) {
                continue;
            }
            seat.country = countries[row];
        }
    }

    /// Resolved 0..7 color index per raw side (length 10). Closed seats stay `None`.
    ///
    /// Fixed colors are claimed first so an earlier random seat cannot take a
    /// later fixed pick; conflicts and random seats then fill leftover colors
    /// in ascending order.
    pub fn resolved_colors(&self) -> [Option<u8>; 10] {
        let mut out = [None; 10];
        let mut used = [false; 8];
        let mut pending = [false; 8];

        for (row, seat) in self.rows.iter().enumerate() {
            if !seat_active(row, *seat) {
                continue;
            }
            let side = usize::from(Self::side_for_row(row));
            if side >= out.len() {
                continue;
            }
            if seat.color < 8 {
                let color = usize::from(seat.color);
                if !used[color] {
                    used[color] = true;
                    out[side] = Some(seat.color);
                } else {
                    pending[row] = true;
                }
            } else {
                pending[row] = true;
            }
        }

        // TODO(compat): random/conflict seats take ascending leftover color indices.
        // Full replacement needs the recorded random-color draw order, conflict
        // policy when a fixed pick collides, and whether closed seats reserve hues.
        let mut next = 0usize;
        for (row, _) in self.rows.iter().enumerate() {
            if !pending[row] {
                continue;
            }
            let side = usize::from(Self::side_for_row(row));
            if side >= out.len() {
                continue;
            }
            while next < used.len() && used[next] {
                next = next.saturating_add(1);
            }
            if next >= used.len() {
                break;
            }
            used[next] = true;
            out[side] = Some(next as u8);
            next = next.saturating_add(1);
        }
        out
    }

    /// True when `side` shares a non-zero team with the human seat (or is side 0).
    /// Test-only helper for seat/team assertions; production paths use sim diplomacy.
    #[cfg(test)]
    pub fn allied_to_player(&self, side: u8) -> bool {
        if side == 0 {
            return true;
        }
        let player_team = self.rows[0].team;
        if player_team == 0 {
            return false;
        }
        for (row, seat) in self.rows.iter().enumerate() {
            if !seat_active(row, *seat) {
                continue;
            }
            if Self::side_for_row(row) == side {
                return seat.team == player_team;
            }
        }
        false
    }
}

fn seat_active(row: usize, seat: Seat) -> bool {
    row == 0 || seat.cpu > 0
}

/// Multiplayer country pool size for random draws (RA2=9, Yuri=10).
pub fn country_count_for_profile(profile: &str) -> u8 {
    if profile.eq_ignore_ascii_case("ra2") {
        classic::RA2.module.opening.country_count
    } else {
        classic::YURI.module.opening.country_count
    }
}

/// Highest CLI / lobby faction kit for `profile` (RA2 Allied/Soviet only).
pub fn max_faction_for_profile(profile: &str) -> u8 {
    // Yuri country index 9 exists only when the pool includes it.
    if country_count_for_profile(profile) > 9 {
        2
    } else {
        1
    }
}

/// Dropdown length: concrete countries plus one random sentinel row.
pub fn country_dropdown_len(profile: &str) -> usize {
    usize::from(country_count_for_profile(profile)).saturating_add(1)
}

/// Map a country dropdown index onto wire country (`RANDOM_COUNTRY` for last).
pub fn country_from_dropdown(profile: &str, choice: usize) -> u8 {
    let count = country_count_for_profile(profile);
    if (choice as u8) >= count {
        RANDOM_COUNTRY
    } else {
        choice as u8
    }
}

/// Index into flag / name tables (0..=9 countries, 10 = random `???`).
pub fn country_display_index(profile: &str, country: u8) -> usize {
    if country == RANDOM_COUNTRY {
        return 10;
    }
    let count = country_count_for_profile(profile);
    if country < count {
        usize::from(country)
    } else {
        // Out-of-pool (e.g. Yuri on RA2): show random chrome, not a false Yuri pick.
        10
    }
}

/// Wire country is concrete in-pool or the shared random sentinel.
pub fn seat_country_valid(profile: &str, country: u8) -> bool {
    country == RANDOM_COUNTRY || country < country_count_for_profile(profile)
}

/// Map CLI faction side 0/1/2 onto chief seat country America / Russia / Yuri.
fn chief_country_for_faction(faction: u8) -> u8 {
    match faction {
        0 => 0,
        1 => 4,
        2 => 9,
        _ => 0,
    }
}

/// Country index → faction kit (Allied / Soviet / Yuri).
pub fn faction_for_country(country: u8) -> u8 {
    match country {
        0..=3 | 8 => 0,
        4..=7 => 1,
        9 => 2,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Difficulty {
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Difficulty {
    pub fn key(self) -> &'static str {
        match self {
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }
}

/// Parsed launch configuration for the desktop shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    pub profile: String,
    pub map: String,
    pub campaign: bool,
    pub difficulty: Difficulty,
    /// Global variables the previous mission of the campaign left set.
    pub mission_globals: u64,
    pub faction: u8,
    /// Explicit start options and restored games take priority over campaign metadata.
    pub faction_pinned: bool,
    pub speed: u32,
    pub direct: bool,
    pub offscreen: bool,
    pub frames: Option<u32>,
    pub snapshot: Option<PathBuf>,
    pub script: Option<PathBuf>,
    pub setup: Setup,
}

impl Config {
    pub(crate) fn interactive(&self) -> bool {
        !self.offscreen && self.frames.is_none() && self.script.is_none()
    }

    /// Parse process arguments and asset roots (`--assets` / `RERA21_ASSETS` / defaults).
    pub fn parse() -> Result<Self, String> {
        parse_with_profile(
            env::args().skip(1),
            env::var_os("RERA21_ASSETS"),
            env::var("RERA21_PROFILE").ok().as_deref().or_else(|| {
                env::current_exe()
                    .ok()
                    .as_deref()
                    .and_then(launcher_profile)
            }),
        )
        .map(|mut cfg| {
            cfg.setup.assists = crate::settings::load_assists();
            cfg
        })
    }

    /// Match identity seed: recorded `setup.seed`, else CRC32 of the trimmed map name.
    pub fn match_seed(&self) -> u32 {
        self.setup
            .seed
            .unwrap_or_else(|| crc32fast::hash(self.map.trim().as_bytes()))
    }

    /// Interactive local skirmish without `--seed`: install a recordable host seed.
    ///
    /// No-op for campaign, an explicit `--seed`, or `--frames` automation (keeps
    /// the map-hash fallback so unattended playback stays stable).
    pub fn ensure_recordable_skirmish_seed(&mut self, host_seed: u32) {
        if self.campaign || self.setup.seed.is_some() || self.frames.is_some() {
            return;
        }
        self.setup.seed = Some(if host_seed == 0 { 0xC1A1 } else { host_seed });
    }
}

#[cfg(test)]
pub(crate) fn parse_from(
    args: impl IntoIterator<Item = String>,
    assets_env: Option<std::ffi::OsString>,
) -> Result<Config, String> {
    parse_with_profile(args, assets_env, None)
}

fn parse_with_profile(
    args: impl IntoIterator<Item = String>,
    assets_env: Option<std::ffi::OsString>,
    profile_env: Option<&str>,
) -> Result<Config, String> {
    let mut profile = None;
    let mut map = None;
    let mut campaign = false;
    let mut requested_faction = None;
    let mut speed = DEFAULT_SPEED;
    let mut direct = false;
    let mut offscreen = false;
    let mut frames = None;
    let mut snapshot = None;
    let mut script = None;
    let mut seed = None;
    let mut setup = Setup::default();
    let mut assets = Vec::new();
    let mut manage = false;

    let args: Vec<String> = args.into_iter().collect();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "-h" | "--help" => {
                print_help();
                process::exit(0);
            }
            "--campaign" => campaign = true,
            "--direct" => direct = true,
            "--manage-assets" => manage = true,
            "--assets" => {
                i += 1;
                let dir = args
                    .get(i)
                    .ok_or_else(|| "missing --assets value".to_string())?;
                assets.push(parse_assets_dir(dir)?);
            }
            flag if flag.starts_with("--assets=") => {
                assets.push(parse_assets_dir(&flag["--assets=".len()..])?);
            }
            "--profile" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --profile value".to_string())?;
                profile = Some(parse_profile(value)?);
            }
            flag if flag.starts_with("--profile=") => {
                profile = Some(parse_profile(&flag["--profile=".len()..])?);
            }
            "--map" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --map value".to_string())?;
                map = Some(parse_map(value)?);
            }
            flag if flag.starts_with("--map=") => {
                map = Some(parse_map(&flag["--map=".len()..])?);
            }
            "--speed" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --speed value".to_string())?;
                speed = parse_speed(value)?;
            }
            flag if flag.starts_with("--speed=") => {
                speed = parse_speed(&flag["--speed=".len()..])?;
            }
            "--faction" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --faction value".to_string())?;
                requested_faction = Some(parse_faction(value)?);
            }
            flag if flag.starts_with("--faction=") => {
                requested_faction = Some(parse_faction(&flag["--faction=".len()..])?);
            }
            "--offscreen" => offscreen = true,
            "--frames" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --frames value".to_string())?;
                frames = Some(parse_u32(value, "--frames")?);
            }
            flag if flag.starts_with("--frames=") => {
                frames = Some(parse_u32(&flag["--frames=".len()..], "--frames")?);
            }
            "--snapshot" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --snapshot value".to_string())?;
                snapshot = Some(parse_path_value(value, "--snapshot")?);
            }
            flag if flag.starts_with("--snapshot=") => {
                snapshot = Some(parse_path_value(
                    &flag["--snapshot=".len()..],
                    "--snapshot",
                )?);
            }
            "--script" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --script value".to_string())?;
                script = Some(parse_path_value(value, "--script")?);
            }
            flag if flag.starts_with("--script=") => {
                script = Some(parse_path_value(&flag["--script=".len()..], "--script")?);
            }
            "--seed" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --seed value".to_string())?;
                seed = Some(parse_u32(value, "--seed")?);
            }
            flag if flag.starts_with("--seed=") => {
                seed = Some(parse_u32(&flag["--seed=".len()..], "--seed")?);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'"));
            }
            other => {
                return Err(format!("unexpected argument '{other}'"));
            }
        }
        i += 1;
    }

    if offscreen && frames.unwrap_or(0) == 0 {
        return Err("--offscreen requires a positive --frames count".into());
    }
    if manage && direct {
        return Err("--manage-assets cannot be used with --direct".into());
    }
    let requested = profile.as_deref().or(profile_env);
    let saved = if assets.is_empty() && assets_env.is_none() {
        crate::asset_setup::saved(requested)
    } else {
        None
    };
    let profile = parse_profile(
        requested
            .or_else(|| saved.as_ref().map(|(id, _)| id.name()))
            .unwrap_or(DEFAULT_PROFILE),
    )?;
    let interactive = !direct && !offscreen && frames.is_none() && script.is_none();
    let roots = if manage {
        Vec::new()
    } else if let Some((_, path)) = saved {
        vec![path]
    } else if interactive && assets.is_empty() && assets_env.is_none() {
        // Defer even portable directory discovery until the player opts in.
        Vec::new()
    } else {
        resolve_roots(&assets, assets_env)?
    };
    if roots.is_empty() && !manage && (direct || offscreen || frames.is_some() || script.is_some())
    {
        return Err("no asset roots: pass --assets DIR or set RERA21_ASSETS".into());
    }
    let faction = requested_faction.unwrap_or(DEFAULT_FACTION);
    let max_faction = max_faction_for_profile(&profile);
    if faction > max_faction {
        return Err(format!(
            "--faction must be 0..{max_faction} for profile '{profile}', got {faction}"
        ));
    }
    // Profile default only when `--map` was omitted; never rewrite an explicit path.
    let map = map.unwrap_or_else(|| default_map_for_profile(&profile).to_string());
    setup.rows[0].country = chief_country_for_faction(faction);
    setup.seed = seed;
    Ok(Config {
        roots,
        profile,
        map,
        campaign,
        difficulty: Difficulty::Normal,
        mission_globals: 0,
        faction,
        faction_pinned: requested_faction.is_some(),
        speed,
        direct,
        offscreen,
        frames,
        snapshot,
        script,
        setup,
    })
}

fn resolve_roots(
    cli_assets: &[PathBuf],
    assets_env: Option<std::ffi::OsString>,
) -> Result<Vec<PathBuf>, String> {
    if !cli_assets.is_empty() {
        return Ok(cli_assets.to_vec());
    }
    if let Some(raw) = assets_env {
        let paths: Vec<PathBuf> = env::split_paths(&raw)
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            return Err("RERA21_ASSETS is empty".into());
        }
        let existing: Vec<PathBuf> = paths.into_iter().filter(|p| is_existing_dir(p)).collect();
        if existing.is_empty() {
            return Err("RERA21_ASSETS has no existing directories".into());
        }
        return Ok(existing);
    }
    Ok(default_roots())
}

// Packaged launchers share the same binary. CLI and environment take precedence.
fn launcher_profile(exe: &Path) -> Option<&'static str> {
    let stem = exe.file_stem()?.to_str()?;
    if stem.eq_ignore_ascii_case("RERA21-RA2") {
        Some("ra2")
    } else if stem.eq_ignore_ascii_case("RERA21-Yuri") {
        Some("yuri")
    } else {
        None
    }
}

pub(crate) fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if is_existing_dir(&path) && !roots.iter().any(|p| p == &path) {
            roots.push(path);
        }
    };
    push(PathBuf::from("./assets"));
    push(PathBuf::from("./game"));
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            push(dir.join("assets"));
            push(dir.join("game"));
            // Keep imported data outside the signed application bundle.
            #[cfg(target_os = "macos")]
            if dir.ends_with("Contents/MacOS")
                && let Some(bundle) = dir.ancestors().nth(2)
                && bundle.extension().is_some_and(|ext| ext == "app")
                && let Some(parent) = bundle.parent()
            {
                push(parent.join("assets"));
                push(parent.join("game"));
            }
        }
    }
    roots
}

fn is_existing_dir(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    }
}

fn parse_assets_dir(value: &str) -> Result<PathBuf, String> {
    if value.is_empty() || value.starts_with('-') {
        return Err(format!("invalid --assets value '{value}'"));
    }
    let path = PathBuf::from(value);
    if !is_existing_dir(&path) {
        return Err(format!("--assets directory not found: {value}"));
    }
    Ok(path)
}

fn parse_profile(value: &str) -> Result<String, String> {
    match value {
        "yuri" | "ra2" => Ok(value.to_string()),
        _ => Err(format!("unknown profile '{value}' (use yuri or ra2)")),
    }
}

fn parse_map(value: &str) -> Result<String, String> {
    if value.is_empty() || value.starts_with('-') {
        return Err(format!("invalid --map value '{value}'"));
    }
    Ok(value.to_string())
}

fn parse_speed(value: &str) -> Result<u32, String> {
    let speed = parse_u32(value, "--speed")?;
    if speed > MAX_SPEED {
        return Err(format!("--speed must be 0..{MAX_SPEED}, got {speed}"));
    }
    Ok(speed)
}

fn parse_faction(value: &str) -> Result<u8, String> {
    let faction = parse_u32(value, "--faction")?;
    if faction > u32::from(MAX_FACTION) {
        return Err(format!("--faction must be 0..{MAX_FACTION}, got {faction}"));
    }
    Ok(faction as u8)
}

fn parse_u32(value: &str, flag: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .map_err(|_| format!("invalid {flag} value '{value}'"))
}

fn parse_path_value(value: &str, flag: &str) -> Result<PathBuf, String> {
    if value.is_empty() || value.starts_with('-') {
        return Err(format!("invalid {flag} value '{value}'"));
    }
    Ok(PathBuf::from(value))
}

fn print_help() {
    let yuri_map = default_map_for_profile("yuri");
    let ra2_map = default_map_for_profile("ra2");
    println!(
        "\
rera21-desktop — native Red Alert 2 / Yuri's Revenge shell

Options:
  --assets DIR          Asset root (repeatable). Overrides RERA21_ASSETS.
  --manage-assets       Open in-game data setup instead of loading saved data
  --profile yuri|ra2    Rules pack (overrides RERA21_PROFILE, default yuri)
  --map NAME            Map file (default: {yuri_map} for yuri, {ra2_map} for ra2)
  --campaign            Treat map as a campaign mission
  --direct              Skip the menu and start immediately
  --speed N             Playback gear 0..{MAX_SPEED} (default {DEFAULT_SPEED} at {SPEED_SIX_HZ} Hz, {MAX_SPEED} unlimited)
  --faction N           Player side 0..1 (ra2) or 0..2 (yuri). Defaults to the campaign side or {DEFAULT_FACTION}
  --frames N            Exit after N presented frames
  --offscreen           Draw without a window (requires --frames). One step per frame by default.
                        Use '0 realtime' in --script for the live clock and submission timestamps.
  --snapshot PATH       Write a PNG snapshot path when frames complete
  --script PATH         Optional scripted input path
  --seed N              Match seed (interactive: fresh per start; --frames: map CRC)
  -h, --help            Show this help

Asset roots (first match wins):
  1. repeated --assets DIR
  2. RERA21_ASSETS (std::env::split_paths)
  3. saved game data for the selected profile
  4. interactive setup offers a local scan. Direct and scripted runs use
     existing ./assets, ./game, and assets/game beside the executable
"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = env::temp_dir();
        dir.push(format!("rera21-config-{}-{}-{}", label, process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn bundle_profile_is_a_default_and_cli_has_priority() {
        let root = temp_dir("profile");
        let parse = |flags: &[&str], profile| {
            parse_with_profile(args(flags), Some(root.clone().into_os_string()), profile)
        };
        let classic = parse(&[], Some("ra2")).unwrap();
        assert_eq!(classic.profile, "ra2");
        assert_eq!(classic.map, default_map_for_profile("ra2"));
        assert_eq!(parse(&[], None).unwrap().profile, "yuri");
        assert_eq!(
            parse(&["--profile", "yuri"], Some("ra2")).unwrap().profile,
            "yuri"
        );
        assert_eq!(
            parse(&["--profile=ra2"], Some("invalid")).unwrap().profile,
            "ra2"
        );
        assert!(parse(&[], Some("invalid")).is_err());
    }

    #[test]
    fn offscreen_capture_must_be_bounded() {
        let root = temp_dir("offscreen");
        for flags in [&["--offscreen"][..], &["--frames=0", "--offscreen"]] {
            assert!(parse_from(args(flags), Some(root.clone().into_os_string())).is_err());
        }
        let cfg = parse_from(
            args(&["--offscreen", "--frames", "3"]),
            Some(root.into_os_string()),
        )
        .unwrap();
        assert!(cfg.offscreen);
        assert_eq!(cfg.frames, Some(3));
    }

    #[test]
    fn defaults_with_explicit_assets() {
        let root = temp_dir("defaults");
        let cfg = parse_from(args(&["--assets", root.to_str().unwrap()]), None).unwrap();
        assert_eq!(cfg.roots, vec![root]);
        assert_eq!(cfg.profile, "yuri");
        assert_eq!(cfg.map, default_map_for_profile("yuri"));
        assert_eq!(cfg.map, "XMP29U2.map");
        assert!(!cfg.campaign);
        assert!(!cfg.direct);
        assert!(!cfg.offscreen);
        assert_eq!(cfg.faction, 0);
        assert_eq!(cfg.speed, 6);
        assert_eq!(cfg.frames, None);
        assert_eq!(cfg.snapshot, None);
        assert_eq!(cfg.script, None);
        assert_eq!(cfg.setup.seed, None);
        assert_eq!(cfg.setup.credits, 10_000);
        assert_eq!(cfg.setup.unit_count, 10);
        assert_eq!(cfg.setup.flags, [true, true, true, false, true]);
        assert_eq!(cfg.setup.rows[0].country, 0);
        assert_eq!(cfg.setup.rows[0].color, 0);
        assert_eq!(cfg.setup.rows[0].cpu, 0);
        assert_eq!(cfg.setup.rows[1].cpu, 2);
        assert_eq!(cfg.setup.rows[1].country, 10);
        for seat in &cfg.setup.rows[2..] {
            assert_eq!(seat.cpu, 0);
        }
    }

    #[test]
    fn profile_selects_stock_or_expansion_default_map() {
        assert_eq!(default_map_for_profile("yuri"), "XMP29U2.map");
        assert_eq!(default_map_for_profile("ra2"), "MP29U2.map");
        assert_eq!(default_map_for_profile("RA2"), "MP29U2.map");
        let root = temp_dir("profile-map");
        let root_s = root.to_str().unwrap().to_string();
        let yuri = parse_from(args(&["--assets", &root_s]), None).unwrap();
        assert_eq!(yuri.map, "XMP29U2.map");
        let ra2 = parse_from(args(&["--assets", &root_s, "--profile=ra2"]), None).unwrap();
        assert_eq!(ra2.profile, "ra2");
        assert_eq!(ra2.map, "MP29U2.map");
        // Profile after other flags still picks the pack default when --map is absent.
        let late = parse_from(
            args(&["--assets", &root_s, "--direct", "--profile", "ra2"]),
            None,
        )
        .unwrap();
        assert!(late.direct);
        assert_eq!(late.map, "MP29U2.map");
    }

    #[test]
    fn explicit_map_is_never_replaced_by_profile_default() {
        let root = temp_dir("explicit-map");
        let root_s = root.to_str().unwrap().to_string();
        let keep = parse_from(
            args(&["--assets", &root_s, "--profile=ra2", "--map", "XMP29U2.map"]),
            None,
        )
        .unwrap();
        assert_eq!(keep.profile, "ra2");
        assert_eq!(keep.map, "XMP29U2.map");
        let mission = parse_from(
            args(&[
                "--assets",
                &root_s,
                "--profile=ra2",
                "--map=all01.map",
                "--campaign",
            ]),
            None,
        )
        .unwrap();
        assert!(mission.campaign);
        assert!(!mission.faction_pinned);
        assert_eq!(mission.map, "all01.map");
        // Order: --map before --profile must still keep the explicit path.
        let ordered = parse_from(
            args(&["--assets", &root_s, "--map=custom.mpr", "--profile=yuri"]),
            None,
        )
        .unwrap();
        assert_eq!(ordered.map, "custom.mpr");
        assert_ne!(ordered.map, default_map_for_profile("yuri"));
    }

    #[test]
    fn setup_default_matches_skirmish_seed() {
        let setup = Setup::default();
        assert_eq!(setup.credits, 10_000);
        assert_eq!(setup.unit_count, 10);
        assert_eq!(setup.flags, [true, true, true, false, true]);
        assert_eq!(
            setup.rows[0],
            Seat {
                cpu: 0,
                country: 0,
                color: 0,
                start: 0,
                team: 0,
            }
        );
        // Unsaved lobby: first computer is medium; remaining seats stay closed.
        assert_eq!(setup.rows[1].cpu, 2);
        assert_eq!(setup.rows[1].country, 10);
        assert_eq!(setup.rows[1].color, 8);
        assert_eq!(setup.rows[2], Seat::default());
        assert_eq!(setup.rows[7], Seat::default());
        for seat in &setup.rows[2..] {
            assert_eq!(seat.cpu, 0);
        }
    }

    #[test]
    fn faction_sets_chief_country_to_america_russia_or_yuri() {
        let root = temp_dir("faction-country");
        let root_s = root.to_str().unwrap().to_string();
        let allied = parse_from(args(&["--assets", &root_s, "--faction", "0"]), None).unwrap();
        assert_eq!(allied.faction, 0);
        assert!(allied.faction_pinned);
        assert_eq!(allied.setup.rows[0].country, 0);
        let soviet = parse_from(args(&["--assets", &root_s, "--faction=1"]), None).unwrap();
        assert_eq!(soviet.faction, 1);
        assert_eq!(soviet.setup.rows[0].country, 4);
        let yuri = parse_from(args(&["--assets", &root_s, "--faction", "2"]), None).unwrap();
        assert_eq!(yuri.faction, 2);
        assert_eq!(yuri.setup.rows[0].country, 9);
        // Other seats and setup fields stay on defaults.
        assert_eq!(yuri.setup.rows[1].cpu, 2);
        assert_eq!(yuri.setup.rows[1].country, 10);
        assert_eq!(yuri.setup.credits, 10_000);
        assert_eq!(yuri.speed, 6);
    }

    #[test]
    fn repeated_assets_and_flags() {
        let a = temp_dir("a");
        let b = temp_dir("b");
        let cfg = parse_from(
            args(&[
                "--assets",
                a.to_str().unwrap(),
                "--assets",
                b.to_str().unwrap(),
                "--profile=ra2",
                "--map",
                "SOV01T.map",
                "--campaign",
                "--direct",
                "--speed=3",
                "--faction",
                "1",
                "--frames=12",
                "--snapshot",
                "out.png",
                "--script=play.txt",
            ]),
            None,
        )
        .unwrap();
        assert_eq!(cfg.roots, vec![a, b]);
        assert_eq!(cfg.profile, "ra2");
        assert_eq!(cfg.map, "SOV01T.map");
        assert!(cfg.campaign);
        assert!(cfg.direct);
        assert_eq!(cfg.speed, 3);
        assert_eq!(cfg.faction, 1);
        assert_eq!(cfg.setup.rows[0].country, 4);
        assert_eq!(cfg.frames, Some(12));
        assert_eq!(cfg.snapshot.as_deref(), Some(Path::new("out.png")));
        assert_eq!(cfg.script.as_deref(), Some(Path::new("play.txt")));
    }

    #[test]
    fn assets_env_split_paths_when_cli_omitted() {
        let a = temp_dir("env-a");
        let b = temp_dir("env-b");
        let joined = env::join_paths([a.as_os_str(), b.as_os_str()]).unwrap();
        let cfg = parse_from(args(&[]), Some(joined)).unwrap();
        assert_eq!(cfg.roots, vec![a, b]);
    }

    #[test]
    fn cli_assets_override_env() {
        let cli = temp_dir("cli");
        let env_root = temp_dir("env");
        let joined = env::join_paths([env_root.as_os_str()]).unwrap();
        let cfg = parse_from(args(&["--assets", cli.to_str().unwrap()]), Some(joined)).unwrap();
        assert_eq!(cfg.roots, vec![cli]);
    }

    #[test]
    fn rejects_illegal_values() {
        let root = temp_dir("bad");
        let root_s = root.to_str().unwrap().to_string();
        assert!(parse_from(args(&["--profile", "nope"]), None).is_err());
        assert!(parse_from(args(&["--speed", "10"]), None).is_err());
        assert!(parse_from(args(&["--faction=3"]), None).is_err());
        assert!(parse_from(args(&["--assets", "/no/such/rera21-assets"]), None).is_err());
        assert!(parse_from(args(&["--assets"]), None).is_err());
        assert!(parse_from(args(&["--frames", "-1"]), None).is_err());
        assert!(parse_from(args(&["--mystery"]), None).is_err());
        assert!(parse_from(args(&["orphan"]), None).is_err());
        assert!(parse_from(args(&["--speed", "0", "--assets", &root_s]), None).is_ok());
        assert!(parse_from(args(&["--speed", "9", "--assets", &root_s]), None).is_ok());
        assert!(parse_from(args(&["--faction", "0", "--assets", &root_s]), None).is_ok());
        // Default profile is yuri: faction 2 (Yuri) remains legal.
        assert!(parse_from(args(&["--faction", "2", "--assets", &root_s]), None).is_ok());
        // RA2 has no Yuri kit — faction 2 must fail even though the raw range is 0..2.
        let err = parse_from(
            args(&["--assets", &root_s, "--profile=ra2", "--faction", "2"]),
            None,
        )
        .unwrap_err();
        assert!(err.contains("--faction"));
        assert!(err.contains("ra2"));
        assert!(
            parse_from(
                args(&["--assets", &root_s, "--profile=ra2", "--faction", "1"]),
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn speed_nine_is_accepted_local_extreme() {
        let root = temp_dir("speed-nine");
        let root_s = root.to_str().unwrap().to_string();
        let cfg = parse_from(args(&["--assets", &root_s, "--speed=9"]), None).unwrap();
        assert_eq!(cfg.speed, 9);
        let maxed = parse_from(args(&["--assets", &root_s, "--speed", "9"]), None).unwrap();
        assert_eq!(maxed.speed, 9);
    }

    #[test]
    fn empty_env_assets_errors() {
        let err = parse_from(args(&[]), Some(std::ffi::OsString::new())).unwrap_err();
        assert!(err.contains("RERA21_ASSETS"));
    }

    #[test]
    fn side_for_row_maps_human_first_cpu_and_extra_seats() {
        assert_eq!(Setup::side_for_row(0), 0);
        assert_eq!(Setup::side_for_row(1), 1);
        assert_eq!(Setup::side_for_row(2), 4);
        assert_eq!(Setup::side_for_row(3), 5);
        assert_eq!(Setup::side_for_row(7), 9);
        assert_eq!(Setup::side_for_row(99), 0);
    }

    #[test]
    fn resolved_colors_skip_closed_reserve_fixed_then_fill_random() {
        let mut setup = Setup::default();
        // Closed row 2 must stay None even with a leftover color value.
        setup.rows[2].color = 3;
        setup.rows[2].cpu = 0;

        let colors = setup.resolved_colors();
        assert_eq!(colors[0], Some(0));
        assert_eq!(colors[1], Some(1)); // random seat takes first free after fixed 0
        assert_eq!(colors[2], None);
        assert_eq!(colors[3], None);
        assert_eq!(colors[4], None);

        // Later fixed color 3 must survive an earlier random seat.
        setup.rows[0].color = 8;
        setup.rows[1].cpu = 1;
        setup.rows[1].color = 3;
        let colors = setup.resolved_colors();
        assert_eq!(colors[1], Some(3));
        assert_eq!(colors[0], Some(0));
        assert_ne!(colors[0], Some(3));

        // Conflict on a fixed color: first seat keeps it, later seat gets leftover.
        setup.rows[0].color = 2;
        setup.rows[1].color = 2;
        setup.rows[3].cpu = 2;
        setup.rows[3].color = 8;
        let colors = setup.resolved_colors();
        assert_eq!(colors[0], Some(2));
        assert_eq!(colors[1], Some(0));
        assert_eq!(colors[5], Some(1)); // row 3 → side 5
        assert_eq!(colors[4], None); // closed row 2 → side 4
    }

    #[test]
    fn allied_to_player_requires_matching_nonzero_team() {
        let mut setup = Setup::default();
        setup.rows[0].team = 0;
        setup.rows[1].team = 1;
        assert!(setup.allied_to_player(0));
        assert!(!setup.allied_to_player(1));

        setup.rows[0].team = 2;
        setup.rows[1].team = 2;
        assert!(setup.allied_to_player(1));

        setup.rows[1].team = 3;
        assert!(!setup.allied_to_player(1));
        // Closed / unused sides are never allies.
        assert!(!setup.allied_to_player(4));
        assert!(!setup.allied_to_player(3));
    }

    #[test]
    fn seed_flag_overrides_map_hash_for_match_seed() {
        let root = temp_dir("seed-flag");
        let root_s = root.to_str().unwrap().to_string();
        let cfg = parse_from(
            args(&["--assets", &root_s, "--map", "XMP29U2.map", "--seed", "42"]),
            None,
        )
        .unwrap();
        assert_eq!(cfg.setup.seed, Some(42));
        assert_eq!(cfg.match_seed(), 42);
        let hashed =
            parse_from(args(&["--assets", &root_s, "--map", "XMP29U2.map"]), None).unwrap();
        assert_eq!(hashed.setup.seed, None);
        assert_eq!(hashed.match_seed(), crc32fast::hash(b"XMP29U2.map"));
        assert_ne!(hashed.match_seed(), 42);
    }

    #[test]
    fn recordable_skirmish_seed_arms_once_skips_seed_frames_campaign() {
        let root = temp_dir("recordable-seed");
        let root_s = root.to_str().unwrap().to_string();
        let mut interactive =
            parse_from(args(&["--assets", &root_s, "--map", "XMP29U2.map"]), None).unwrap();
        assert_eq!(interactive.setup.seed, None);
        interactive.ensure_recordable_skirmish_seed(77);
        assert_eq!(interactive.setup.seed, Some(77));
        assert_eq!(interactive.match_seed(), 77);
        // Second arm must not overwrite an already-recorded seed.
        interactive.ensure_recordable_skirmish_seed(99);
        assert_eq!(interactive.setup.seed, Some(77));

        let mut explicit = parse_from(
            args(&["--assets", &root_s, "--map", "XMP29U2.map", "--seed", "42"]),
            None,
        )
        .unwrap();
        explicit.ensure_recordable_skirmish_seed(77);
        assert_eq!(explicit.setup.seed, Some(42));
        assert_eq!(explicit.match_seed(), 42);

        let mut frames = parse_from(
            args(&["--assets", &root_s, "--map", "XMP29U2.map", "--frames", "3"]),
            None,
        )
        .unwrap();
        frames.ensure_recordable_skirmish_seed(77);
        assert_eq!(frames.setup.seed, None);
        assert_eq!(frames.match_seed(), crc32fast::hash(b"XMP29U2.map"));

        let mut campaign = parse_from(
            args(&["--assets", &root_s, "--map", "all01umd.map", "--campaign"]),
            None,
        )
        .unwrap();
        campaign.ensure_recordable_skirmish_seed(77);
        assert_eq!(campaign.setup.seed, None);
    }

    #[test]
    fn resolve_random_countries_matches_exported_random_stream() {
        let mut setup = Setup::default();
        setup.rows[1].country = RANDOM_COUNTRY;
        let count = country_count_for_profile("yuri");
        let seed = 12345u32;
        let filled = setup.resolve_random_countries(seed, count);
        let mut rng = Random::from_seed(seed);
        let expected = rng.range_inclusive(0, u32::from(count.saturating_sub(1))) as u8;
        assert_eq!(filled[1], expected);
        assert_eq!(filled[0], 0);
    }

    #[test]
    fn resolve_random_countries_uses_seed_keeps_fixed_and_closed() {
        let mut setup = Setup::default();
        setup.rows[0].country = 4; // fixed Soviet
        setup.rows[1].country = RANDOM_COUNTRY;
        setup.rows[1].cpu = 2;
        setup.rows[2].cpu = 1;
        setup.rows[2].country = RANDOM_COUNTRY;
        setup.rows[3].cpu = 0;
        setup.rows[3].country = RANDOM_COUNTRY; // closed — untouched
        let count = country_count_for_profile("yuri");
        assert_eq!(count, 10);
        let a = setup.resolve_random_countries(7, count);
        let b = setup.resolve_random_countries(7, count);
        assert_eq!(a, b);
        assert_eq!(a[0], 4);
        assert_ne!(a[1], RANDOM_COUNTRY);
        assert!(a[1] < count);
        assert_ne!(a[2], RANDOM_COUNTRY);
        assert!(a[2] < count);
        assert_eq!(a[3], RANDOM_COUNTRY);
        // Different seed must be able to change a random seat (not seat-row locked).
        let other = setup.resolve_random_countries(99_001, count);
        assert_eq!(other[0], 4);
        assert!(other[1] < count);
        // Seat-row stand-in would force row1 → 1; a real draw must not always do that.
        let mut saw_non_row = false;
        for seed in [1u32, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] {
            let c = setup.resolve_random_countries(seed, count);
            if c[1] != 1 {
                saw_non_row = true;
                break;
            }
        }
        assert!(
            saw_non_row,
            "random country must not stay locked to seat row"
        );
        setup.apply_countries(&a);
        assert_eq!(setup.rows[0].country, 4);
        assert_eq!(setup.rows[1].country, a[1]);
        assert_eq!(setup.rows[3].country, RANDOM_COUNTRY);
    }

    #[test]
    fn ra2_country_pool_excludes_yuri_index_from_random_draws() {
        let mut setup = Setup::default();
        setup.rows[1].country = RANDOM_COUNTRY;
        let count = country_count_for_profile("ra2");
        assert_eq!(count, 9);
        for seed in 0..64u32 {
            let c = setup.resolve_random_countries(seed, count);
            assert!(c[1] < 9, "ra2 random must stay in 0..8");
        }
    }

    #[test]
    fn faction_for_country_matches_kits() {
        assert_eq!(faction_for_country(0), 0);
        assert_eq!(faction_for_country(4), 1);
        assert_eq!(faction_for_country(9), 2);
        assert_eq!(faction_for_country(RANDOM_COUNTRY), 0);
    }

    #[test]
    fn ra2_country_pool_rejects_yuri_faction_and_maps_dropdown() {
        assert_eq!(country_count_for_profile("ra2"), 9);
        assert_eq!(country_count_for_profile("yuri"), 10);
        assert_eq!(max_faction_for_profile("ra2"), 1);
        assert_eq!(max_faction_for_profile("yuri"), 2);
        assert_eq!(country_dropdown_len("ra2"), 10);
        assert_eq!(country_dropdown_len("yuri"), 11);

        // Last dropdown row is always the shared random sentinel (not country_count).
        assert_eq!(country_from_dropdown("ra2", 9), RANDOM_COUNTRY);
        assert_eq!(country_from_dropdown("ra2", 8), 8); // Korea
        assert_eq!(country_from_dropdown("yuri", 9), 9); // Yuri
        assert_eq!(country_from_dropdown("yuri", 10), RANDOM_COUNTRY);

        assert!(seat_country_valid("ra2", 8));
        assert!(seat_country_valid("ra2", RANDOM_COUNTRY));
        assert!(!seat_country_valid("ra2", 9)); // Yuri index is out of RA2 pool
        assert!(seat_country_valid("yuri", 9));
        assert!(seat_country_valid("yuri", RANDOM_COUNTRY));

        assert_eq!(country_display_index("ra2", 8), 8);
        assert_eq!(country_display_index("ra2", RANDOM_COUNTRY), 10);
        assert_eq!(country_display_index("ra2", 9), 10); // hide invalid Yuri as ???
        assert_eq!(country_display_index("yuri", 9), 9);
        assert_eq!(country_display_index("yuri", RANDOM_COUNTRY), 10);

        let root = temp_dir("ra2-faction");
        let root_s = root.to_str().unwrap().to_string();
        // Order-independent: faction before profile still rejects Yuri on RA2.
        let err = parse_from(
            args(&["--assets", &root_s, "--faction=2", "--profile", "ra2"]),
            None,
        )
        .unwrap_err();
        assert!(err.contains("ra2"));
        let soviet = parse_from(
            args(&["--assets", &root_s, "--faction=1", "--profile=ra2"]),
            None,
        )
        .unwrap();
        assert_eq!(soviet.faction, 1);
        assert_eq!(soviet.setup.rows[0].country, 4);
        assert!(seat_country_valid("ra2", soviet.setup.rows[0].country));
    }
}
