//! Battle messages are triggered by simulation events, then typed by the UI clock.
use super::{BATTLE_W, Canvas, Hud};
use crate::art::Art;
use rera21_match::battle::PowerPhase;
use std::time::{Duration, Instant};

const CHARACTER_MS: u32 = 16;
const LIFETIME: Duration = Duration::from_millis(150 * CHARACTER_MS as u64);
const HIGHLIGHT: usize = 8;

pub(super) struct Notice {
    text: String,
    color: [u8; 3],
    glyphs: usize,
    expires: Instant,
    advanced_at: Option<Instant>,
    cursor: usize,
}

impl Notice {
    fn new(text: &str, color: [u8; 3], now: Instant) -> Self {
        Self {
            text: text.to_owned(),
            color,
            glyphs: text.chars().count(),
            expires: now + LIFETIME,
            advanced_at: None,
            cursor: 0,
        }
    }

    /// First paint shows one glyph. A slow display can reveal several more
    /// at once, but it must not replay the intervening sound effects.
    fn advance(&mut self, now: Instant) -> bool {
        let previous = self.cursor;
        let end = self.glyphs + HIGHLIGHT;
        if previous >= end {
            return false;
        }
        let n = self.advanced_at.map_or(1, |last| {
            (now.saturating_duration_since(last).as_millis() / u128::from(CHARACTER_MS)) as usize
        });
        if n == 0 {
            return false;
        }
        self.cursor = end.min(previous.saturating_add(n));
        self.advanced_at = Some(now);
        // Skipping directly into the fading tail should not replay a late key.
        self.cursor <= self.glyphs
    }

    fn ink(&self, index: usize) -> Option<[u8; 4]> {
        let age = self.cursor.checked_sub(index + 1)?;
        if age >= HIGHLIGHT {
            let [r, g, b] = self.color;
            return Some([r, g, b, 255]);
        }
        // The typing highlight starts from the packed display colour.
        // Use the eight fixed-point steps before returning to the original ink.
        let opacity = (255 / HIGHLIGHT * (HIGHLIGHT - age)) as u16;
        let tint = |base: u8, shift: u32| {
            let base = (u16::from(base) >> shift) << shift;
            (base + (((255u16 - base) * opacity) >> 8)) as u8
        };
        let [r, g, b] = self.color;
        let (r, g, b) = (tint(r, 3), tint(g, 2), tint(b, 3));
        Some([r, g, b, 255])
    }
}

impl Hud {
    pub(crate) fn power_notice(&mut self, phase: PowerPhase, art: &Art) {
        let (key, fallback) = match phase {
            PowerPhase::StormApproaching => (
                "txt_lightning_storm_approaching",
                "Lightning storm approaching.",
            ),
            PowerPhase::StormStart => ("txt_lightning_storm", "Lightning storm."),
            _ => return,
        };
        let line = self.panel_text(key, fallback);
        let notice = Notice::new(line, art.message_color(), self.ui_now());
        self.notices.push(notice);
    }

    /// Called before mixing the frame. Repainting never feeds back into audio.
    pub(crate) fn advance_notices(&mut self) -> bool {
        if self.notices.is_empty() || self.menu {
            return false;
        }
        let now = self.ui_now();
        self.notices.retain(|n| n.expires > now);
        let mut typed = false;
        for notice in &mut self.notices {
            typed |= notice.advance(now);
        }
        typed
    }

    pub(crate) fn draw_notices(&self, canvas: &mut Canvas) {
        if self.notices.is_empty() || self.menu {
            return;
        }
        let face = self.assets.as_ref().and_then(|a| a.game_font.as_ref());
        let mut y = 0;
        for notice in &self.notices {
            if let Some(face) =
                face.filter(|f| f.width(&notice.text).is_some_and(|w| w <= BATTLE_W - 3))
            {
                face.colored_line(canvas, &notice.text, 3, y, |i| notice.ink(i));
                y += face.height() + 1;
            } else {
                let end = notice
                    .text
                    .char_indices()
                    .nth(notice.cursor)
                    .map_or(notice.text.len(), |(i, _)| i);
                let [r, g, b] = notice.color;
                crate::menu::font::label(
                    canvas,
                    &notice.text[..end],
                    3,
                    y,
                    BATTLE_W - 3,
                    15,
                    false,
                    [r, g, b, 255],
                );
                y += 16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_paints_do_not_retype_and_the_trailing_highlight_settles_silently() {
        let t = Instant::now();
        let mut n = Notice::new("ABC", [10, 195, 93], t);
        assert!(n.advance(t));
        assert_eq!(n.ink(0), Some([247, 253, 249, 255]));
        assert_eq!(n.ink(1), None);
        assert!(!n.advance(t + Duration::from_millis(15)));
        assert!(n.advance(t + Duration::from_millis(32)));
        assert_eq!(n.cursor, 3);
        assert!(!n.advance(t + Duration::from_millis(160)));
        assert_eq!(n.ink(2), Some([10, 195, 93, 255]));
        assert!(!n.advance(t + Duration::from_secs(1)));
    }

    #[test]
    fn late_presentation_does_not_type_a_character_in_the_tail() {
        let t = Instant::now();
        let mut n = Notice::new("ABC", [10, 195, 93], t);
        assert!(n.advance(t));
        assert!(!n.advance(t + Duration::from_millis(64)));
        assert_eq!(n.cursor, 5);
    }

    #[test]
    fn expiry_uses_the_presentation_clock_even_if_the_world_has_not_advanced() {
        let t = Instant::now();
        let mut hud = Hud::default();
        hud.notices.push(Notice::new("ABC", [0, 0, 0], t));
        hud.set_capture_time(t + LIFETIME);
        assert!(!hud.advance_notices());
        assert!(hud.notices.is_empty());
    }
}
