//! Player-local video. Both hosts use the same decoder, presentation clock,
//! subtitles and sound bus. Only the scheduling of frame reads is platform specific.
#[cfg_attr(target_arch = "wasm32", path = "movie/browser.rs")]
mod playback;
mod subtitles;

use super::font;
use playback::Playback;

use crate::audio::MoviePort;
use crate::canvas::{Canvas, Image};
use crate::library::{Library, MovieRegion, MovieStream};
use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;
use rera21_media::movie::{self, Decoder};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::TryRecvError;
#[cfg(test)]
use std::sync::mpsc::{self, Receiver};

const MOVIE_NAME: &str = "ra2ts_l.bik";
const MOVIE_W: usize = 632;
const MOVIE_H: usize = 570;
const FALLBACK_SHP: &str = "mnscrnl.shp";
const FALLBACK_PAL: &str = "shell.pal";

/// Looping menu movie drawn at `(0, 0)` into a 632×570 region.
pub struct Movie {
    bik: Option<MovieRegion>,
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
    current: Option<Image>,
    session: Option<Session>,
    cadence: FrameCadence,
}

/// Only advance on a decoded image. Normal paint jitter preserves the video
/// cadence, but an empty queue or a missed frame never creates a backlog.
#[derive(Default)]
struct FrameCadence {
    next_ms: Option<f64>,
}

impl FrameCadence {
    #[cfg(test)]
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
        // Re-anchor after a stall, even if several frames are ready in the queue.
        let start = if now - due >= period { now } else { due };
        self.next_ms = Some(start + period);
        Ok(frame)
    }
}

struct Picture {
    image: Image,
    pcm: Vec<[i16; 2]>,
}

struct Pictures {
    decoder: Decoder<MovieStream>,
    converter: Option<movie::Resampler>,
    looping: bool,
}

impl Pictures {
    fn next(&mut self, mut recycled: Option<Vec<u8>>) -> Result<Option<Picture>, String> {
        if let Some(picture) = self.decode(&mut recycled)? {
            return Ok(Some(picture));
        }
        if !self.looping {
            return Ok(None);
        }
        self.decoder.seek_frame(0).map_err(|e| e.to_string())?;
        self.decode(&mut recycled)
    }

    fn decode(&mut self, recycled: &mut Option<Vec<u8>>) -> Result<Option<Picture>, String> {
        let Some(frame) = self.decoder.next_frame().map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let (w, h) = (frame.info.width, frame.info.height);
        let mut pixels = recycled.take().unwrap_or_else(|| vec![0; w * h * 4]);
        frame.rgba(&mut pixels).map_err(|e| e.to_string())?;
        let pcm = match (&mut self.converter, frame.timed_pcm) {
            (Some(c), Some(samples)) => c.convert(samples),
            _ => Vec::new(),
        };
        Ok(Some(Picture {
            image: Image::new(w, h, pixels),
            pcm,
        }))
    }
}

struct Session {
    fps: f64,
    audio: Option<(MoviePort, u64)>,
    playback: Playback,
    queued: Option<Image>,
}

impl Movie {
    /// Resolve the local movie and prepare the SHP fallback immediately.
    /// The decoder starts on the first [`Self::draw`] only.
    pub fn new(lib: &Library) -> Self {
        let fallback = load_shp_fallback(lib);
        let bik = match lib.movie_region(MOVIE_NAME) {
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
        self.pump_frames(now_ms, capture);
        self.draw_current(c);
    }

    pub(super) fn draw_current(&self, c: &mut Canvas) {
        if let Some(img) = &self.current {
            c.blit(img, 0, 0);
        } else if let Some(img) = &self.fallback {
            c.blit(img, 0, 0);
        }
    }

    /// Stop the background decoder and reclaim worker resources.
    pub fn stop(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown(false);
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
        let Some(bik) = &self.bik else {
            return;
        };
        match Session::backdrop(bik) {
            Ok(session) => self.session = Some(session),
            Err(err) => self.log_fault(&err),
        }
    }

    fn pump_frames(&mut self, now_ms: u128, capture: bool) {
        let Some(session) = &mut self.session else {
            return;
        };
        match self
            .cadence
            .take_due(now_ms, session.fps, || session.receive(capture))
        {
            Ok(img) => session.present(&mut self.current, img),
            Err(TryRecvError::Empty) if !capture || self.cadence.next_ms.is_some() => {}
            Err(reason) => {
                let err = self
                    .session
                    .take()
                    .and_then(|s| s.shutdown(reason == TryRecvError::Disconnected));
                self.current = None;
                self.log_fault(err.as_deref().unwrap_or("menu movie: decoder stopped"));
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

impl Clip {
    /// Open a player-local BIK and start a single-pass decoder (non-blocking).
    pub fn open(lib: &Library, name: &str) -> Result<Self, String> {
        let name = clip_asset_name(name)?;
        let source = lib.movie_region(name)?;
        let decoder = movie::open(source.open()?, source.len, lib.movie_audio.is_some())?;
        let info = decoder.info();
        let subtitles = subtitles::Track::load(lib, name, info.fps_num, info.fps_den);
        let session = Session::start(decoder, false, lib.movie_audio.clone())?;
        Ok(Self {
            subtitles,
            current: None,
            session: Some(session),
            cadence: FrameCadence::default(),
        })
    }

    /// Draw the current frame centered. Returns `true` while playing, `false` when
    /// finished or failed. Drop (or a false return that stops) reclaims the decoder.
    pub fn draw(&mut self, c: &mut Canvas, now_ms: u128, zh: bool) -> bool {
        if !self.advance(now_ms, |_, _| {}) {
            return false;
        }
        if let Some(img) = &self.current {
            blit_fit_center(c, img);
            let subtitle = self.subtitles.overlay(c);
            #[cfg(any(target_os = "ios", target_os = "android"))]
            let safe = crate::host_hooks::touch_insets();
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            let safe = [0; 4];
            draw_skip_hint(c, skip_hint(zh), safe, subtitle);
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
        let Some(session) = &mut self.session else {
            return false;
        };
        match self
            .cadence
            .take_due(now_ms, session.fps, || session.receive(false))
        {
            Ok(img) => {
                self.subtitles.picture(post);
                session.present(&mut self.current, img);
            }
            Err(TryRecvError::Empty) => {}
            // Polling only when due holds the final frame for a full interval.
            Err(TryRecvError::Disconnected) => {
                if let Some(err) = self.session.take().and_then(|s| s.shutdown(true)) {
                    eprintln!("movie: {err}");
                }
                return false;
            }
        }
        // Queue the next picture's sound once presentation has begun. This
        // covers device callback jitter without playing ahead during loading.
        if self.current.is_some() && session.audio.is_some() && session.queued.is_none() {
            session.queued = session.receive(false).ok();
        }
        true
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown(false);
        }
    }
}

impl Session {
    fn backdrop(source: &MovieRegion) -> Result<Self, String> {
        let decoder = movie::open(source.open()?, source.len, false)?;
        if (decoder.info().width, decoder.info().height) != (MOVIE_W, MOVIE_H) {
            return Err("menu movie: invalid backdrop dimensions".into());
        }
        Self::start(decoder, true, None)
    }

    fn start(
        decoder: Decoder<MovieStream>,
        looping: bool,
        port: Option<MoviePort>,
    ) -> Result<Self, String> {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let info = decoder.info();
        let fps = f64::from(info.fps_num) / f64::from(info.fps_den);
        let audio = port
            .filter(|_| decoder.track().is_some())
            .map(|port| (port, SERIAL.fetch_add(1, Ordering::Relaxed)));
        let rate = audio.as_ref().map(|(port, _)| port.rate);
        let converter = decoder
            .track()
            .zip(rate)
            .map(|(t, rate)| movie::Resampler::new(t.rate, usize::from(t.channels), rate));
        let playback = Playback::new(Pictures {
            decoder,
            converter,
            looping,
        })?;
        if let Some((port, id)) = &audio {
            port.begin(*id);
        }
        Ok(Self {
            fps,
            audio,
            playback,
            queued: None,
        })
    }

    fn receive(&mut self, capture: bool) -> Result<Image, TryRecvError> {
        if let Some(next) = self.queued.take() {
            return Ok(next);
        }
        let picture = self.playback.receive(capture)?;
        if let Some((port, id)) = &self.audio {
            port.send(*id, picture.pcm);
        }
        Ok(picture.image)
    }

    fn present(&mut self, current: &mut Option<Image>, image: Image) {
        if let Some(old) = current.replace(image) {
            self.playback.recycle(old.pixels);
        }
    }

    fn shutdown(self, eof: bool) -> Option<String> {
        if !eof {
            if let Some((port, id)) = self.audio {
                port.end(id);
            }
            return None;
        }
        let error = self.playback.finish();
        if let Some((port, id)) = self.audio {
            if error.is_none() {
                port.finish(id)
            } else {
                port.end(id)
            }
        }
        error
    }
}

/// Match the touch HUD's structures tab, even before the HUD has been built.
/// Partial string tables can still supply the campaign or back button.
pub(crate) fn chinese_ui<'a>(caption: impl Fn(&'static str) -> &'a str) -> bool {
    ["tip:tab1", "gui:campaignmenu", "gui:back"]
        .into_iter()
        .map(caption)
        .find(|s| !s.trim().is_empty())
        .is_none_or(|s| s.chars().any(|ch| ('一'..='鿿').contains(&ch)))
}

fn skip_hint(zh: bool) -> &'static str {
    if zh {
        "点击屏幕以跳过"
    } else if cfg!(any(target_os = "ios", target_os = "android")) {
        "Tap the screen to skip"
    } else {
        "Click or tap to skip"
    }
}

/// The upper right normally sits in the letterbox. A high-positioned subtitle
/// on a short canvas takes priority over the hint.
fn draw_skip_hint(
    c: &mut Canvas,
    text: &str,
    [left, top, right, bottom]: [i32; 4],
    subtitle: Option<(i32, i32)>,
) {
    let (w, h) = (c.w as i32, c.h as i32);
    let scale = (w / 640).min(h / 480).max(1);
    let size = 16 * scale;
    let pad = 4 * scale;
    let margin = 2 * pad;
    let width = font::line_width(text, size as u32);
    let x = w - right - margin - width - 2 * pad;
    let mut y = top + margin;
    let height = size + 2 * pad;
    if let Some((start, end)) = subtitle
        && y < end
        && y + height > start
    {
        y = end + margin;
    }
    if width <= 0 || x < left + margin || y + height > h - bottom - margin {
        return;
    }
    c.rect(x, y, width + 2 * pad, height, [0, 0, 0, 160]);
    font::label(
        c,
        text,
        x + pad,
        y + pad,
        width,
        size as u32,
        false,
        [255; 4],
    );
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
    use super::{FrameCadence, Image, TryRecvError, mpsc};
    use super::{chinese_ui, clip_asset_name, fit_center, skip_hint};

    #[test]
    fn movie_skip_hint_follows_the_active_ui_table() {
        let zh = chinese_ui(|key| if key == "tip:tab1" { "建築" } else { "Back" });
        assert!(zh);
        assert_eq!(skip_hint(zh), "点击屏幕以跳过");
        let en = chinese_ui(|key| {
            if key == "tip:tab1" {
                "Structures"
            } else {
                "返回"
            }
        });
        assert!(!en);
        assert!(skip_hint(en).ends_with(" to skip"));
        assert!(!chinese_ui(|key| if key == "gui:back" {
            "Back"
        } else {
            " "
        }));
        assert!(chinese_ui(|_| ""));
    }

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
    fn clip_asset_name_rejects_paths_and_empty() {
        assert_eq!(clip_asset_name(" intro.bik ").unwrap(), "intro.bik");
        assert!(clip_asset_name("").is_err());
        assert!(clip_asset_name("  ").is_err());
        assert!(clip_asset_name("../x.bik").is_err());
        assert!(clip_asset_name("a\\b.bik").is_err());
        assert!(clip_asset_name("a\0b.bik").is_err());
    }
}
