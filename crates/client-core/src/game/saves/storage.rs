//! Versioned local files. Player-entered titles are display data, never paths.
//! Listing requires only the fixed-size prefix and the checked directory record.
use super::{Body, Header, SaveInfo};
use serde::Serialize;
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"R21SAVE\0";
// Journal replay depends on both the simulation rules and the saved view.
// Earlier journals may choose a different walking route on open ground.
const VERSION: u32 = 6;
const PREFIX: u64 = 32;
const MAX_HEADER: u32 = 32 * 1024;
// Cap deserialization of corrupt files independently of the map / actor count.
const MAX_BODY: u64 = 256 * 1024 * 1024;
const BAD: &str = "存档文件损坏。";
const VERSION_MISMATCH: &str = "存档版本不兼容。";
#[cfg(not(target_arch = "wasm32"))]
static SERIAL: AtomicU64 = AtomicU64::new(0);
#[cfg(target_arch = "wasm32")]
const UNAVAILABLE: &str = "浏览器试玩暂不支持本地存档。";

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
    pub fn for_session(cfg: &crate::config::Config) -> Result<Self, String> {
        let mut store = Self::open(&cfg.profile)?;
        if let Some(id) = cfg.mod_id.as_deref() {
            if !crate::mod_session::valid_id(id) {
                return Err("Invalid MOD identifier".into());
            }
            store.root = store.root.join("mods").join(id);
        }
        Ok(store)
    }
    #[cfg(target_arch = "wasm32")]
    pub fn open(_profile: &str) -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    #[cfg(not(target_arch = "wasm32"))]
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

    #[cfg(target_arch = "wasm32")]
    pub fn write(
        &self,
        _header: &Header,
        _body: &impl Serialize,
        _replace: Option<&str>,
    ) -> Result<String, String> {
        Err(UNAVAILABLE.into())
    }

    #[cfg(not(target_arch = "wasm32"))]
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
        if !body.view.valid(&self.header)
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

#[cfg(not(target_arch = "wasm32"))]
struct Temp(PathBuf);
#[cfg(not(target_arch = "wasm32"))]
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct BodyWriter<'a> {
    file: &'a mut File,
    crc: crc32fast::Hasher,
    len: u64,
}

#[cfg(not(target_arch = "wasm32"))]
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

#[cfg(not(target_arch = "wasm32"))]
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
mod tests;
