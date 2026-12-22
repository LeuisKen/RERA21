//! Only the ten counter digits are needed from the bundled bitmap font.
//! Keep them at native resolution and release the codepoint table after loading.
use super::{Canvas, Image};

pub(super) struct Numbers([Image; 10]);

impl Numbers {
    pub(super) fn decode(font: &[u8], color: [u8; 4]) -> Option<Self> {
        const DATA: usize = 28 + 65536 * 2;
        if font.get(..4)? != b"fonT" {
            return None;
        }
        let field = |at: usize| -> Option<usize> {
            Some(u32::from_le_bytes(font.get(at..at + 4)?.try_into().ok()?) as usize)
        };
        let pitch = field(8)?;
        let rows = field(12)?;
        let count = field(20)?;
        let stride = field(24)?;
        if !(1..=32).contains(&pitch) || !(1..=255).contains(&rows) || stride < 1 + pitch * rows {
            return None;
        }
        let data = font.get(DATA..)?.get(..stride.checked_mul(count)?)?;
        let mut digits = Vec::with_capacity(10);
        for code in b'0'..=b'9' {
            let at = 28 + usize::from(code) * 2;
            let index = u16::from_le_bytes([font[at], font[at + 1]]).checked_sub(1)?;
            let offset = usize::from(index).checked_mul(stride)?;
            let bitmap = data.get(offset..)?.get(..stride)?;
            let width = usize::from(bitmap[0]);
            if width == 0 || width > pitch * 8 {
                return None;
            }
            let mut pixels = vec![0; rows * width * 4];
            for row in 0..rows {
                for col in 0..width {
                    if bitmap[1 + row * pitch + col / 8] & (128 >> (col % 8)) != 0 {
                        let at = (row * width + col) * 4;
                        pixels[at..at + 4].copy_from_slice(&color);
                    }
                }
            }
            digits.push(Image::new(width, rows, pixels));
        }
        Some(Self(digits.try_into().ok()?))
    }

    pub(super) fn tint(&mut self, color: [u8; 4]) {
        for glyph in &mut self.0 {
            for pixel in glyph.pixels.chunks_exact_mut(4) {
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
            width += self.0[digit].w as i32 + 1;
            digits[start] = digit;
            amount /= 10;
            if amount == 0 {
                break;
            }
        }
        let mut left = if centered { x - width / 2 } else { x };
        for &digit in &digits[start..] {
            let glyph = &self.0[digit];
            canvas.blit(glyph, left, 2);
            left += glyph.w as i32 + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut numbers = Numbers::decode(&font, [255; 4]).unwrap();
        numbers.tint([1, 2, 3, 255]);
        assert_eq!(
            numbers.0[7].pixels,
            [1, 2, 3, 255, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 255]
        );
        font.pop();
        assert!(Numbers::decode(&font, [255; 4]).is_none());
        font.push(64);
        font[28 + 2 * usize::from(b'5')] = 0;
        assert!(Numbers::decode(&font, [255; 4]).is_none());
    }
}
