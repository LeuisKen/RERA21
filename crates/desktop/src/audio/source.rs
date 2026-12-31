//! Logical sources never read past their owning MIX entry. One-shot samples
//! are decoded on demand. A music stream only retains the current packet.
use crate::library::Library;
#[cfg(target_arch = "wasm32")]
use crate::library::read_file_range;
use rera21_assets::audio::{AudioEntry, decode_pcm, decode_wav};
#[cfg(not(target_arch = "wasm32"))]
use std::fs::File as Reader;
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Region {
    path: Arc<PathBuf>,
    offset: u64,
    len: u64,
}
impl Region {
    pub fn find(lib: &Library, name: &str) -> Option<Self> {
        let (path, offset, len) = lib.audio_region(name)?;
        offset.checked_add(len)?;
        Some(Self {
            path: Arc::new(path),
            offset,
            len,
        })
    }
    pub fn part(&self, offset: u32, size: u32) -> Option<Self> {
        let len = u64::from(size);
        let begin = u64::from(offset);
        (begin + len <= self.len).then(|| Self {
            path: self.path.clone(),
            offset: self.offset + begin,
            len,
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn open(&self) -> Option<Reader> {
        let mut f = Reader::open(&*self.path).ok()?;
        f.seek(SeekFrom::Start(self.offset)).ok()?;
        Some(f)
    }

    #[cfg(target_arch = "wasm32")]
    fn open(&self) -> Option<Reader> {
        Some(Reader {
            path: self.path.clone(),
            start: self.offset,
            cursor: self.offset,
            end: self.offset.checked_add(self.len)?,
        })
    }

    #[cfg(target_arch = "wasm32")]
    fn bytes(&self) -> Option<Vec<u8>> {
        // Use the host buffer directly for large one-shot samples.
        read_file_range(&self.path, self.offset, self.len).ok()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn bytes(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![0; usize::try_from(self.len).ok()?];
        self.open()?.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

/// Keep absolute archive offsets like a native File, but expose only the
/// selected MIX region. Header scans and music packets use the same decoder.
#[cfg(target_arch = "wasm32")]
struct Reader {
    path: Arc<PathBuf>,
    start: u64,
    cursor: u64,
    end: u64,
}

#[cfg(target_arch = "wasm32")]
impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = (self.end - self.cursor).min(out.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        let data =
            read_file_range(&self.path, self.cursor, n as u64).map_err(std::io::Error::other)?;
        out[..n].copy_from_slice(&data);
        self.cursor += n as u64;
        Ok(n)
    }
}

#[cfg(target_arch = "wasm32")]
impl Seek for Reader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let at = match from {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.cursor.checked_add_signed(by),
            SeekFrom::End(by) => self.end.checked_add_signed(by),
        }
        .filter(|at| (self.start..=self.end).contains(at))
        .ok_or(std::io::ErrorKind::InvalidInput)?;
        self.cursor = at;
        Ok(at)
    }
}

pub(super) struct Pcm {
    pub hz: u32,
    pub channels: usize,
    pub samples: Vec<i16>,
}
impl Pcm {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }
    #[inline]
    pub fn at(&self, i: usize) -> [f32; 2] {
        let j = i * self.channels;
        [
            self.samples[j] as f32,
            self.samples[j + self.channels - 1] as f32,
        ]
    }
}

pub(super) struct Clip {
    pub name: String,
    pub data: Region,
    pub index: Option<AudioEntry>,
    pub cache: Option<Arc<Pcm>>,
    pub failed: bool,
}
impl Clip {
    pub fn decode(&mut self) -> Option<Arc<Pcm>> {
        if let Some(cached) = &self.cache {
            return Some(cached.clone());
        }
        if self.failed {
            return None;
        }
        self.failed = true;
        if self.data.len > 64 * 1024 * 1024 {
            return None;
        }
        let bytes = self.data.bytes()?;
        let (hz, channels, samples) = match &self.index {
            Some(e) => (
                e.sample_rate,
                1 + (e.flags & 1),
                decode_pcm(&bytes, e.flags, e.chunk_size).ok()?,
            ),
            None => decode_wav(&bytes).ok()?,
        };
        if hz == 0 || samples.is_empty() {
            return None;
        }
        let pcm = Arc::new(Pcm {
            hz,
            channels: channels as usize,
            samples,
        });
        self.cache = Some(pcm.clone());
        self.failed = false;
        Some(pcm)
    }
}

#[derive(Clone)]
pub(super) struct Track {
    pub name: String,
    pub repeat: bool,
    pub data: Region,
    pub hz: u32,
    pub frames: u64,
    channels: usize,
    flags: u32,
    block: u32,
}

fn word(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn dword(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

impl Track {
    pub fn read(lib: &Library, name: &str, repeat: bool) -> Option<Self> {
        let mut region = Region::find(lib, name)?;
        let mut f = region.open()?;
        let mut riff = [0; 12];
        f.read_exact(&mut riff).ok()?;
        if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
            return None;
        }
        let size = u64::from(dword(&riff[4..])) + 8;
        if size > region.len {
            return None;
        }
        let mut fmt = None;
        let mut fact = None;
        let mut audio = None;
        let mut off = 12;
        while off + 8 <= size {
            f.seek(SeekFrom::Start(region.offset + off)).ok()?;
            let mut chunk = [0; 8];
            f.read_exact(&mut chunk).ok()?;
            off += 8;
            let n = u64::from(dword(&chunk[4..]));
            if n + off > size {
                return None;
            }
            match &chunk[..4] {
                b"fmt " if n >= 16 => {
                    let mut data = [0; 16];
                    f.read_exact(&mut data).ok()?;
                    fmt = Some(data);
                }
                b"fact" if n >= 4 => {
                    let mut data = [0; 4];
                    f.read_exact(&mut data).ok()?;
                    fact = Some(dword(&data));
                }
                b"data" => audio = Some((off, n)),
                _ => {}
            }
            off += n + (n & 1);
        }
        let (offset, bytes) = audio?;
        region.offset += offset;
        region.len = bytes;
        let h = fmt?;
        let hz = dword(&h[4..]);
        let channels = word(&h[2..]) as usize;
        let block = u32::from(word(&h[12..]));
        if !(1..=2).contains(&channels) || hz == 0 || block == 0 {
            return None;
        }
        let ch = channels as u64;
        let (flags, max_frames) = match (word(&h), word(&h[14..])) {
            (1, 16) if u64::from(block) == ch * 2 => (6, bytes / (ch * 2)),
            (17, 4) if u64::from(block) >= 4 * ch => {
                let span = u64::from(block);
                let count = |len: u64| {
                    if len < 4 * ch {
                        0
                    } else {
                        1 + (len - 4 * ch) * 2 / ch
                    }
                };
                (12, (bytes / span) * count(span) + count(bytes % span))
            }
            _ => return None,
        };
        let frames = fact
            .filter(|&x| x != 0)
            .map_or(max_frames, |x| max_frames.min(x.into()));
        if frames == 0 {
            return None;
        }
        Some(Self {
            name: name.into(),
            repeat,
            data: region,
            hz,
            frames,
            channels,
            flags: flags + (channels - 1) as u32,
            block,
        })
    }
    // The playlist shows nominal duration, including ADPCM block headers.
    // Playback stops at the decoded sample count from the fact chunk.
    pub fn display_seconds(&self) -> u64 {
        let frames = if self.flags & 8 != 0 {
            self.data.len * 2 / self.channels as u64
        } else {
            self.frames
        };
        frames / u64::from(self.hz)
    }
    pub fn open(&self) -> Option<Music> {
        Some(Music {
            file: self.data.open()?,
            track: self.clone(),
            read: 0,
            start: 0,
            at: 0.,
            buffer: Vec::new(),
            pcm: Pcm {
                hz: self.hz,
                channels: self.channels,
                samples: Vec::new(),
            },
        })
    }
}
pub(super) struct Music {
    track: Track,
    file: Reader,
    read: u64,
    start: u64,
    at: f64,
    buffer: Vec<u8>,
    pcm: Pcm,
}
impl Music {
    fn refill(&mut self) -> Option<()> {
        let block = u64::from(self.track.block);
        let n = (self.track.data.len - self.read).min((8192 / block).max(1) * block);
        if n == 0 {
            return None;
        }
        self.buffer.resize(n as usize, 0);
        self.file.read_exact(&mut self.buffer).ok()?;
        self.read += n;
        self.start += self.pcm.frames() as u64;
        self.pcm.samples = decode_pcm(&self.buffer, self.track.flags, self.track.block).ok()?;
        (!self.pcm.samples.is_empty()).then_some(())
    }
    pub fn render(&mut self, output: &mut [[f32; 2]], rate: u32, gain: f32) -> usize {
        let step = f64::from(self.pcm.hz) / f64::from(rate);
        for (i, frame) in output.iter_mut().enumerate() {
            let k = self.at as u64;
            if k >= self.track.frames {
                return i;
            }
            while k >= self.start + self.pcm.frames() as u64 {
                if self.refill().is_none() {
                    return i;
                }
            }
            let sample = self.pcm.at((k - self.start) as usize);
            frame[0] += sample[0] * gain;
            frame[1] += sample[1] * gain;
            self.at += step;
        }
        output.len()
    }
}
