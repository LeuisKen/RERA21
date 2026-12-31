//! Standalone media WASM: archive index ops plus delegated decode commands.
#![deny(unsafe_code)]

mod decode;
pub mod movie;

use rera21_assets::archive::Archive;
use serde_json::{Value, json};

const MAX_MOVIE_BYTES: usize = 64_000_000;
const MAX_MOUNT_PREFIX: usize = 787_000;

/// Native entry for archive and decode commands. One Archive per Media value.
#[derive(Default)]
pub struct Media {
    archive: Archive,
    player: movie::Player,
}

impl Media {
    pub fn run(&mut self, cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
        let op = cmd
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing op".to_string())?;
        match op {
            "bikSources" => self.movie_sources(cmd),
            "bikOpen" => {
                if bytes.len() > MAX_MOVIE_BYTES {
                    self.player = movie::Player::default();
                    return Err("movie too large".into());
                }
                let meta = self.player.start(
                    cmd,
                    movie::Body {
                        bytes: bytes.to_vec(),
                        start: 0,
                    },
                )?;
                Ok((meta, Vec::new()))
            }
            "bikNext" => {
                let mut data = Vec::new();
                let meta = self.player.next(cmd, &mut data, |_, _| {})?;
                Ok((meta, data))
            }
            "bikSeek" => {
                self.player.seek(req_usize(cmd, "frame")?)?;
                Ok((json!({}), Vec::new()))
            }
            "bikClose" => {
                self.player = movie::Player::default();
                Ok((json!({}), Vec::new()))
            }
            "mount" => self.mount(cmd, bytes),
            "get" => self.get(cmd),
            "promote" => self.promote(cmd),
            "reset" => {
                *self = Self::default();
                Ok((json!({}), Vec::new()))
            }
            _ => decode::run(cmd, bytes),
        }
    }

    /// Return the indices to mount, in lookup order, without loading pack bodies.
    fn movie_sources(&self, cmd: &Value) -> Result<(Value, Vec<u8>), String> {
        use rera21_profiles::classic::{self, RA2, YURI, is_md_pack};
        let games = classic::builtins();
        let profile = games
            .resolve(req_str(cmd, "profile")?)
            .ok_or("unknown movie profile")?;
        let names = cmd["names"].as_array().ok_or("missing movie archives")?;
        let yuri = profile.id == YURI.id;
        let priority = profile
            .module
            .prefer_local_archives
            .iter()
            .chain(profile.module.required_local_archives)
            .chain(RA2.module.required_local_archives);
        let mut sources = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let name = name
                .as_str()
                .ok_or("invalid archive name")?
                .to_ascii_lowercase();
            let md = is_md_pack(&name);
            if !name.ends_with(".mix")
                || (!yuri && md)
                || (yuri && !md && classic::MOVIE_PACKS.contains(&name.as_str()))
            {
                continue;
            }
            let rank = priority
                .clone()
                .position(|&pack| pack == name)
                .unwrap_or(usize::MAX);
            sources.push((rank, !md, name, index));
        }
        sources.sort_unstable();
        let order: Vec<_> = sources.into_iter().map(|s| s.3).collect();
        Ok((
            json!({"sources":order,"prefix":MAX_MOUNT_PREFIX}),
            Vec::new(),
        ))
    }

    fn mount(&mut self, cmd: &Value, bytes: &[u8]) -> Result<(Value, Vec<u8>), String> {
        if bytes.len() > MAX_MOUNT_PREFIX {
            return Err(format!("headerPrefix exceeds {MAX_MOUNT_PREFIX} bytes"));
        }
        let source = req_u32(cmd, "source")?;
        let base = req_usize(cmd, "base")?;
        let name = req_str(cmd, "name")?;
        let total = req_usize(cmd, "total")?;
        let count = self.archive.mount(source, base, name, bytes, total)?;
        Ok((json!({ "count": count }), Vec::new()))
    }

    fn get(&self, cmd: &Value) -> Result<(Value, Vec<u8>), String> {
        let name = req_str(cmd, "name")?;
        match self.archive.locate(name) {
            Some(loc) => Ok((
                json!({
                    "source": loc.source,
                    "offset": loc.offset,
                    "len": loc.len,
                    "archive": loc.archive,
                }),
                Vec::new(),
            )),
            None => Ok((json!({ "missing": true }), Vec::new())),
        }
    }

    fn promote(&mut self, cmd: &Value) -> Result<(Value, Vec<u8>), String> {
        let names = cmd
            .get("names")
            .and_then(Value::as_array)
            .ok_or_else(|| "missing names".to_string())?;
        let mut owned = Vec::with_capacity(names.len());
        for name in names {
            let s = name
                .as_str()
                .ok_or_else(|| "invalid names entry".to_string())?;
            owned.push(s);
        }
        self.archive.promote(&owned);
        Ok((json!({}), Vec::new()))
    }
}

fn req_u32(cmd: &Value, key: &str) -> Result<u32, String> {
    cmd.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("missing or invalid {key}"))
}

fn req_usize(cmd: &Value, key: &str) -> Result<usize, String> {
    cmd.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("missing or invalid {key}"))
}

fn req_str<'a>(cmd: &'a Value, key: &str) -> Result<&'a str, String> {
    cmd.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing or invalid {key}"))
}

#[cfg(target_arch = "wasm32")]
mod wasm_abi {
    use super::Media;
    use serde_json::{Value, json};
    use std::cell::RefCell;

    pub(super) const MAX_INPUT: usize = 64 * 1024 * 1024;

    #[derive(Default)]
    pub(super) struct Instance {
        pub media: Media,
        pub input: Vec<u8>,
        pub output: Vec<u8>,
    }

    thread_local! {
        pub(super) static INSTANCE: RefCell<Instance> = RefCell::new(Instance::default());
    }

    pub(super) fn ptr_as_u32(ptr: *mut u8) -> u32 {
        ptr as usize as u32
    }

    pub(super) fn pack_header(meta: &Value, out: &mut Vec<u8>) {
        let json_bytes =
            serde_json::to_vec(meta).unwrap_or_else(|_| br#"{"error":"encode failed"}"#.to_vec());
        out.clear();
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&json_bytes);
    }

    pub(super) fn pack_output(meta: &Value, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(128 + data.len());
        pack_header(meta, &mut out);
        out.extend_from_slice(data);
        out
    }

    pub(super) fn pack_error(message: impl Into<String>) -> Vec<u8> {
        pack_output(&json!({ "error": message.into() }), &[])
    }
}

/// Reserve input memory for this request; returns pointer or 0 on bad length.
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(export_name = "media_input")]
pub extern "C" fn media_input(len: u32) -> u32 {
    use wasm_abi::{INSTANCE, MAX_INPUT, ptr_as_u32};
    let len = len as usize;
    if len == 0 || len > MAX_INPUT {
        return 0;
    }
    INSTANCE.with(|cell| {
        let mut inst = cell.borrow_mut();
        inst.input.clear();
        inst.input.resize(len, 0);
        ptr_as_u32(inst.input.as_mut_ptr())
    })
}

/// Parse header JSON + trailing bytes, run Media, pack output; returns output length.
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(export_name = "media_run")]
pub extern "C" fn media_run(header_len: u32) -> u32 {
    use wasm_abi::{INSTANCE, Instance, pack_error, pack_header, pack_output};
    INSTANCE.with(|cell| {
        let Instance {
            media,
            input,
            output,
        } = &mut *cell.borrow_mut();
        let n = header_len as usize;
        let mut run = || -> Result<(), String> {
            let header = input.get(..n).ok_or("header_len exceeds input")?;
            if header.is_empty() {
                return Err("header_len is 0".into());
            }
            let cmd: Value =
                serde_json::from_slice(header).map_err(|e| format!("invalid header JSON: {e}"))?;
            match cmd.get("op").and_then(Value::as_str) {
                Some("bikOpen") => {
                    let body = movie::Body {
                        bytes: std::mem::take(input),
                        start: n,
                    };
                    let meta = media.player.start(&cmd, body)?;
                    pack_header(&meta, output);
                }
                Some("bikNext") => {
                    media.player.next(&cmd, output, pack_header)?;
                }
                _ => {
                    let (meta, data) = media.run(&cmd, &input[n..])?;
                    *output = pack_output(&meta, &data);
                }
            }
            Ok(())
        };
        if let Err(err) = run() {
            *output = pack_error(err);
        }
        output.len() as u32
    })
}

/// Pointer to packed output (4-byte LE JSON length, UTF-8 JSON, then binary).
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(export_name = "media_output")]
pub extern "C" fn media_output() -> u32 {
    use wasm_abi::{INSTANCE, ptr_as_u32};
    INSTANCE.with(|cell| {
        let mut inst = cell.borrow_mut();
        if inst.output.is_empty() {
            return 0;
        }
        ptr_as_u32(inst.output.as_mut_ptr())
    })
}
