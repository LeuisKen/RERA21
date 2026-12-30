//! Lobby seat colour ids: thirty named bilingual hues, then deterministic
//! vivid swatches through seat 160 (`0..=159`). `RANDOM_COLOR` is unset.

/// Unset / random seat colour (not a swatch index).
pub(crate) use rera21_profiles::seats::RANDOM_COLOR;

const NAMED: u8 = 30;

/// First thirty seat colours. Indices `0..8` match `menu/setup.rs` `SWATCHES`
/// / `HOUSE_COLORS` order (blue first).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NamedColor {
    DarkBlue = 0,
    DarkRed = 1,
    DarkGreen = 2,
    Gold = 3,
    Orange = 4,
    Purple = 5,
    DarkSky = 6,
    Magenta = 7,
    Lime = 8,
    Cyan = 9,
    Teal = 10,
    Navy = 11,
    Indigo = 12,
    Violet = 13,
    HotPink = 14,
    Rose = 15,
    Crimson = 16,
    Amber = 17,
    Chartreuse = 18,
    Mint = 19,
    Azure = 20,
    Cobalt = 21,
    Plum = 22,
    Brown = 23,
    Sand = 24,
    Olive = 25,
    Steel = 26,
    Coral = 27,
    Lavender = 28,
    Neon = 29,
}

/// Flat RGBA for [`NamedColor`], including the classic lobby eight.
const NAMED_RGBA: [[u8; 4]; NAMED as usize] = [
    [41, 117, 230, 255],  // DarkBlue — setup SWATCHES[0]
    [255, 24, 24, 255],   // DarkRed
    [57, 210, 41, 255],   // DarkGreen
    [222, 226, 8, 255],   // Gold
    [255, 161, 24, 255],  // Orange
    [148, 40, 189, 255],  // Purple
    [49, 214, 230, 255],  // DarkSky
    [255, 153, 238, 255], // Magenta
    [120, 255, 40, 255],  // Lime
    [0, 210, 230, 255],   // Cyan
    [0, 160, 140, 255],   // Teal
    [24, 48, 168, 255],   // Navy
    [72, 40, 210, 255],   // Indigo
    [176, 72, 255, 255],  // Violet
    [255, 48, 160, 255],  // HotPink
    [230, 56, 104, 255],  // Rose
    [184, 16, 48, 255],   // Crimson
    [255, 188, 32, 255],  // Amber
    [196, 255, 32, 255],  // Chartreuse
    [64, 255, 176, 255],  // Mint
    [32, 144, 255, 255],  // Azure
    [40, 72, 220, 255],   // Cobalt
    [152, 40, 104, 255],  // Plum
    [148, 72, 28, 255],   // Brown
    [216, 168, 72, 255],  // Sand
    [112, 136, 32, 255],  // Olive
    [88, 120, 152, 255],  // Steel
    [255, 96, 72, 255],   // Coral
    [176, 144, 255, 255], // Lavender
    [200, 255, 64, 255],  // Neon
];

const NAMED_EN: [&str; NAMED as usize] = [
    "DarkBlue",
    "DarkRed",
    "DarkGreen",
    "Gold",
    "Orange",
    "Purple",
    "DarkSky",
    "Magenta",
    "Lime",
    "Cyan",
    "Teal",
    "Navy",
    "Indigo",
    "Violet",
    "HotPink",
    "Rose",
    "Crimson",
    "Amber",
    "Chartreuse",
    "Mint",
    "Azure",
    "Cobalt",
    "Plum",
    "Brown",
    "Sand",
    "Olive",
    "Steel",
    "Coral",
    "Lavender",
    "Neon",
];

const NAMED_ZH: [&str; NAMED as usize] = [
    "深蓝",
    "深红",
    "深绿",
    "金",
    "橙",
    "紫",
    "天蓝",
    "紫红",
    "青柠",
    "青",
    "鸭绿",
    "藏青",
    "靛",
    "紫罗兰",
    "亮粉",
    "玫红",
    "绯红",
    "琥珀",
    "黄绿",
    "薄荷",
    "蔚蓝",
    "钴蓝",
    "梅紫",
    "棕",
    "沙",
    "橄榄",
    "钢青",
    "珊瑚",
    "薰衣草",
    "霓虹",
];

impl NamedColor {
    fn from_id(id: u8) -> Option<Self> {
        if id >= NAMED {
            return None;
        }
        // `NAMED` variants are contiguous from 0.
        Some(match id {
            0 => Self::DarkBlue,
            1 => Self::DarkRed,
            2 => Self::DarkGreen,
            3 => Self::Gold,
            4 => Self::Orange,
            5 => Self::Purple,
            6 => Self::DarkSky,
            7 => Self::Magenta,
            8 => Self::Lime,
            9 => Self::Cyan,
            10 => Self::Teal,
            11 => Self::Navy,
            12 => Self::Indigo,
            13 => Self::Violet,
            14 => Self::HotPink,
            15 => Self::Rose,
            16 => Self::Crimson,
            17 => Self::Amber,
            18 => Self::Chartreuse,
            19 => Self::Mint,
            20 => Self::Azure,
            21 => Self::Cobalt,
            22 => Self::Plum,
            23 => Self::Brown,
            24 => Self::Sand,
            25 => Self::Olive,
            26 => Self::Steel,
            27 => Self::Coral,
            28 => Self::Lavender,
            29 => Self::Neon,
            _ => return None,
        })
    }

    fn rgba(self) -> [u8; 4] {
        NAMED_RGBA[self as usize]
    }

    fn label(self, chinese: bool) -> &'static str {
        let i = self as usize;
        if chinese { NAMED_ZH[i] } else { NAMED_EN[i] }
    }
}

/// Flat lobby / picker swatch for `id`. `RANDOM_COLOR` is neutral grey.
pub(crate) fn rgba(id: u8) -> [u8; 4] {
    if id == RANDOM_COLOR {
        return [128, 128, 128, 255];
    }
    if let Some(named) = NamedColor::from_id(id) {
        return named.rgba();
    }
    vivid(id)
}

/// Bilingual name for `0..30`, `#RRGGBB` for higher seat ids, or random.
pub(crate) fn label(id: u8, chinese: bool) -> String {
    if id == RANDOM_COLOR {
        return if chinese {
            "随机".into()
        } else {
            "Random".into()
        };
    }
    if let Some(named) = NamedColor::from_id(id) {
        return named.label(chinese).into();
    }
    let [r, g, b, _] = rgba(id);
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Deterministic vivid RGB for seat ids `30..` (and any non-named non-random).
fn vivid(id: u8) -> [u8; 4] {
    let i = u32::from(id);
    // Golden-angle hue; S/V bands keep neighbours and page siblings apart.
    let hue = (i.wrapping_mul(137).wrapping_add(29)) % 360;
    let sat = 200 + ((i.wrapping_mul(3)) % 56); // 200..=255
    let val = 210 + ((i.wrapping_mul(5)) % 46); // 210..=255
    let [r, g, b] = hsv_rgb(hue, sat, val);
    [r, g, b, 255]
}

/// Integer HSV (`h` degrees 0..359, `s`/`v` 0..255) → RGB.
fn hsv_rgb(h: u32, s: u32, v: u32) -> [u8; 3] {
    if s == 0 {
        let y = v as u8;
        return [y, y, y];
    }
    let sector = h / 60;
    let f = h % 60;
    let p = v * (255 - s) / 255;
    let q = v * (255 - s * f / 60) / 255;
    let t = v * (255 - s * (60 - f) / 60) / 255;
    let (r, g, b) = match sector {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r as u8, g as u8, b as u8]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lobby swatches from `menu/setup.rs` — must stay byte-identical for 0..8.
    const SETUP_SWATCHES: [[u8; 4]; 8] = [
        [41, 117, 230, 255],
        [255, 24, 24, 255],
        [57, 210, 41, 255],
        [222, 226, 8, 255],
        [255, 161, 24, 255],
        [148, 40, 189, 255],
        [49, 214, 230, 255],
        [255, 153, 238, 255],
    ];

    #[test]
    fn random_sentinel_and_grey_swatch() {
        assert_eq!(RANDOM_COLOR, 255);
        assert_eq!(rgba(RANDOM_COLOR), [128, 128, 128, 255]);
        assert_eq!(label(RANDOM_COLOR, true), "随机");
        assert_eq!(label(RANDOM_COLOR, false), "Random");
    }

    #[test]
    fn first_eight_match_setup_swatches_and_house_names() {
        for (id, ink) in SETUP_SWATCHES.iter().enumerate() {
            let id = id as u8;
            assert_eq!(rgba(id), *ink, "swatch {id}");
        }
        assert_eq!(label(0, false), "DarkBlue");
        assert_eq!(label(3, false), "Gold");
        assert_eq!(label(7, false), "Magenta");
        assert_eq!(label(0, true), "深蓝");
        assert_eq!(label(3, true), "金");
        assert_eq!(label(6, true), "天蓝");
    }

    #[test]
    fn thirty_named_bilingual_and_distinct() {
        let mut seen = std::collections::BTreeSet::new();
        for id in 0..NAMED {
            let named = NamedColor::from_id(id).expect("named id");
            assert_eq!(named as u8, id);
            let ink = rgba(id);
            assert_eq!(ink[3], 255);
            assert!(seen.insert(ink), "duplicate named rgba at {id}");
            let zh = label(id, true);
            let en = label(id, false);
            assert!(!zh.is_empty() && !zh.starts_with('#'), "{id} zh={zh}");
            assert!(!en.is_empty() && !en.starts_with('#'), "{id} en={en}");
            assert_ne!(zh, en, "bilingual pair for {id}");
        }
        assert_eq!(NamedColor::Neon as u8, 29);
        assert_eq!(label(29, false), "Neon");
        assert_eq!(label(29, true), "霓虹");
    }

    #[test]
    fn high_ids_use_hex_labels_matching_rgba() {
        for id in [30u8, 31, 59, 60, 129, 159] {
            let [r, g, b, a] = rgba(id);
            assert_eq!(a, 255);
            let expected = format!("#{r:02X}{g:02X}{b:02X}");
            assert_eq!(label(id, true), expected);
            assert_eq!(label(id, false), expected);
            assert!(
                expected.chars().all(|c| c == '#' || c.is_ascii_hexdigit()),
                "{expected}"
            );
        }
    }

    #[test]
    fn seat_palette_0_through_159_is_mutually_distinct() {
        let mut seen = std::collections::BTreeSet::new();
        for id in 0u8..=159 {
            let ink = rgba(id);
            assert!(
                seen.insert(ink),
                "duplicate rgba {:?} at seat colour {id}",
                ink
            );
        }
        assert_eq!(seen.len(), 160);
    }

    #[test]
    fn vivid_is_deterministic_and_saturated() {
        let a = rgba(42);
        let b = rgba(42);
        assert_eq!(a, b);
        let [r, g, b, _] = a;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        assert!(max >= 180, "expected vivid value, got {a:?}");
        assert!(max - min >= 40, "expected chroma, got {a:?}");
    }
}
