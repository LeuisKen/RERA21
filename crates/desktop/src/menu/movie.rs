//! Optional local Bink menu backdrop via an external ffmpeg process.
//!
//! Decodes `ra2ts_l.bik` (632×570 @ 15fps) through stdin/stdout pipes. The main
//! thread never blocks on I/O and never unpacks frames to disk. When ffmpeg is
//! missing or decode fails once, the real SHP backdrop is kept.

use crate::canvas::{Canvas, Image};
use crate::library::Library;
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;
use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

const MOVIE_NAME: &str = "ra2ts_l.bik";
const MOVIE_W: usize = 632;
const MOVIE_H: usize = 570;
const MOVIE_FPS: u64 = 15;
const FRAME_BYTES: usize = MOVIE_W * MOVIE_H * 4;
const FRAME_QUEUE: usize = 3;
const FALLBACK_SHP: &str = "mnscrnl.shp";
const FALLBACK_PAL: &str = "shell.pal";

/// Looping menu movie drawn at `(0, 0)` into a 632×570 region.
pub struct Movie {
    bik: Option<Arc<Vec<u8>>>,
    fallback: Option<Image>,
    current: Option<Image>,
    session: Option<Session>,
    started: bool,
    clock: Option<Instant>,
    presented: u64,
    /// Technical faults are logged to stderr once; never drawn on the canvas.
    fault_logged: bool,
}

struct Session {
    running: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    worker: Option<JoinHandle<()>>,
    rx: Receiver<Image>,
    err_rx: Receiver<String>,
}

impl Movie {
    /// Load and validate the local Bink asset; SHP fallback is prepared immediately.
    /// The optional decoder starts on the first [`Self::draw`] only.
    pub fn new(lib: &Library) -> Self {
        let fallback = load_shp_fallback(lib);
        let bik = load_bik(lib).ok();
        Self {
            bik,
            fallback,
            current: None,
            session: None,
            started: false,
            clock: None,
            presented: 0,
            fault_logged: false,
        }
    }

    /// Present the current frame (or SHP fallback) at `(0, 0)`.
    pub fn draw(&mut self, c: &mut Canvas) {
        self.ensure_decoder();
        self.pump_errors();
        self.pump_frames();

        if let Some(img) = &self.current {
            c.blit(img, 0, 0);
        } else if let Some(img) = &self.fallback {
            c.blit(img, 0, 0);
        }
    }

    /// Stop the background decoder and reclaim process/thread resources.
    pub fn stop(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.shutdown();
        }
        self.started = false;
        self.clock = None;
        self.presented = 0;
        self.current = None;
    }

    fn ensure_decoder(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let Some(bik) = self.bik.clone() else {
            return;
        };
        let Some(ffmpeg) = resolve_ffmpeg() else {
            // No local decoder: keep the real SHP backdrop, do not retry.
            return;
        };
        match spawn_session(ffmpeg, bik) {
            Ok(session) => {
                self.session = Some(session);
            }
            Err(err) => self.log_fault(&err),
        }
    }

    fn pump_errors(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        match session.err_rx.try_recv() {
            Ok(msg) => self.log_fault(&msg),
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => {}
        }
    }

    fn pump_frames(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        if self.clock.is_none() {
            self.clock = Some(Instant::now());
        }
        let Some(clock) = self.clock else {
            return;
        };
        let due = (clock.elapsed().as_secs_f64() * MOVIE_FPS as f64).floor() as u64;
        while self.presented <= due {
            match session.rx.try_recv() {
                Ok(img) => {
                    self.current = Some(img);
                    self.presented = self.presented.saturating_add(1);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn log_fault(&mut self, msg: &str) {
        if !self.fault_logged {
            eprintln!("{msg}");
            self.fault_logged = true;
        }
    }
}

impl Drop for Movie {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Session {
    fn shutdown(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        // Drop the live consumer so a blocking `sync_channel` send unblocks.
        let (orphan_tx, orphan_rx) = mpsc::sync_channel(FRAME_QUEUE);
        drop(orphan_tx);
        self.rx = orphan_rx;
        if let Ok(mut slot) = self.child_slot.lock() {
            if let Some(mut child) = slot.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_session(ffmpeg: PathBuf, bik: Arc<Vec<u8>>) -> Result<Session, String> {
    let (tx, rx) = mpsc::sync_channel::<Image>(FRAME_QUEUE);
    let (err_tx, err_rx) = mpsc::sync_channel::<String>(1);
    let running = Arc::new(AtomicBool::new(true));
    let child_slot = Arc::new(Mutex::new(None));
    let running_worker = Arc::clone(&running);
    let child_worker = Arc::clone(&child_slot);

    let worker = thread::spawn(move || {
        decoder_loop(ffmpeg, bik, tx, err_tx, running_worker, child_worker);
    });

    Ok(Session {
        running,
        child_slot,
        worker: Some(worker),
        rx,
        err_rx,
    })
}

fn decoder_loop(
    ffmpeg: PathBuf,
    bik: Arc<Vec<u8>>,
    tx: SyncSender<Image>,
    err_tx: SyncSender<String>,
    running: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
) {
    while running.load(Ordering::SeqCst) {
        match run_pass(&ffmpeg, &bik, &tx, &running, &child_slot) {
            Ok(()) => {
                if !running.load(Ordering::SeqCst) {
                    break;
                }
                // Successful end-of-stream: loop by starting a fresh process once.
            }
            Err(err) => {
                let _ = err_tx.try_send(err);
                break;
            }
        }
    }
    if let Ok(mut slot) = child_slot.lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_pass(
    ffmpeg: &Path,
    bik: &Arc<Vec<u8>>,
    tx: &SyncSender<Image>,
    running: &AtomicBool,
    child_slot: &Mutex<Option<Child>>,
) -> Result<(), String> {
    let child = Command::new(ffmpeg)
        .args([
            "-v", "error", "-nostdin", "-threads", "1", "-f", "bink", "-i", "pipe:0", "-an",
            "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("menu movie: failed to start ffmpeg ({err})"))?;

    // Register immediately so stop/Drop can kill even before pipes are taken.
    {
        let mut slot = child_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(child);
    }

    let (mut stdin, mut stdout) = {
        let mut slot = child_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(child) = slot.as_mut() else {
            // stop/Drop already reaped the just-spawned process.
            return Ok(());
        };
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "menu movie: ffmpeg stdin missing".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "menu movie: ffmpeg stdout missing".to_string())?;
        (stdin, stdout)
    };

    let bik_writer = Arc::clone(bik);
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&bik_writer);
        drop(stdin);
    });

    let mut buf = vec![0u8; FRAME_BYTES];
    let mut frames_out: u64 = 0;
    let mut read_result = Ok(());
    while running.load(Ordering::SeqCst) {
        match stdout.read_exact(&mut buf) {
            Ok(()) => {
                let pixels = std::mem::replace(&mut buf, vec![0u8; FRAME_BYTES]);
                let frame = Image::new(MOVIE_W, MOVIE_H, pixels);
                if tx.send(frame).is_err() {
                    // Consumer dropped (stop/Drop) — not a decode fault.
                    read_result = Ok(());
                    break;
                }
                frames_out = frames_out.saturating_add(1);
            }
            Err(err) => {
                if err.kind() == std::io::ErrorKind::UnexpectedEof {
                    if frames_out == 0 && running.load(Ordering::SeqCst) {
                        read_result = Err("menu movie: ffmpeg produced no frames".into());
                    } else {
                        read_result = Ok(());
                    }
                } else if running.load(Ordering::SeqCst) {
                    read_result = Err(format!("menu movie: ffmpeg read failed ({err})"));
                } else {
                    read_result = Ok(());
                }
                break;
            }
        }
    }

    // Kill the child and close stdout before joining the stdin writer. Otherwise
    // a stop right after spawn can deadlock: writer blocks on a full stdin pipe
    // while the child waits for stdout to be drained.
    drop(stdout);
    if let Ok(mut slot) = child_slot.lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    let _ = writer.join();

    read_result
}

fn resolve_ffmpeg() -> Option<PathBuf> {
    // Absolute path to any legally named ffmpeg binary (custom basename allowed).
    if let Ok(raw) = env::var("RERA21_FFMPEG") {
        let path = PathBuf::from(raw);
        if path.is_absolute() && is_ffmpeg_bin(&path) {
            return Some(path);
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ffmpeg_names() {
                let candidate = dir.join(name);
                if is_ffmpeg_bin(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in ffmpeg_names() {
                let candidate = dir.join(name);
                if is_ffmpeg_bin(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    // Finder launches may have only the system paths in PATH.
    #[cfg(target_os = "macos")]
    for location in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        let path = PathBuf::from(location);
        if is_ffmpeg_bin(&path) {
            return Some(path);
        }
    }
    None
}

fn ffmpeg_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    }
}

fn is_ffmpeg_bin(path: &Path) -> bool {
    if !path_has_legal_name(path) {
        return false;
    }
    match path.metadata() {
        Ok(meta) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                meta.is_file() && meta.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            { meta.is_file() }
        },
        Err(_) => false,
    }
}

fn path_has_legal_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    !name.contains('\0')
}

fn load_bik(lib: &Library) -> Result<Arc<Vec<u8>>, String> {
    if !lib.has(MOVIE_NAME) {
        return Err(format!("menu movie: missing {MOVIE_NAME}"));
    }
    let bytes = lib.read(MOVIE_NAME)?;
    validate_bik(&bytes)?;
    Ok(Arc::new(bytes))
}

fn validate_bik(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 40 {
        return Err("menu movie: bik header truncated".into());
    }
    if bytes[0] != b'B' || bytes[1] != b'I' || bytes[2] != b'K' {
        return Err("menu movie: not a bik file".into());
    }

    // Native Bink LE u32 layout (first ten):
    // [magic, size, frames, largest, last, width, height, fps, ..., ...]
    // Measured ra2ts_l.bik: [magic, 7185128, 431, 49984, 431, 632, 570, 15, 1, 0]
    // Width is bytes 20..24, height 24..28 — not 16/20.
    let size_field = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let frames = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let width = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let height = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);

    if width != MOVIE_W as u32 || height != MOVIE_H as u32 {
        return Err(format!(
            "menu movie: unexpected size {width}x{height} (want {MOVIE_W}x{MOVIE_H})"
        ));
    }
    if frames == 0 {
        return Err("menu movie: bik has no frames".into());
    }

    let declared = size_field as u64 + 8;
    if declared != bytes.len() as u64 {
        return Err(format!(
            "menu movie: bik size mismatch (header {declared}, bytes {})",
            bytes.len()
        ));
    }

    // Real asset is ~7MB; reject tiny or oversized buffers even if the header matches.
    if bytes.len() < 1_000_000 || bytes.len() > 16_000_000 {
        return Err(format!(
            "menu movie: unexpected bik payload size {}",
            bytes.len()
        ));
    }

    Ok(())
}

fn load_shp_fallback(lib: &Library) -> Option<Image> {
    if !lib.has(FALLBACK_SHP) || !lib.has(FALLBACK_PAL) {
        return None;
    }
    let shp_bytes = lib.read(FALLBACK_SHP).ok()?;
    let pal_bytes = lib.read(FALLBACK_PAL).ok()?;
    let shp = Shp::parse(&shp_bytes).ok()?;
    let pal = Palette::parse(&pal_bytes).ok()?;
    if shp.frame_count() == 0 {
        return None;
    }
    let fr = shp.frame(0).ok()?;
    let w = shp.width.max(1);
    let h = shp.height.max(1);
    let mut pixels = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    for row in 0..fr.height {
        let dy = fr.y + row as i32;
        if dy < 0 || dy as usize >= h {
            continue;
        }
        for col in 0..fr.width {
            let dx = fr.x + col as i32;
            if dx < 0 || dx as usize >= w {
                continue;
            }
            let idx = fr.pixels[row * fr.width + col];
            if idx == 0 {
                continue;
            }
            let rgba = pal.rgba(idx, None);
            if rgba[3] == 0 {
                continue;
            }
            let i = (dy as usize * w + dx as usize) * 4;
            pixels[i..i + 4].copy_from_slice(&rgba);
        }
    }
    Some(Image::new(w, h, pixels))
}

#[cfg(test)]
mod tests {
    use super::{MOVIE_H, MOVIE_W, validate_bik};

    /// Synthetic header matching the measured native Bink LE u32 layout.
    fn synthetic_bik(len: usize) -> Vec<u8> {
        assert!(len >= 40);
        let mut bytes = vec![0u8; len];
        bytes[0] = b'B';
        bytes[1] = b'I';
        bytes[2] = b'K';
        bytes[3] = b'i';
        let size_field = (len as u32).wrapping_sub(8);
        bytes[4..8].copy_from_slice(&size_field.to_le_bytes());
        // Measured first ten LE u32 after magic: size, 431, 49984, 431, 632, 570, 15, 1, 0
        bytes[8..12].copy_from_slice(&431u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&49984u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&431u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&(MOVIE_W as u32).to_le_bytes());
        bytes[24..28].copy_from_slice(&(MOVIE_H as u32).to_le_bytes());
        bytes[28..32].copy_from_slice(&15u32.to_le_bytes());
        bytes[32..36].copy_from_slice(&1u32.to_le_bytes());
        bytes[36..40].copy_from_slice(&0u32.to_le_bytes());
        bytes
    }

    #[test]
    fn synthetic_header_reads_width_height_at_offsets_20_and_24() {
        let bytes = synthetic_bik(1_000_000);
        assert_eq!(
            u32::from_le_bytes(bytes[20..24].try_into().unwrap()),
            MOVIE_W as u32
        );
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            MOVIE_H as u32
        );
        // Old 16/20 offsets would see largest-frame / width, not width / height.
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 431);
        assert!(validate_bik(&bytes).is_ok());
    }

    #[test]
    fn synthetic_header_rejects_undersized_payload() {
        let bytes = synthetic_bik(40);
        assert!(validate_bik(&bytes).is_err());
    }
}
