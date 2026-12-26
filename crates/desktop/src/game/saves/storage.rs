//! Versioned local files. Player-entered titles are display data, never paths.
//! Listing requires only the fixed-size prefix and the checked directory record.
use super::{Body, Header, SaveInfo};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"R21SAVE\0";
// Journal replay depends on both the simulation rules and the saved view.
// Version 3 retains the active camera path and its simulation clock.
const VERSION: u32 = 3;
const PREFIX: u64 = 32;
const MAX_HEADER: u32 = 32 * 1024;
// Cap deserialization of corrupt files independently of the map / actor count.
const MAX_BODY: u64 = 256 * 1024 * 1024;
const BAD: &str = "存档文件损坏。";
const VERSION_MISMATCH: &str = "存档版本不兼容。";
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub(super) struct Store {
    root: PathBuf,
    profile: String,
}

pub(super) struct Source {
    pub header: Header,
    file: File,
    length: u64,
    checksum: u32,
}

impl Store {
    pub fn open(profile: &str) -> Result<Self, String> {
        let root = if let Some(dir) = std::env::var_os("RERA21_SAVE_DIR").filter(|d| !d.is_empty())
        {
            PathBuf::from(dir)
        } else {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .ok_or("无法定位本地存档目录。")?;
            #[cfg(target_os = "macos")]
            let root = PathBuf::from(home).join("Library/Application Support");
            #[cfg(not(target_os = "macos"))]
            let root = std::env::var_os("XDG_DATA_HOME")
                .or_else(|| std::env::var_os("LOCALAPPDATA"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(home).join(".local/share"));
            root.join("RERA21").join("saves")
        };
        if profile.is_empty()
            || !profile
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err("未知存档配置。".into());
        }
        Ok(Self {
            root: root.join(profile),
            profile: profile.into(),
        })
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("存档编号无效。".into());
        }
        Ok(self.root.join(format!("{id}.sav")))
    }

    pub fn list(&self) -> Result<Vec<SaveInfo>, String> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let mut rows = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|v| v.strip_suffix(".sav")) else {
                continue;
            };
            if let Ok(source) = self.read(id) {
                rows.push((source.header.time_ms, source.header.info(id)));
            }
        }
        rows.sort_unstable_by(|(a, x), (b, y)| b.cmp(a).then_with(|| y.id.cmp(&x.id)));
        Ok(rows.into_iter().map(|(_, info)| info).collect())
    }

    pub fn read(&self, id: &str) -> Result<Source, String> {
        let path = self.path(id)?;
        let stat = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !stat.is_file() {
            return Err(BAD.into());
        }
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let mut prefix = [0; PREFIX as usize];
        file.read_exact(&mut prefix).map_err(|_| BAD)?;
        let field = |n: usize| u32::from_le_bytes(prefix[n..n + 4].try_into().unwrap());
        if &prefix[..8] != MAGIC {
            return Err(BAD.into());
        }
        if field(8) != VERSION {
            return Err(VERSION_MISMATCH.into());
        }
        let length = u64::from_le_bytes(prefix[16..24].try_into().unwrap());
        let size = field(12);
        if size > MAX_HEADER
            || length > MAX_BODY
            || length == 0
            || PREFIX + u64::from(size) + length != file.metadata().map_err(|_| BAD)?.len()
        {
            return Err(BAD.into());
        }
        let mut meta = vec![0; size as usize];
        file.read_exact(&mut meta).map_err(|_| BAD)?;
        if crc32fast::hash(&meta) != field(24) {
            return Err(BAD.into());
        }
        let header: Header = serde_json::from_slice(&meta).map_err(|_| BAD)?;
        header.validate(&self.profile)?;
        Ok(Source {
            file,
            length,
            checksum: field(28),
            header,
        })
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        // Do not remove a foreign file even if its extension matches.
        self.read(id)?;
        fs::remove_file(self.path(id)?).map_err(|e| e.to_string())
    }

    pub fn write(
        &self,
        header: &Header,
        body: &impl Serialize,
        replace: Option<&str>,
    ) -> Result<String, String> {
        header.validate(&self.profile)?;
        if let Some(id) = replace {
            self.read(id)?;
        }
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let mut id;
        let (mut file, temp) = loop {
            let suffix = SERIAL
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(u64::from(std::process::id()) << 32);
            id = format!("{:016x}{suffix:016x}", header.time_ms);
            let path = self.path(&id)?;
            if path.try_exists().map_err(|e| e.to_string())? {
                continue;
            }
            let temp = path.with_extension("tmp");
            match File::create_new(&temp) {
                Ok(file) => break (file, Temp(temp)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        };
        write_record(&mut file, header, body).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let target = replace.unwrap_or(&id);
        // Commit only a complete, durable record; the previous file survives all
        // failures up to this same-directory rename. No delete-before-replace.
        fs::rename(&temp.0, self.path(target)?).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        if let Ok(directory) = File::open(&self.root) {
            let _ = directory.sync_all();
        }
        Ok(target.to_owned())
    }
}

impl Source {
    pub fn decode(mut self) -> Result<(Header, Body), String> {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(self.length as usize)
            .map_err(|_| BAD)?;
        Read::by_ref(&mut self.file)
            .take(self.length)
            .read_to_end(&mut bytes)
            .map_err(|_| BAD)?;
        if self.length != bytes.len() as u64 || crc32fast::hash(&bytes) != self.checksum {
            return Err(BAD.into());
        }
        let body: Body = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
        if !body.view.valid(&self.header.profile)
            || !body.view.script_camera.valid(self.header.tick)
            || body
                .view
                .lines
                .as_ref()
                .is_some_and(|lines| !lines.valid(self.header.tick))
            || !body.motion.saved_positions_valid()
        {
            return Err(BAD.into());
        }
        Ok((self.header, body))
    }
}

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct BodyWriter<'a> {
    file: &'a mut File,
    crc: crc32fast::Hasher,
    len: u64,
}

impl Write for BodyWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > MAX_BODY - self.len {
            return Err(io::Error::other("存档数据过大。"));
        }
        let n = self.file.write(bytes)?;
        self.crc.update(&bytes[..n]);
        self.len += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn write_record(file: &mut File, header: &Header, body: &impl Serialize) -> io::Result<()> {
    let meta = serde_json::to_vec(header)?;
    if meta.len() as u64 > u64::from(MAX_HEADER) {
        return Err(io::Error::other("存档标题过长。"));
    }
    file.seek(SeekFrom::Start(PREFIX))?;
    file.write_all(&meta)?;
    let mut out = BufWriter::new(BodyWriter {
        file,
        crc: crc32fast::Hasher::new(),
        len: 0,
    });
    serde_json::to_writer(&mut out, body)?;
    let BodyWriter { file, crc, len } = out.into_inner().map_err(|e| e.into_error())?;
    file.rewind()?;
    file.write_all(MAGIC)?;
    file.write_all(&VERSION.to_le_bytes())?;
    file.write_all(&(meta.len() as u32).to_le_bytes())?;
    file.write_all(&len.to_le_bytes())?;
    file.write_all(&crc32fast::hash(&meta).to_le_bytes())?;
    file.write_all(&crc.finalize().to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::super::{Body, Config, Game, Header, Journal, Motion, Setup, View};
    use super::*;
    use crate::config::default_map_for_profile;
    use crate::game::{Canvas, Request};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "r21-save-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn store(&self, profile: &str) -> Store {
            Store {
                root: self.0.clone(),
                profile: profile.into(),
            }
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> (Header, Body) {
        let header = Header {
            name: "前线 / Δ".into(),
            time_ms: 12345,
            map: "tiny.map".into(),
            profile: "yuri".into(),
            faction: 0,
            campaign: false,
            difficulty: Default::default(),
            setup: Setup::default(),
            tick: 12,
            speed: 5,
            assets: 42,
            mission_globals: 1 << 13,
        };
        let view = View {
            elapsed: 143,
            paused: false,
            camera: (100, 400),
            script_camera: Default::default(),
            bookmarks: [None; 4],
            follow: None,
            groups: Default::default(),
            selected: vec![6, 3, 4],
            inspected: None,
            lines: None,
            sidebar: Default::default(),
            attachments: Default::default(),
            lobby_countries: None,
            lobby_faction: None,
            lobby_seed: None,
        };
        let body = Body {
            stamp: 1234,
            state_crc: 17,
            view,
            motion: Motion::default(),
            journal: Journal::default(),
        };
        (header, body)
    }

    #[test]
    fn local_save_directory_unicode_overwrite_order_profile_and_delete() {
        let dir = Directory::new();
        let store = dir.store("yuri");
        let (mut header, body) = fixture();
        assert!(store.list().unwrap().is_empty());
        let a = store.write(&header, &body, None).unwrap();
        assert_eq!(store.list().unwrap(), [header.info(&a)]);
        assert!(dir.store("ra2").list().unwrap().is_empty());
        assert!(store.read("../outside").is_err());
        assert!(store.delete("outside").is_err());
        assert_eq!(
            store.read(&a).unwrap().decode().unwrap().1.view.selected,
            [6, 3, 4]
        );
        header.time_ms += 1;
        header.name = "同一张地图".into();
        let b = store.write(&header, &body, None).unwrap();
        assert_ne!(a, b);
        assert_eq!(store.list().unwrap()[0].id, b);
        header.time_ms += 1;
        header.name = "覆写".into();
        assert_eq!(store.write(&header, &body, Some(&a)).unwrap(), a);
        assert_eq!(store.list().unwrap()[0], header.info(&a));
        assert_eq!(store.list().unwrap().len(), 2);
        header.name.clear();
        assert!(store.write(&header, &body, Some(&a)).is_err());
        assert_eq!(store.read(&a).unwrap().header.name, "覆写");
        store.delete(&a).unwrap();
        assert_eq!(store.list().unwrap()[0].id, b);
        assert!(store.read(&a).is_err());
    }

    #[test]
    fn checksummed_files_still_require_valid_scenario_and_view_parameters() {
        let dir = Directory::new();
        let store = dir.store("yuri");
        let (mut header, mut body) = fixture();
        body.view.lobby_faction = Some(u8::MAX);
        let id = store.write(&header, &body, None).unwrap();
        assert!(store.read(&id).unwrap().decode().is_err());
        header.setup.unit_count = u32::MAX;
        assert!(store.write(&header, &body, None).is_err());
        header.setup = Setup::default();
        header.map = "../outside.map".into();
        assert!(store.write(&header, &body, None).is_err());
    }

    #[test]
    fn prior_journals_remain_on_disk_but_are_not_offered_for_replay() {
        let dir = Directory::new();
        let store = dir.store("yuri");
        let (header, body) = fixture();
        let id = store.write(&header, &body, None).unwrap();
        let path = store.path(&id).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        for version in [1u32, 2] {
            bytes[8..12].copy_from_slice(&version.to_le_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!(matches!(store.read(&id), Err(err) if err == VERSION_MISMATCH));
            assert!(store.list().unwrap().is_empty());
            assert!(store.write(&header, &body, Some(&id)).is_err());
            assert!(store.delete(&id).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn damaged_version_truncation_lengths_and_body_are_detected() {
        let dir = Directory::new();
        let store = dir.store("yuri");
        let (header, body) = fixture();
        let id = store.write(&header, &body, None).unwrap();
        let path = store.path(&id).unwrap();
        let bytes = fs::read(&path).unwrap();
        for i in [0, 8, 12, 16, 24, 32, bytes.len() - 1] {
            let mut damaged = bytes.clone();
            damaged[i] ^= 1;
            fs::write(&path, &damaged).unwrap();
            assert!(
                store.read(&id).and_then(Source::decode).is_err(),
                "byte {i}"
            );
        }
        for n in [0, 31, 48, bytes.len() - 1] {
            fs::write(&path, &bytes[..n]).unwrap();
            assert!(store.read(&id).is_err());
        }
    }

    #[test]
    #[ignore = "requires mounted game resources in RERA21_ASSETS"]
    fn mounted_saved_game_rebuilds_and_continues_then_rejects_asset_drift() {
        let root = PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        for profile in ["ra2", "yuri"] {
            let dir = Directory::new();
            let store = dir.store(profile);
            let cfg = Config {
                profile: profile.into(),
                roots: vec![root.clone()],
                map: default_map_for_profile(profile).into(),
                campaign: false,
                difficulty: Default::default(),
                mission_globals: 0,
                faction_pinned: false,
                faction: 0,
                speed: 6,
                direct: true,
                offscreen: true,
                frames: Some(8),
                snapshot: None,
                script: None,
                setup: Setup {
                    seed: Some(526),
                    assists: rera21_match::battle::SkirmishAssists {
                        miner_lane: true,
                        ai_exit: true,
                    },
                    ..Setup::default()
                },
            };
            let mut game = Game::new(cfg).unwrap();
            let (id, x, y) = match &game.state {
                Some(crate::game::BattleResponse::State { units, .. }) => {
                    let unit = units.iter().find(|u| u.side == 0 && u.kind == 1).unwrap();
                    (unit.id, unit.x, unit.y)
                }
                _ => panic!("no live units"),
            };
            game.input.selected = vec![id];
            game.input.groups[1] = vec![id];
            game.dispatch(Request::Move {
                ids: vec![id],
                x: x + 3,
                y: y + 3,
            });
            game.run_steps(11);
            game.open_battle_menu();
            let saved_cam = game.cam;
            game.save_to(&store, "侧翼", None).unwrap();
            let slot = store.list().unwrap().pop().unwrap();
            assert_eq!(slot.tick, 11);
            game.close_battle_menu();
            game.run_steps(37);
            let original = game.session.as_ref().unwrap().saved_state();
            let signature = game.session.as_ref().unwrap().save_stamp();
            game.input.groups[1].clear();
            game.pan_cam(100, 100);
            game.open_battle_menu();
            let mut canvas = Canvas::new();
            // A loaded journal has its own policies, independent of local options.
            game.cfg.setup.assists = Default::default();
            game.start_restore(store.read(&slot.id).unwrap()).unwrap();
            for _ in 0..3 {
                game.frame_save_load(&mut canvas);
            }
            assert_eq!(game.tick(), 11);
            assert!(game.cfg.setup.assists.miner_lane && game.cfg.setup.assists.ai_exit);
            assert!(!game.hud.menu && !game.hud.paused);
            assert_eq!(game.input.groups[1], [id]);
            assert_eq!(game.cam, saved_cam);
            game.run_steps(37);
            assert_eq!(signature, game.session.as_ref().unwrap().save_stamp());
            assert_eq!(original, game.session.as_ref().unwrap().saved_state());
            game.start_restore(store.read(&slot.id).unwrap()).unwrap();
            game.saves.cancel_load();
            for _ in 0..3 {
                game.frame_save_load(&mut canvas);
            }
            assert!(!game.saves.loading());
            assert_eq!(signature, game.session.as_ref().unwrap().save_stamp());
            assert_eq!(original, game.session.as_ref().unwrap().saved_state());
            let mut bad = store.read(&slot.id).unwrap();
            bad.header.assets ^= 1;
            game.start_restore(bad).unwrap();
            for _ in 0..3 {
                game.frame_save_load(&mut canvas);
            }
            assert!(!game.is_loading());
            assert_eq!(game.tick(), 48);
            assert_eq!(signature, game.session.as_ref().unwrap().save_stamp());
            game.leave_battle();
            assert!(game.cfg.setup.assists.disabled());
        }
    }
}
