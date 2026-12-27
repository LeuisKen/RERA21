//! Packed in-game bitmap type. One copy of the indexed font serves all HUD
//! labels. The hot money path keeps its ten pre-expanded, pre-tinted digits.
use super::{Canvas, Image};
use crate::canvas::as_pixels_mut;

const TABLE: usize = 28;
const DATA: usize = TABLE + 65536 * 2;

struct Glyph<'a> {
    slot: u16,
    width: usize,
    rows: &'a [u8],
}

struct Face {
    source: Vec<u8>,
    pitch: usize,
    height: usize,
    /// Distance between baselines. It exceeds the glyph rows by the leading.
    line: usize,
    stride: usize,
    box_slots: Vec<u16>,
}

impl Face {
    fn decode(mut source: Vec<u8>) -> Option<Self> {
        if source.get(..4)? != b"fonT" {
            return None;
        }
        let field = |at: usize| -> Option<usize> {
            Some(u32::from_le_bytes(source.get(at..at + 4)?.try_into().ok()?) as usize)
        };
        let pitch = field(8)?;
        let height = field(12)?;
        let line = field(16)?;
        let count = field(20)?;
        let stride = field(24)?;
        if !(1..=32).contains(&pitch) || !(1..=255).contains(&height) || stride < 1 + pitch * height
        {
            return None;
        }
        let end = DATA.checked_add(stride.checked_mul(count)?)?;
        if source.len() < end {
            return None;
        }
        source.truncate(end);
        let mut face = Self {
            source,
            pitch,
            height,
            line,
            stride,
            box_slots: Vec::new(),
        };
        // Some localized fonts map thousands of unsupported letters to one
        // hollow rectangle. Shared spaces, digits and punctuation are valid.
        // Check the shape just once, when a second code point shares it.
        let mut references = vec![0u8; 65536];
        for &bytes in face.source[TABLE..DATA].as_chunks().0 {
            let slot = u16::from_le_bytes(bytes);
            let count = &mut references[usize::from(slot)];
            *count = count.saturating_add(1);
            if *count == 2
                && let Some(glyph) = face.record(slot)
                && face.hollow_box(&glyph)
            {
                face.box_slots.push(slot);
            }
        }
        Some(face)
    }

    fn glyph(&self, ch: char) -> Option<Glyph<'_>> {
        let at = TABLE + usize::from(u16::try_from(ch).ok()?) * 2;
        self.record(u16::from_le_bytes([self.source[at], self.source[at + 1]]))
    }

    fn record(&self, slot: u16) -> Option<Glyph<'_>> {
        let code = slot.checked_sub(1)?;
        let offset = DATA.checked_add(usize::from(code).checked_mul(self.stride)?)?;
        let record = self.source.get(offset..)?.get(..self.stride)?;
        let width = usize::from(record[0]);
        (width > 0 && width <= self.pitch * 8).then_some(Glyph {
            slot,
            width,
            rows: &record[1..],
        })
    }

    fn hollow_box(&self, glyph: &Glyph<'_>) -> bool {
        let (mut top, mut bottom, mut count) = (self.height, 0, 0);
        self.raster(glyph, |_, y| {
            top = top.min(y);
            bottom = bottom.max(y);
            count += 1;
        });
        if glyph.width < 3 || bottom < top + 2 || count != 2 * (glyph.width + bottom - top - 1) {
            return false;
        }
        let mut border_only = true;
        self.raster(glyph, |x, y| {
            border_only &= x == 0 || x + 1 == glyph.width || y == top || y == bottom;
        });
        border_only
    }

    fn raster(&self, glyph: &Glyph<'_>, mut plot: impl FnMut(usize, usize)) {
        for (y, row) in glyph
            .rows
            .chunks_exact(self.pitch)
            .take(self.height)
            .enumerate()
        {
            for (byte, &mask) in row.iter().enumerate().take(glyph.width.div_ceil(8)) {
                let mut bits = mask;
                while bits != 0 {
                    let bit = bits.leading_zeros() as usize;
                    let x = byte * 8 + bit;
                    if x >= glyph.width {
                        break;
                    }
                    plot(x, y);
                    bits &= !(128 >> bit);
                }
            }
        }
    }
}

pub(super) struct GameFont {
    face: Face,
    digits: [Image; 10],
}

impl GameFont {
    pub(super) fn decode(source: Vec<u8>, color: [u8; 4]) -> Option<Self> {
        let face = Face::decode(source)?;
        let mut digits = Vec::with_capacity(10);
        for code in '0'..='9' {
            let glyph = face.glyph(code)?;
            let mut pixels = vec![0; face.height * glyph.width * 4];
            face.raster(&glyph, |x, y| {
                let at = (y * glyph.width + x) * 4;
                pixels[at..at + 4].copy_from_slice(&color);
            });
            digits.push(Image::new(glyph.width, face.height, pixels));
        }
        Some(Self {
            face,
            digits: digits.try_into().ok()?,
        })
    }

    pub(super) fn height(&self) -> i32 {
        self.face.height as i32
    }

    pub(super) fn line_height(&self) -> i32 {
        self.face.line as i32
    }

    /// Width includes the final tracking pixel, including for right-aligned digits.
    pub(super) fn width(&self, line: &str) -> Option<i32> {
        line.chars().try_fold(0i32, |x, c| {
            x.checked_add(self.face.glyph(c)?.width as i32 + 1)
        })
    }

    /// All advances come from the packed face, including replacement cells.
    pub(super) fn line(&self, c: &mut Canvas, text: &str, x: i32, y: i32, ink: [u8; 4]) {
        self.colored_line(c, text, x, y, |_| Some(ink));
    }

    pub(super) fn colored_line(
        &self,
        c: &mut Canvas,
        text: &str,
        mut x: i32,
        y: i32,
        mut color: impl FnMut(usize) -> Option<[u8; 4]>,
    ) {
        for (index, ch) in text.chars().enumerate() {
            let Some(ink) = color(index) else { break };
            let Some(glyph) = self.face.glyph(ch) else {
                return;
            };
            // Preserve genuine square symbols and the original advance. If
            // the system face also lacks this letter, keep the visible box.
            let width = glyph.width as i32;
            if self.face.box_slots.contains(&glyph.slot)
                && ch.is_alphanumeric()
                && crate::menu::font::fill_bitmap_cell(c, ch, (x, y, width, self.height()), ink)
            {
                x += width + 1;
                continue;
            }
            self.face.raster(&glyph, |dx, dy| {
                let px = (x + dx as i32) as usize;
                let py = (y + dy as i32) as usize;
                if px < c.w && py < c.h {
                    let at = (py * c.w + px) * 4;
                    c.pixels[at..at + 4].copy_from_slice(&ink);
                }
            });
            x += width + 1;
        }
    }

    pub(super) fn tint(&mut self, color: [u8; 4]) {
        for glyph in &mut self.digits {
            for pixel in as_pixels_mut(&mut glyph.pixels) {
                if pixel[3] != 0 {
                    pixel.copy_from_slice(&color);
                }
            }
        }
    }

    pub(super) fn draw(&self, canvas: &mut Canvas, mut amount: u32, x: i32, centered: bool) {
        let mut digits = [0; 10];
        let mut start = digits.len();
        let mut width = 0;
        loop {
            let digit = (amount % 10) as usize;
            start -= 1;
            width += self.digits[digit].w as i32 + 1;
            digits[start] = digit;
            amount /= 10;
            if amount == 0 {
                break;
            }
        }
        let mut left = if centered { x - width / 2 } else { x };
        for &digit in &digits[start..] {
            let glyph = &self.digits[digit];
            canvas.blit(glyph, left, 2);
            left += glyph.w as i32 + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_boxes_keep_their_advance_and_only_replace_letters() {
        let mut data = b"fonT".to_vec();
        for field in [0u32, 2, 16, 17, 3, 33] {
            data.extend_from_slice(&field.to_le_bytes());
        }
        data.resize(DATA, 0);
        for ch in '0'..='9' {
            data[TABLE + ch as usize * 2] = 1;
        }
        for ch in "A□".chars() {
            data[TABLE + ch as usize * 2] = 2;
        }
        data[TABLE + '口' as usize * 2] = 3;
        // A shared non-box digit, a placeholder and a unique square letter.
        data.extend_from_slice(&[2, 192]);
        data.resize(DATA + 33, 0);
        for width in [14, 14] {
            data.push(width);
            for y in 0..16 {
                data.extend_from_slice(&match y {
                    0 | 15 => [0, 0],
                    1 | 14 => [255, 252],
                    _ => [128, 4],
                });
            }
        }
        let ink = [240, 130, 34, 255];
        let face = GameFont::decode(data, ink).unwrap();
        assert_eq!(face.face.box_slots, [2]);
        let text = "1A2□口";
        assert_eq!(face.width(text), Some(51));
        let mut c = Canvas::new();
        c.labels.begin();
        face.colored_line(&mut c, text, 0, 0, |i| (i < 2).then_some(ink));
        assert_eq!(&c.pixels[18 * 4..19 * 4], &[0; 4]);
        assert!(c.pixels[3 * 4..16 * c.w * 4].iter().any(|&v| v != 0));
        c.clear([0; 4]);
        face.line(&mut c, text, 0, 0, ink);
        assert_eq!(&c.pixels[18 * 4..19 * 4], &ink);
        let mut expected = Canvas::new();
        if !crate::menu::font::fill_bitmap_cell(&mut expected, 'A', (3, 0, 14, 16), ink) {
            expected.outline(3, 1, 14, 14, ink);
        }
        expected.rect(0, 0, 2, 1, ink);
        expected.rect(18, 0, 2, 1, ink);
        expected.outline(21, 1, 14, 14, ink);
        expected.outline(36, 1, 14, 14, ink);
        assert!(c.pixels == expected.pixels);
    }

    #[test]
    fn caption_and_queue_measure_the_same_packed_glyphs_they_draw() {
        let mut data = b"fonT".to_vec();
        for field in [0u32, 2, 2, 3, 2, 5] {
            data.extend_from_slice(&field.to_le_bytes());
        }
        data.resize(DATA, 0);
        for ch in '0'..='9' {
            data[TABLE + ch as usize * 2] = 1;
        }
        data[TABLE + '電' as usize * 2] = 2;
        data[TABLE + '壞' as usize * 2] = 3;
        // A narrow digit and a glyph crossing the byte boundary, both two rows high.
        data.extend_from_slice(&[2, 128, 0, 64, 0, 10, 128, 64, 64, 128]);
        let ink = [23, 194, 220, 255];
        let face = GameFont::decode(data, ink).unwrap();
        assert_eq!(face.width("電5"), Some(14));
        assert_eq!(face.width("電壞"), None);
        assert_eq!(face.width("😀"), None);
        let mut c = Canvas::new();
        face.line(&mut c, "電5", -1, 0, ink);
        for (y, expected) in [(0, &[8usize, 10][..]), (1, &[0, 7, 11][..])] {
            let mut painted = Vec::new();
            for x in 0..14 {
                let at = (y * c.w + x) * 4;
                if c.pixels[at..at + 4] == ink {
                    painted.push(x);
                }
            }
            assert_eq!(painted, expected);
        }
        // The last ink pixel of the right-aligned digit precedes a blank
        // tracking column. Its translucent plate still covers the hover rim.
        let slot = super::super::CameoSlot {
            x: 10,
            y: 10,
            w: 60,
            h: 48,
            side: 0,
        };
        c.rect(10, 10, 60, 48, [255; 4]);
        slot.badges(&mut c, None, Some(5), Some(&face));
        let at = |x: usize, y: usize| {
            let start = (y * c.w + x) * 4;
            <[u8; 4]>::try_from(&c.pixels[start..start + 4]).unwrap()
        };
        assert_eq!(at(68, 12), super::super::sidebar_ink(0));
        for y in 10..15 {
            assert_eq!(at(69, y), [80, 80, 80, 255]);
        }
        assert_eq!(at(69, 15), [255; 4]);
        let panel = super::super::TextPanel::new("電5", Some(&face));
        assert_eq!((panel.w, panel.h), (22, 7));
        let panel = super::super::TextPanel::new("電5 \n 5", Some(&face));
        assert_eq!((panel.w, panel.h), (22, 10));
    }

    #[test]
    fn counter_uses_one_based_slots_and_msb_first_rows() {
        let mut font = b"fonT".to_vec();
        for field in [0u32, 1, 2, 3, 1, 3] {
            font.extend_from_slice(&field.to_le_bytes());
        }
        font.resize(28 + 65536 * 2, 0);
        for code in b'0'..=b'9' {
            font[28 + 2 * usize::from(code)] = 1;
        }
        font.extend_from_slice(&[2, 128, 64]);
        let mut numbers = GameFont::decode(font.clone(), [255; 4]).unwrap();
        numbers.tint([1, 2, 3, 255]);
        assert_eq!(
            numbers.digits[7].pixels,
            [1, 2, 3, 255, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 255]
        );
        font.pop();
        assert!(GameFont::decode(font.clone(), [255; 4]).is_none());
        font.push(64);
        font[28 + 2 * usize::from(b'5')] = 0;
        assert!(GameFont::decode(font.clone(), [255; 4]).is_none());
    }
}
