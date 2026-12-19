//! Read-only local game-data scanner for MIX indexes and loose assets.
//!
//! Does not follow symlinks, write disk, copy resources, or use the network.

use rera21_assets::archive::Archive;
use rera21_assets::mix;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const MIX_PREFIX: usize = 787_000;
const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 10_000;

const EXIT_OK: u8 = 0;
const EXIT_USAGE: u8 = 1;
const EXIT_MISSING: u8 = 2;
const EXIT_CORRUPT: u8 = 3;

const DEFAULT_DIRS: &[&str] = &["resources", "res", "data"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Profile {
    Yuri,
    Ra2,
}

impl Profile {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "yuri" => Some(Self::Yuri),
            "ra2" => Some(Self::Ra2),
            _ => None,
        }
    }

    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Yuri => &["ra2md.mix", "langmd.mix", "multimd.mix"],
            Self::Ra2 => &["ra2.mix", "language.mix", "multi.mix"],
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Yuri => "yuri",
            Self::Ra2 => "ra2",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FoundFile {
    /// Path shown to the user (never absolute).
    display: String,
    /// On-disk path used only for reading.
    path: PathBuf,
    basename: String,
}

#[derive(Debug, Default)]
struct ScanLimits {
    entries_seen: usize,
    hit_entry_cap: bool,
    hit_depth_cap: bool,
}

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            let _ = writeln!(io::stderr(), "error: {err}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

fn run(args: Vec<String>) -> Result<u8, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(EXIT_OK);
    }

    let (profile, roots) = parse_args(&args)?;
    let mut out = io::stdout();
    let mut limits = ScanLimits::default();
    let mut found = Vec::new();

    for root in &roots {
        walk_root(root, &mut found, &mut limits)?;
    }

    let (kept, conflicts) = dedup_case_insensitive(found);
    if !conflicts.is_empty() {
        writeln!(out, "conflicts:").map_err(io_err)?;
        for (key, paths) in &conflicts {
            writeln!(out, "  {key}").map_err(io_err)?;
            for path in paths {
                writeln!(out, "    {path}").map_err(io_err)?;
            }
        }
    }

    let mut ext_stats: BTreeMap<String, usize> = BTreeMap::new();
    let mut map_count = 0usize;
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut archive = Archive::default();
    let mut corrupt = Vec::new();
    let mut source: u32 = 0;

    for file in &kept {
        let key = file.basename.to_ascii_lowercase();
        present.insert(key.clone());
        if let Some(ext) = file_extension(&file.basename) {
            *ext_stats.entry(ext.to_ascii_lowercase()).or_insert(0) += 1;
            if is_map_ext(ext) {
                map_count += 1;
            }
        }

        if !key.ends_with(".mix") {
            continue;
        }

        match read_mix_index(&file.path) {
            Ok((prefix, total_len, entries)) => {
                match archive.mount(source, 0, &key, &prefix, total_len) {
                    Ok(mounted) if mounted == entries.len() => {
                        writeln!(out, "mix {} entries={mounted}", file.display).map_err(io_err)?;
                    }
                    Ok(_) => {
                        let err = "archive mount count mismatch".to_string();
                        corrupt.push((file.display.clone(), err));
                        writeln!(out, "mix {} corrupt", file.display).map_err(io_err)?;
                    }
                    Err(err) => {
                        corrupt.push((file.display.clone(), err));
                        writeln!(out, "mix {} corrupt", file.display).map_err(io_err)?;
                    }
                }
                source = source.saturating_add(1);
            }
            Err(err) => {
                corrupt.push((file.display.clone(), err));
                writeln!(out, "mix {} corrupt", file.display).map_err(io_err)?;
            }
        }
    }

    writeln!(out, "maps={map_count}").map_err(io_err)?;
    writeln!(out, "extensions:").map_err(io_err)?;
    for (ext, count) in &ext_stats {
        writeln!(out, "  .{ext}={count}").map_err(io_err)?;
    }

    if limits.hit_depth_cap {
        writeln!(out, "limit: depth>{MAX_DEPTH}").map_err(io_err)?;
    }
    if limits.hit_entry_cap {
        writeln!(out, "limit: entries>={MAX_ENTRIES}").map_err(io_err)?;
    }

    let mut missing = Vec::new();
    for name in profile.required() {
        if !present.contains(&name.to_ascii_lowercase()) {
            missing.push(*name);
        }
    }
    if !missing.is_empty() {
        writeln!(out, "missing ({}):", profile.as_str()).map_err(io_err)?;
        for name in &missing {
            writeln!(out, "  {name}").map_err(io_err)?;
        }
    }

    if !corrupt.is_empty() {
        writeln!(out, "corrupt:").map_err(io_err)?;
        for (name, err) in &corrupt {
            writeln!(out, "  {name}: {err}").map_err(io_err)?;
        }
        return Ok(EXIT_CORRUPT);
    }
    if !missing.is_empty() {
        return Ok(EXIT_MISSING);
    }
    Ok(EXIT_OK)
}

fn print_help() {
    let mut out = io::stdout();
    let _ = writeln!(
        out,
        "Usage: cargo run -p rera21-assets --example scan -- [OPTIONS] [DIR...]"
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Read-only scan of local game data. Does not follow symlinks."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Options:");
    let _ = writeln!(
        out,
        "  --profile <yuri|ra2>  Required-pack set (default: yuri)"
    );
    let _ = writeln!(out, "  -h, --help            Show this help");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "With no DIR arguments, checks ./resources, ./res, ./data and $RERA21_ASSETS."
    );
    let _ = writeln!(
        out,
        "Exit codes: 0 ok, 1 usage, 2 missing required packs, 3 corrupt MIX."
    );
}

fn parse_args(args: &[String]) -> Result<(Profile, Vec<PathBuf>), String> {
    let mut profile = Profile::Yuri;
    let mut roots = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--profile" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "missing --profile value".to_string())?;
                profile = Profile::parse(value)
                    .ok_or_else(|| format!("unknown profile '{value}' (use yuri or ra2)"))?;
            }
            flag if flag.starts_with("--profile=") => {
                let value = &flag["--profile=".len()..];
                profile = Profile::parse(value)
                    .ok_or_else(|| format!("unknown profile '{value}' (use yuri or ra2)"))?;
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'"));
            }
            dir => roots.push(PathBuf::from(dir)),
        }
        i += 1;
    }

    if roots.is_empty() {
        roots = default_roots();
    }
    if roots.is_empty() {
        return Err(
            "no scan roots: pass directories or set resources/res/data/$RERA21_ASSETS".into(),
        );
    }
    Ok((profile, roots))
}

fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for name in DEFAULT_DIRS {
        let path = PathBuf::from(name);
        if is_scannable_dir(&path) {
            roots.push(path);
        }
    }
    if let Ok(extra) = env::var("RERA21_ASSETS") {
        let path = PathBuf::from(extra);
        if is_scannable_dir(&path) {
            roots.push(path);
        }
    }
    roots
}

fn is_scannable_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() && !meta.file_type().is_symlink(),
        Err(_) => false,
    }
}

fn walk_root(
    root: &Path,
    found: &mut Vec<FoundFile>,
    limits: &mut ScanLimits,
) -> Result<(), String> {
    if !is_scannable_dir(root) {
        return Ok(());
    }
    let label = display_root(root);
    walk_dir(root, &label, 0, found, limits)
}

fn display_root(root: &Path) -> String {
    if root.is_absolute() {
        root.file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "root".into())
    } else {
        root.to_string_lossy().into_owned()
    }
}

fn walk_dir(
    dir: &Path,
    display_prefix: &str,
    depth: usize,
    found: &mut Vec<FoundFile>,
    limits: &mut ScanLimits,
) -> Result<(), String> {
    if !within_scan_limits(depth, limits.entries_seen) {
        if depth > MAX_DEPTH {
            limits.hit_depth_cap = true;
        }
        if limits.entries_seen >= MAX_ENTRIES {
            limits.hit_entry_cap = true;
        }
        return Ok(());
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };

    let mut names = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        names.push(entry);
    }
    names.sort_by_key(|e| e.file_name());

    for entry in names {
        if !within_scan_limits(depth, limits.entries_seen) {
            limits.hit_entry_cap = true;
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

        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let child_display = if display_prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{display_prefix}/{name_str}")
        };
        debug_assert!(
            !Path::new(&child_display).is_absolute(),
            "scan display must stay relative"
        );
        let child_path = entry.path();

        if file_type.is_dir() {
            if !within_scan_limits(depth + 1, 0) {
                limits.hit_depth_cap = true;
                continue;
            }
            walk_dir(&child_path, &child_display, depth + 1, found, limits)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if !is_game_data_name(&name_str) {
            continue;
        }
        found.push(FoundFile {
            display: child_display,
            path: child_path,
            basename: name_str.into_owned(),
        });
    }
    Ok(())
}

fn read_mix_index(path: &Path) -> Result<(Vec<u8>, usize, Vec<mix::Entry>), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() {
        return Err("symlink skipped".into());
    }
    let total_len = usize::try_from(meta.len()).map_err(|_| "mix size overflow".to_string())?;
    let take = total_len.min(MIX_PREFIX);
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut prefix = vec![0u8; take];
    file.read_exact(&mut prefix).map_err(|e| e.to_string())?;
    let entries = mix::parse_index(&prefix, total_len)?;
    Ok((prefix, total_len, entries))
}

/// Case-insensitive ordered dedup: first keep, later paths are conflicts.
fn dedup_case_insensitive(
    files: Vec<FoundFile>,
) -> (Vec<FoundFile>, BTreeMap<String, Vec<String>>) {
    let mut kept: Vec<FoundFile> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut conflicts: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for file in files {
        let key = file.basename.to_ascii_lowercase();
        if let Some(&idx) = index.get(&key) {
            let paths = conflicts
                .entry(key)
                .or_insert_with(|| vec![kept[idx].display.clone()]);
            paths.push(file.display);
        } else {
            index.insert(key, kept.len());
            kept.push(file);
        }
    }
    (kept, conflicts)
}

fn is_game_data_name(name: &str) -> bool {
    match file_extension(name) {
        Some(ext) => is_game_data_ext(ext),
        None => false,
    }
}

fn is_game_data_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        // packages / sprites / voxels / animation / palette / images / strings / rules
        "mix"
            | "shp"
            | "vxl"
            | "hva"
            | "pal"
            | "pcx"
            | "csf"
            | "ini"
            | "fnt"
            // maps
            | "map"
            | "mpr"
            | "yrm"
            // terrain / theater tiles
            | "tem"
            | "tmp"
            | "sno"
            | "urb"
            | "ubn"
            | "lun"
            | "des"
    )
}

fn is_map_ext(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "map" | "mpr" | "yrm")
}

fn file_extension(name: &str) -> Option<&str> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let (_, ext) = base.rsplit_once('.')?;
    if ext.is_empty() || base.starts_with('.') && base.matches('.').count() == 1 {
        return None;
    }
    Some(ext)
}

fn within_scan_limits(depth: usize, entries_seen: usize) -> bool {
    depth <= MAX_DEPTH && entries_seen < MAX_ENTRIES
}

fn io_err(err: io::Error) -> String {
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_game_data_and_rejects_code() {
        assert!(is_game_data_name("ra2md.MIX"));
        assert!(is_game_data_name("rules.ini"));
        assert!(is_game_data_name("solo.map"));
        assert!(is_game_data_name("warm.mpr"));
        assert!(is_game_data_name("bonus.yrm"));
        assert!(is_game_data_name("isotem.tem"));
        assert!(is_game_data_name("clear.tmp"));
        assert!(is_game_data_name("snow.sno"));
        assert!(is_game_data_name("unit.shp"));
        assert!(!is_game_data_name("main.rs"));
        assert!(!is_game_data_name("app.ts"));
        assert!(!is_game_data_name("sources.mjs"));
        assert!(!is_game_data_name("README.md"));
        assert!(!is_game_data_name("Makefile"));
        assert!(!is_game_data_name(".ini"));
    }

    #[test]
    fn map_ext_and_extension_stats_keys() {
        assert!(is_map_ext("MAP"));
        assert!(is_map_ext("mpr"));
        assert!(is_map_ext("yrm"));
        assert!(!is_map_ext("mix"));
        assert!(!is_map_ext("ini"));
        assert_eq!(file_extension("dir/Ra2MD.Mix"), Some("Mix"));
        assert_eq!(file_extension("noext"), None);
    }

    #[test]
    fn scan_limits_depth_and_entries() {
        assert!(within_scan_limits(0, 0));
        assert!(within_scan_limits(MAX_DEPTH, MAX_ENTRIES - 1));
        assert!(!within_scan_limits(MAX_DEPTH + 1, 0));
        assert!(!within_scan_limits(0, MAX_ENTRIES));
        assert_eq!(MAX_DEPTH, 6);
        assert_eq!(MAX_ENTRIES, 10_000);
        assert_eq!(MIX_PREFIX, 787_000);
    }

    #[test]
    fn display_root_never_emits_absolute_paths() {
        #[cfg(unix)]
        let abs = PathBuf::from("/var/game/resources");
        #[cfg(windows)]
        let abs = PathBuf::from(r"C:\var\game\resources");
        let shown = display_root(&abs);
        assert!(abs.is_absolute());
        assert!(!Path::new(&shown).is_absolute());
        assert_eq!(shown, "resources");
        assert_eq!(display_root(Path::new("res")), "res");
        assert_eq!(display_root(Path::new("data/packs")), "data/packs");
    }

    #[test]
    fn profile_required_packs() {
        assert_eq!(
            Profile::Yuri.required(),
            &["ra2md.mix", "langmd.mix", "multimd.mix"]
        );
        assert_eq!(
            Profile::Ra2.required(),
            &["ra2.mix", "language.mix", "multi.mix"]
        );
        assert_eq!(Profile::parse("yuri"), Some(Profile::Yuri));
        assert_eq!(Profile::parse("ra2"), Some(Profile::Ra2));
        assert_eq!(Profile::parse("Yuri"), None);
    }

    #[test]
    fn ordered_case_insensitive_dedup_reports_conflicts() {
        let files = vec![
            FoundFile {
                display: "res/Ra2.mix".into(),
                path: PathBuf::from("res/Ra2.mix"),
                basename: "Ra2.mix".into(),
            },
            FoundFile {
                display: "data/ra2.MIX".into(),
                path: PathBuf::from("data/ra2.MIX"),
                basename: "ra2.MIX".into(),
            },
            FoundFile {
                display: "res/other.ini".into(),
                path: PathBuf::from("res/other.ini"),
                basename: "other.ini".into(),
            },
        ];
        let (kept, conflicts) = dedup_case_insensitive(files);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].display, "res/Ra2.mix");
        assert_eq!(kept[1].display, "res/other.ini");
        let clash = conflicts.get("ra2.mix").expect("conflict");
        assert_eq!(
            clash,
            &vec!["res/Ra2.mix".to_string(), "data/ra2.MIX".to_string()]
        );
    }

    #[test]
    fn parse_args_profile_and_dirs() {
        let (profile, roots) =
            parse_args(&["--profile".into(), "ra2".into(), "custom".into()]).unwrap();
        assert_eq!(profile, Profile::Ra2);
        assert_eq!(roots, vec![PathBuf::from("custom")]);
        assert!(parse_args(&["--profile".into(), "nope".into()]).is_err());
        assert!(parse_args(&["--unknown".into()]).is_err());
    }
}
