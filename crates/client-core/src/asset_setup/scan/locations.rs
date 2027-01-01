//! Inputs for a single consented scan. Environment paths are never persisted here.
use std::env;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Locations {
    pub steam: Vec<PathBuf>,
    pub ea: Vec<PathBuf>,
    pub common: Vec<PathBuf>,
    pub personal: Vec<PathBuf>,
    #[cfg(target_os = "macos")]
    pub home: Option<PathBuf>,
}

fn variable(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.parent().is_some())
}

fn add(list: &mut Vec<PathBuf>, base: &Path, children: &[&str]) {
    list.extend(children.iter().map(|p| base.join(p)));
}

impl Locations {
    pub fn system() -> Self {
        if cfg!(target_os = "android") {
            // Document providers grant individual selections, never a filesystem root.
            let mut loc = Self::default();
            if let Some(root) = variable("RERA21_CONFIG_DIR") {
                loc.common.push(root.join("imports"));
            }
            return loc;
        }
        let mut loc = Self::for_home(variable(if cfg!(windows) { "USERPROFILE" } else { "HOME" }));
        loc.common.extend(crate::config::default_roots());
        #[cfg(target_os = "ios")]
        {
            for dir in [
                variable("RERA21_CONFIG_DIR"),
                variable("HOME").map(|h| h.join("Documents")),
            ]
            .into_iter()
            .flatten()
            {
                let path = std::fs::canonicalize(&dir).unwrap_or(dir);
                if !loc.common.iter().any(|p| p == &path) {
                    loc.common.push(path);
                }
            }
        }
        #[cfg(target_os = "macos")]
        loc.applications(Path::new("/Applications"));
        #[cfg(target_os = "linux")]
        if let Some(data) = variable("XDG_DATA_HOME") {
            loc.common.push(data.join("rera21"));
            loc.steam.push(data.join("Steam"));
        }
        #[cfg(windows)]
        {
            for key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
                if let Some(dir) = variable(key) {
                    loc.steam.push(dir.join("Steam"));
                    loc.applications(&dir);
                }
            }
            for drive in super::windows::fixed_drives() {
                add(
                    &mut loc.common,
                    &drive,
                    &["Games", "Westwood", "EA Games", "Origin Games"],
                );
                add(&mut loc.steam, &drive, &["Steam", "SteamLibrary"]);
                for folder in ["Program Files", "Program Files (x86)"] {
                    loc.applications(&drive.join(folder));
                    loc.steam.push(drive.join(folder).join("Steam"));
                }
            }
            if let Some(data) = variable("LOCALAPPDATA") {
                loc.common.push(data.join("RERA21"));
                loc.ea.push(data.join("Electronic Arts/EA Desktop"));
            }
            if let Some(data) = variable("APPDATA") {
                loc.common.push(data.join("RERA21"));
            }
        }
        loc
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn applications(&mut self, dir: &Path) {
        self.common.push(dir.to_owned());
        add(
            &mut self.common,
            dir,
            &["EA Games", "Origin Games", "Electronic Arts", "Westwood"],
        );
    }

    pub fn for_home(home: Option<PathBuf>) -> Self {
        let mut loc = Self::default();
        if let Some(dir) = &home {
            add(
                &mut loc.common,
                dir,
                &["Games", "Westwood", "RERA21", "RA2"],
            );
            add(
                &mut loc.personal,
                dir,
                &[
                    "Desktop",
                    "Downloads",
                    "Documents",
                    "Extracted",
                    "Unpacked",
                    "Archives",
                    "解压",
                    "解压目录",
                    "解壓",
                    "解壓目錄",
                ],
            );
            #[cfg(target_os = "macos")]
            {
                loc.applications(&dir.join("Applications"));
                let support = dir.join("Library/Application Support");
                loc.common.push(support.join("RERA21"));
                loc.steam.push(support.join("Steam"));
                add(
                    &mut loc.ea,
                    &support,
                    &[
                        "Electronic Arts/EA Desktop",
                        "Electronic Arts/EA app",
                        "Electronic Arts/EA app/UData",
                    ],
                );
            }
            #[cfg(target_os = "linux")]
            {
                loc.common.push(dir.join(".local/share/rera21"));
                add(
                    &mut loc.steam,
                    dir,
                    &[
                        ".local/share/Steam",
                        ".steam/steam",
                        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                    ],
                );
            }
        }
        #[cfg(target_os = "macos")]
        {
            loc.home = home;
        }
        loc
    }
}
