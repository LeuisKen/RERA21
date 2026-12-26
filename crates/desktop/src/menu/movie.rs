//! Optional local Bink menu backdrop via an external ffmpeg process.
//!
//! Decodes `ra2ts_l.bik` (632×570 @ 15fps) through stdin/stdout pipes. The main
//! thread stays nonblocking in live play. Only fixed offscreen capture waits
//! for a due backdrop frame. No frames are written to disk. When ffmpeg is
//! missing or decode fails once, the real SHP backdrop is kept.
//!
//! [`Clip`] adds a one-shot player-local BIK feature presentation: actual frame
//! size / rate, letterboxed onto the canvas, PCM audio via the same
//! ffmpeg process, and Drop/stop reclaim without touching the looping backdrop.

mod subtitles;

use crate::audio::MoviePort;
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

const MOVIE_NAME: &str = "ra2ts_l.bik";
const MOVIE_W: usize = 632;
const MOVIE_H: usize = 570;
const MOVIE_FPS: u64 = 15;
const FRAME_BYTES: usize = MOVIE_W * MOVIE_H * 4;
const FRAME_QUEUE: usize = 3;
const FALLBACK_SHP: &str = "mnscrnl.shp";
const FALLBACK_PAL: &str = "shell.pal";

/// Hard caps for one-shot clips (keeps the frame queue bounded).
const CLIP_MAX_W: u32 = 1920;
const CLIP_MAX_H: u32 = 1080;
const CLIP_MAX_BYTES: usize = 64_000_000;
const CLIP_MIN_BYTES: usize = 64;

/// Looping menu movie drawn at `(0, 0)` into a 632×570 region.
pub struct Movie {
    bik: Option<Arc<Vec<u8>>>,
    fallback: Option<Image>,
    current: Option<Image>,
    session: Option<Session>,
    started: bool,
    cadence: FrameCadence,
    /// Technical faults are logged to stderr once; never drawn on the canvas.
    fault_logged: bool,
}

/// One-shot local BIK clip: centered, aspect-correct, non-blocking draw.
pub struct Clip {
    subtitles: subtitles::Track,
    meta: ClipMeta,
    current: Option<Image>,
    session: Option<Session>,
    cadence: FrameCadence,
    playing: bool,
    fault_logged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClipMeta {
    width: usize,
    height: usize,
    /// Bink frame rate numerator (bytes 28..32).
    fps_num: u32,
    /// Bink frame rate denominator (bytes 32..36); treated as 1 when zero.
    fps_den: u32,
}

/// Only advance on a decoded image. Normal paint jitter preserves the video
/// cadence, but an empty pipe or a missed frame never creates a backlog.
#[derive(Default)]
struct FrameCadence {
    next_ms: Option<f64>,
}

impl FrameCadence {
    fn poll(
        &mut self,
        rx: &Receiver<Image>,
        now_ms: u128,
        fps: f64,
    ) -> Result<Image, TryRecvError> {
        self.take_due(now_ms, fps, || rx.try_recv())
    }

    fn take_due(
        &mut self,
        now_ms: u128,
        fps: f64,
        receive: impl FnOnce() -> Result<Image, TryRecvError>,
    ) -> Result<Image, TryRecvError> {
        let now = now_ms as f64;
        let due = self.next_ms.unwrap_or(now);
        // The menu clock is truncated to whole milliseconds. Compare at
        // that resolution, but keep fractional phase for 15/30 Hz video.
        if now < due.floor() {
            return Err(TryRecvError::Empty);
        }
        let frame = match receive() {
            Ok(frame) => frame,
            Err(err) => {
                self.next_ms = None;
                return Err(err);
            }
        };
        let period = 1000.0 / fps;
        // Re-anchor after a stall, even if several frames are ready in the pipe.
        let start = if now - due >= period { now } else { due };
        self.next_ms = Some(start + period);
        Ok(frame)
    }
}

struct Session {
    audio: Option<(MoviePort, u64)>,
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
        let bik = match load_bik(lib) {
            Ok(bik) => Some(bik),
            Err(err) => {
                eprintln!("menu movie: using static background ({err})");
                None
            }
        };
        Self {
            bik,
            fallback,
            current: None,
            session: None,
            started: false,
            cadence: FrameCadence::default(),
            fault_logged: false,
        }
    }

    /// Present the current frame (or SHP fallback) at `(0, 0)`.
    pub fn draw(&mut self, c: &mut Canvas, now_ms: u128, capture: bool) {
        self.ensure_decoder();
        self.pump_errors();
        self.pump_frames(now_ms, capture);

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
        self.cadence = FrameCadence::default();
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
            self.log_fault("menu movie: ffmpeg not found, using static background");
            return;
        };
        match spawn_session(ffmpeg, bik, LoopMode::Loop, MovieFrameLayout) {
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

    fn pump_frames(&mut self, now_ms: u128, capture: bool) {
        let Some(session) = &self.session else {
            return;
        };
        let fps = MOVIE_FPS as f64;
        let result = if capture {
            // PNG encoding and decoder scheduling must not change the frame index.
            // A stalled external process must not block a capture indefinitely.
            self.cadence.take_due(now_ms, fps, || {
                session
                    .rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .map_err(|err| match err {
                        mpsc::RecvTimeoutError::Timeout => TryRecvError::Empty,
                        mpsc::RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                    })
            })
        } else {
            self.cadence.poll(&session.rx, now_ms, fps)
        };
        match result {
            Ok(img) => self.current = Some(img),
            Err(TryRecvError::Empty) if capture && self.cadence.next_ms.is_none() => {
                self.log_fault("menu movie: capture decoder timed out");
                self.stop();
                self.started = true;
            }
            Err(_) => {}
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

impl Clip {
    /// Open a player-local BIK and start a single-pass decoder (non-blocking).
    pub fn open(lib: &Library, name: &str) -> Result<Self, String> {
        let bik = load_clip_bik(lib, name)?;
        let meta = parse_clip_meta(&bik)?;
        let ffmpeg = resolve_ffmpeg().ok_or_else(|| "menu clip: ffmpeg not found".to_string())?;
        let audio = lib
            .movie_audio
            .clone()
            .filter(|_| bik.get(40..44).is_some_and(|t| t != [0; 4]));
        let session = spawn_session(ffmpeg, bik, LoopMode::Once(audio), meta)?;
        Ok(Self {
            subtitles: subtitles::Track::load(lib, name, meta.fps_num, meta.fps_den),
            meta,
            current: None,
            session: Some(session),
            cadence: FrameCadence::default(),
            playing: true,
            fault_logged: false,
        })
    }

    /// Draw the current frame centered. Returns `true` while playing, `false` when
    /// finished or failed. Drop (or a false return that stops) reclaims the decoder.
    pub fn draw(&mut self, c: &mut Canvas, now_ms: u128) -> bool {
        if !self.advance(now_ms, |_, _| {}) {
            return false;
        }
        if let Some(img) = &self.current {
            blit_fit_center(c, img);
            self.subtitles.overlay(c);
        }
        true
    }

    /// Radar playback sends caption lines to the tactical message list.
    pub(crate) fn draw_radar(
        &mut self,
        c: &mut Canvas,
        now_ms: u128,
        rect: (i32, i32, i32, i32),
        post: impl FnMut(&str, u32),
    ) -> bool {
        if !self.advance(now_ms, post) {
            return false;
        }
        if let Some(img) = &self.current {
            let (x, y, w, h) = rect;
            let (dw, dh, dx, dy) = fit_center(img.w, img.h, w.max(0) as usize, h.max(0) as usize);
            c.rect(x, y, w, h, [0, 0, 0, 255]);
            blit_scaled(c, img, dw, dh, x + dx, y + dy);
        }
        true
    }

    fn advance(&mut self, now_ms: u128, post: impl FnMut(&str, u32)) -> bool {
        if self.playing {
            self.pump_errors();
            if self.playing {
                self.pump_frames(now_ms, post);
            }
            if !self.playing {
                self.stop();
            }
        }
        self.playing
    }

    fn stop(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.shutdown();
        }
        self.playing = false;
    }

    fn pump_errors(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        match session.err_rx.try_recv() {
            Ok(msg) => {
                self.log_fault(&msg);
                self.playing = false;
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => {}
        }
    }

    fn pump_frames(&mut self, now_ms: u128, post: impl FnMut(&str, u32)) {
        let Some(session) = &self.session else {
            return;
        };
        match self.cadence.poll(&session.rx, now_ms, self.meta.fps()) {
            Ok(img) => {
                self.subtitles.picture(post);
                self.current = Some(img);
            }
            Err(TryRecvError::Empty) => {}
            // The queue is checked only when the last displayed frame is due to end.
            Err(TryRecvError::Disconnected) => {
                if self.current.is_none() {
                    self.log_fault("menu clip: ffmpeg produced no frames");
                }
                self.playing = false;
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

impl Drop for Clip {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ClipMeta {
    fn fps(self) -> f64 {
        let den = if self.fps_den == 0 { 1 } else { self.fps_den };
        f64::from(self.fps_num) / f64::from(den)
    }

    fn frame_bytes(self) -> usize {
        self.width.saturating_mul(self.height).saturating_mul(4)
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
        if let Some((port, id)) = self.audio.take() {
            port.end(id);
        }
    }
}

enum LoopMode {
    Loop,
    Once(Option<MoviePort>),
}

trait FrameLayout: Copy + Send + 'static {
    fn width(self) -> usize;
    fn height(self) -> usize;
    fn frame_bytes(self) -> usize;
}

#[derive(Clone, Copy)]
struct MovieFrameLayout;

impl FrameLayout for MovieFrameLayout {
    fn width(self) -> usize {
        MOVIE_W
    }
    fn height(self) -> usize {
        MOVIE_H
    }
    fn frame_bytes(self) -> usize {
        FRAME_BYTES
    }
}

impl FrameLayout for ClipMeta {
    fn width(self) -> usize {
        self.width
    }
    fn height(self) -> usize {
        self.height
    }
    fn frame_bytes(self) -> usize {
        self.frame_bytes()
    }
}

fn spawn_session<L: FrameLayout>(
    ffmpeg: PathBuf,
    bik: Arc<Vec<u8>>,
    mode: LoopMode,
    layout: L,
) -> Result<Session, String> {
    let (tx, rx) = mpsc::sync_channel::<Image>(FRAME_QUEUE);
    let (err_tx, err_rx) = mpsc::sync_channel::<String>(1);
    let running = Arc::new(AtomicBool::new(true));
    let child_slot = Arc::new(Mutex::new(None));
    let running_worker = Arc::clone(&running);
    let child_worker = Arc::clone(&child_slot);

    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let audio = if let LoopMode::Once(Some(port)) = &mode {
        let id = SERIAL.fetch_add(1, Ordering::Relaxed);
        port.begin(id);
        Some((port.clone(), id))
    } else {
        None
    };
    let sink = audio.clone();
    let worker = thread::spawn(move || match mode {
        LoopMode::Loop => decoder_loop(
            ffmpeg,
            bik,
            tx,
            err_tx,
            running_worker,
            child_worker,
            layout,
        ),
        LoopMode::Once(_) => clip_decoder_once(
            ffmpeg,
            bik,
            tx,
            err_tx,
            running_worker,
            child_worker,
            layout,
            sink,
        ),
    });

    Ok(Session {
        audio,
        running,
        child_slot,
        worker: Some(worker),
        rx,
        err_rx,
    })
}

fn decoder_loop<L: FrameLayout>(
    ffmpeg: PathBuf,
    bik: Arc<Vec<u8>>,
    tx: SyncSender<Image>,
    err_tx: SyncSender<String>,
    running: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    layout: L,
) {
    while running.load(Ordering::SeqCst) {
        match run_pass(&ffmpeg, &bik, &tx, &running, &child_slot, layout, None) {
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

fn clip_decoder_once<L: FrameLayout>(
    ffmpeg: PathBuf,
    bik: Arc<Vec<u8>>,
    tx: SyncSender<Image>,
    err_tx: SyncSender<String>,
    running: Arc<AtomicBool>,
    child_slot: Arc<Mutex<Option<Child>>>,
    layout: L,
    audio: Option<(MoviePort, u64)>,
) {
    let result = match run_pass(
        &ffmpeg,
        &bik,
        &tx,
        &running,
        &child_slot,
        layout,
        audio.as_ref(),
    ) {
        Err(err)
            if audio.is_some() && running.load(Ordering::SeqCst) && is_audio_fallback_err(&err) =>
        {
            run_pass(&ffmpeg, &bik, &tx, &running, &child_slot, layout, None)
        }
        result => result,
    };
    if let Err(err) = result {
        let _ = err_tx.try_send(err);
    }
    if let Ok(mut slot) = child_slot.lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn is_audio_fallback_err(err: &str) -> bool {
    // Only retry when the with-audio pass delivered nothing — avoids re-sending frames.
    err.contains("produced no frames") || err.contains("failed to start ffmpeg")
}

fn run_pass<L: FrameLayout>(
    ffmpeg: &Path,
    bik: &Arc<Vec<u8>>,
    tx: &SyncSender<Image>,
    running: &AtomicBool,
    child_slot: &Mutex<Option<Child>>,
    layout: L,
    audio: Option<&(MoviePort, u64)>,
) -> Result<(), String> {
    let mut command = Command::new(ffmpeg);
    command.args([
        "-v", "quiet", "-nostdin", "-threads", "1", "-f", "bink", "-i", "pipe:0",
    ]);
    // Video always goes to stdout as raw RGBA.
    command.args([
        "-map", "0:v:0", "-an", "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1",
    ]);
    if let Some((port, _)) = audio {
        // A second raw pipe keeps audio on the same timeline. The decoder
        // must never own an output device, including during silent captures.
        command.args([
            "-map",
            "0:a:0",
            "-vn",
            "-ac",
            "2",
            "-ar",
            &port.rate.to_string(),
            "-f",
            "s16le",
            "pipe:2",
        ]);
    }
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if audio.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|err| format!("menu movie: failed to start ffmpeg ({err})"))?;

    // Register immediately so stop/Drop can kill even before pipes are taken.
    {
        let mut slot = child_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(child);
    }

    let (mut stdin, mut stdout, pcm) = {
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
        (stdin, stdout, child.stderr.take())
    };
    let sound = pcm.zip(audio.cloned()).map(|(mut pcm, (port, id))| {
        thread::spawn(move || {
            let mut bytes = [0; 4096];
            let mut used = 0;
            loop {
                let n = match pcm.read(&mut bytes[used..]) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                used += n;
                if used >= 4 {
                    let frames = bytes[..used]
                        .chunks_exact(4)
                        .map(|p| {
                            [
                                i16::from_le_bytes([p[0], p[1]]),
                                i16::from_le_bytes([p[2], p[3]]),
                            ]
                        })
                        .collect();
                    port.send(id, frames);
                    bytes.copy_within(used / 4 * 4..used, 0);
                    used %= 4;
                }
            }
        })
    });

    let bik_writer = Arc::clone(bik);
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&bik_writer);
        drop(stdin);
    });

    let frame_bytes = layout.frame_bytes();
    let width = layout.width();
    let height = layout.height();
    let mut buf = vec![0u8; frame_bytes];
    let mut frames_out: u64 = 0;
    let mut read_result = Ok(());
    while running.load(Ordering::SeqCst) {
        match stdout.read_exact(&mut buf) {
            Ok(()) => {
                let pixels = std::mem::replace(&mut buf, vec![0u8; frame_bytes]);
                let frame = Image::new(width, height, pixels);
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
    if let Some(t) = sound {
        let _ = t.join();
    }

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
            {
                meta.is_file()
            }
        }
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

fn clip_asset_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("menu clip: empty name".into());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("menu clip: invalid name".into());
    }
    Ok(trimmed)
}

fn load_clip_bik(lib: &Library, name: &str) -> Result<Arc<Vec<u8>>, String> {
    let trimmed = clip_asset_name(name)?;
    if !lib.has(trimmed) {
        return Err(format!("menu clip: missing {trimmed}"));
    }
    let bytes = lib.read(trimmed)?;
    let _ = parse_clip_meta(&bytes)?;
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

fn parse_clip_meta(bytes: &[u8]) -> Result<ClipMeta, String> {
    if bytes.len() < 40 {
        return Err("menu clip: bik header truncated".into());
    }
    if bytes[0] != b'B' || bytes[1] != b'I' || bytes[2] != b'K' {
        return Err("menu clip: not a bik file".into());
    }

    let size_field = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let frames = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let width = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let height = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    let fps_num = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
    let fps_den = u32::from_le_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]);

    if width == 0 || height == 0 || width > CLIP_MAX_W || height > CLIP_MAX_H {
        return Err(format!("menu clip: unsupported size {width}x{height}"));
    }
    if frames == 0 {
        return Err("menu clip: bik has no frames".into());
    }
    if fps_num == 0 {
        return Err("menu clip: invalid frame rate".into());
    }

    let declared = size_field as u64 + 8;
    if declared != bytes.len() as u64 {
        return Err(format!(
            "menu clip: bik size mismatch (header {declared}, bytes {})",
            bytes.len()
        ));
    }
    if bytes.len() < CLIP_MIN_BYTES || bytes.len() > CLIP_MAX_BYTES {
        return Err(format!(
            "menu clip: unexpected bik payload size {}",
            bytes.len()
        ));
    }

    let meta = ClipMeta {
        width: width as usize,
        height: height as usize,
        fps_num,
        fps_den,
    };
    // Queue holds a few RGBA frames; reject layouts that would blow the budget.
    let one = meta.frame_bytes();
    if one == 0 || one.saturating_mul(FRAME_QUEUE + 1) > 32_000_000 {
        return Err(format!(
            "menu clip: frame buffer too large ({width}x{height})"
        ));
    }
    Ok(meta)
}

/// Aspect-correct destination rect centered in `cw`×`ch`.
fn fit_center(src_w: usize, src_h: usize, cw: usize, ch: usize) -> (usize, usize, i32, i32) {
    if src_w == 0 || src_h == 0 || cw == 0 || ch == 0 {
        return (0, 0, 0, 0);
    }
    let sw = src_w as u64;
    let sh = src_h as u64;
    let dw_by_w = cw as u64;
    let dh_by_w = dw_by_w.saturating_mul(sh) / sw;
    let (dw, dh) = if dh_by_w <= ch as u64 {
        (dw_by_w, dh_by_w.max(1))
    } else {
        let dh = ch as u64;
        let dw = dh.saturating_mul(sw) / sh;
        (dw.max(1), dh)
    };
    let dw = (dw as usize).min(cw).max(1);
    let dh = (dh as usize).min(ch).max(1);
    let x = ((cw.saturating_sub(dw)) / 2) as i32;
    let y = ((ch.saturating_sub(dh)) / 2) as i32;
    (dw, dh, x, y)
}

fn blit_fit_center(c: &mut Canvas, img: &Image) {
    let (dw, dh, dx, dy) = fit_center(img.w, img.h, c.w, c.h);
    blit_scaled(c, img, dw, dh, dx, dy);
}

fn blit_scaled(c: &mut Canvas, img: &Image, dw: usize, dh: usize, dx: i32, dy: i32) {
    if dw == 0 || dh == 0 {
        return;
    }
    if dw == img.w && dh == img.h {
        c.blit(img, dx, dy);
        return;
    }
    // Nearest-neighbor scale directly into the canvas (no extra frame buffer).
    let cw = c.w as i32;
    let ch = c.h as i32;
    for row in 0..dh {
        let sy = row.saturating_mul(img.h) / dh;
        let y = dy + row as i32;
        if y < 0 || y >= ch {
            continue;
        }
        let dst_row = y as usize * c.w * 4;
        for col in 0..dw {
            let sx = col.saturating_mul(img.w) / dw;
            let x = dx + col as i32;
            if x < 0 || x >= cw {
                continue;
            }
            let si = (sy * img.w + sx) * 4;
            let di = dst_row + x as usize * 4;
            if si + 4 > img.pixels.len() || di + 4 > c.pixels.len() {
                continue;
            }
            c.pixels[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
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
    use super::{
        CLIP_MAX_BYTES, MOVIE_H, MOVIE_W, clip_asset_name, fit_center, parse_clip_meta,
        validate_bik,
    };

    use super::{FrameCadence, Image, TryRecvError, mpsc};

    fn frame(id: u8) -> Image {
        Image::new(1, 1, vec![id, 0, 0, 255])
    }

    #[test]
    fn capture_requests_exactly_one_image_per_due_backdrop_frame() {
        let mut clock = FrameCadence::default();
        let mut reads = 0;
        for time in [0, 16, 33, 50, 66, 83, 100, 116, 133] {
            let result = clock.take_due(time, 15.0, || {
                reads += 1;
                Ok(frame(reads))
            });
            assert_eq!(result.is_ok(), matches!(time, 0 | 66 | 133));
        }
        assert_eq!(reads, 3);
    }

    #[test]
    fn decoded_frames_do_not_burst_after_a_long_gap() {
        let (tx, rx) = mpsc::sync_channel(3);
        let mut cadence = FrameCadence::default();
        for id in 0..3 {
            tx.send(frame(id)).unwrap();
        }
        drop(tx);
        assert_eq!(cadence.poll(&rx, 0, 15.0), Ok(frame(0)));
        assert_eq!(cadence.poll(&rx, 30_000, 15.0), Ok(frame(1)));
        for t in [30_000, 30_016, 30_050, 30_065] {
            assert_eq!(cadence.poll(&rx, t, 15.0), Err(TryRecvError::Empty));
        }
        assert_eq!(cadence.poll(&rx, 30_067, 15.0), Ok(frame(2)));
        assert_eq!(cadence.poll(&rx, 30_100, 15.0), Err(TryRecvError::Empty));
        assert_eq!(
            cadence.poll(&rx, 30_134, 15.0),
            Err(TryRecvError::Disconnected)
        );
    }

    #[test]
    fn first_frame_and_decoder_starvation_do_not_accumulate_time() {
        let (tx, rx) = mpsc::channel();
        let mut cadence = FrameCadence::default();
        assert_eq!(cadence.poll(&rx, 0, 25.0), Err(TryRecvError::Empty));
        tx.send(frame(1)).unwrap();
        assert_eq!(cadence.poll(&rx, 545, 25.0), Ok(frame(1)));
        assert_eq!(cadence.poll(&rx, 585, 25.0), Err(TryRecvError::Empty));
        tx.send(frame(2)).unwrap();
        tx.send(frame(3)).unwrap();
        assert_eq!(cadence.poll(&rx, 600, 25.0), Ok(frame(2)));
        assert_eq!(cadence.poll(&rx, 625, 25.0), Err(TryRecvError::Empty));
        assert_eq!(cadence.poll(&rx, 640, 25.0), Ok(frame(3)));
    }

    #[test]
    fn video_rate_is_independent_of_display_refresh() {
        for (fps, refresh) in [(15, 60), (15, 75), (15, 120), (30, 30), (30, 60), (60, 60)] {
            let (tx, rx) = mpsc::channel();
            let mut cadence = FrameCadence::default();
            let mut count = 0;
            for _ in 0..=60 * fps {
                tx.send(frame(0)).unwrap();
            }
            for draw in 0..60 * refresh {
                let now_ms = draw * 1000 / refresh;
                if cadence.poll(&rx, now_ms, f64::from(fps)).is_ok() {
                    count += 1;
                }
            }
            assert_eq!(count, 60 * fps, "{fps} fps on a {refresh} Hz display");
        }
    }

    /// Synthetic header matching the measured native Bink LE u32 layout.
    fn synthetic_bik(len: usize) -> Vec<u8> {
        synthetic_bik_sized(len, MOVIE_W as u32, MOVIE_H as u32, 15, 1)
    }

    fn synthetic_bik_sized(len: usize, w: u32, h: u32, fps_num: u32, fps_den: u32) -> Vec<u8> {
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
        bytes[20..24].copy_from_slice(&w.to_le_bytes());
        bytes[24..28].copy_from_slice(&h.to_le_bytes());
        bytes[28..32].copy_from_slice(&fps_num.to_le_bytes());
        bytes[32..36].copy_from_slice(&fps_den.to_le_bytes());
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

    #[test]
    fn clip_meta_reads_actual_size_and_frame_rate() {
        let bytes = synthetic_bik_sized(2_000, 640, 400, 15, 1);
        let meta = parse_clip_meta(&bytes).expect("clip meta");
        assert_eq!(meta.width, 640);
        assert_eq!(meta.height, 400);
        assert_eq!(meta.fps_num, 15);
        assert_eq!(meta.fps_den, 1);
        assert!((meta.fps() - 15.0).abs() < f64::EPSILON);

        let half = synthetic_bik_sized(2_000, 320, 240, 30, 2);
        let meta = parse_clip_meta(&half).expect("clip meta");
        assert!((meta.fps() - 15.0).abs() < f64::EPSILON);

        let den_zero = synthetic_bik_sized(2_000, 320, 240, 12, 0);
        let meta = parse_clip_meta(&den_zero).expect("clip meta");
        assert!((meta.fps() - 12.0).abs() < f64::EPSILON);
    }

    #[test]
    fn clip_meta_rejects_zero_fps_and_oversize() {
        let bad_fps = synthetic_bik_sized(2_000, 320, 240, 0, 1);
        assert!(parse_clip_meta(&bad_fps).is_err());
        let huge = synthetic_bik_sized(2_000, 4000, 3000, 15, 1);
        assert!(parse_clip_meta(&huge).is_err());
        let oversized = synthetic_bik_sized(CLIP_MAX_BYTES + 1, 320, 240, 15, 1);
        assert!(parse_clip_meta(&oversized).is_err());
    }

    #[test]
    fn fit_center_letterboxes_and_pillarboxes() {
        // 640×400 into 1280×960 → scale×2 → 1280×800, y centered.
        let (dw, dh, x, y) = fit_center(640, 400, 1280, 960);
        assert_eq!((dw, dh), (1280, 800));
        assert_eq!(x, 0);
        assert_eq!(y, 80);

        // Taller than wide relative to canvas → pillarbox.
        let (dw, dh, x, y) = fit_center(320, 480, 1280, 960);
        assert_eq!((dw, dh), (640, 960));
        assert_eq!(x, 320);
        assert_eq!(y, 0);

        // Identity when already matching.
        let (dw, dh, x, y) = fit_center(1280, 960, 1280, 960);
        assert_eq!((dw, dh, x, y), (1280, 960, 0, 0));
    }

    #[test]
    fn menu_validate_still_rejects_non_menu_dimensions() {
        let bytes = synthetic_bik_sized(1_000_000, 640, 400, 15, 1);
        assert!(validate_bik(&bytes).is_err());
        assert!(parse_clip_meta(&bytes).is_ok());
    }

    #[test]
    fn clip_asset_name_rejects_paths_and_empty() {
        assert_eq!(clip_asset_name(" intro.bik ").unwrap(), "intro.bik");
        assert!(clip_asset_name("").is_err());
        assert!(clip_asset_name("  ").is_err());
        assert!(clip_asset_name("../x.bik").is_err());
        assert!(clip_asset_name("a\\b.bik").is_err());
        assert!(clip_asset_name("a\0b.bik").is_err());
    }
}
