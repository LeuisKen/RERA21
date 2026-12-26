//! The title sheet is provided by the selected installation, just like the menu.
use super::{
    Canvas, Library, Menu,
    font::{bold_line_width as line_width, label},
    loading::{blit_dest, load_shp_frame},
};
use crate::branding::{LICENSE, REPOSITORY, RIGHTS};
use crate::library::ProfileId;
use std::sync::LazyLock;

fn left_notices() -> [&'static str; 2] {
    static LICENSE_LINE: LazyLock<String> = LazyLock::new(|| format!("{LICENSE} {REPOSITORY}"));
    [RIGHTS, LICENSE_LINE.as_str()]
}

const RIGHT: [&str; 2] = [
    "引擎使用的红警和尤里的复仇素材由玩家自行导入",
    "本项目隶属RA2WEB®，与EA和苹果无关联",
];

fn sheets(profile: ProfileId, width: u32) -> ([&'static str; 2], &'static str) {
    let (large, small, palette) = match profile {
        ProfileId::Ra2 => ("glsl.shp", "glss.shp", "gls.pal"),
        ProfileId::Yuri => ("glslmd.shp", "glssmd.shp", "glsmd.pal"),
    };
    let frames = if width == 640 {
        [small, large]
    } else {
        [large, small]
    };
    (frames, palette)
}

impl Menu {
    pub(crate) fn draw_title(&self, lib: &Library, c: &mut Canvas, width: u32) {
        let status = self.maps.caption("gui:loadingex", "Loading...");
        draw(lib, c, width, status);
    }
}

fn draw(lib: &Library, c: &mut Canvas, width: u32, status: &str) {
    c.clear([0, 0, 0, 255]);
    c.labels.begin_bold();
    let (frames, palette) = sheets(lib.profile(), width);
    if let Some(img) = frames
        .into_iter()
        .find_map(|name| load_shp_frame(lib, name, palette, 0))
    {
        blit_dest(c, &img, 0, 0, c.w as i32, c.h as i32);
    }

    // Shade only the strip reserved for the notices, fading in below the artwork.
    let footer = c.h as i32 - 62;
    for y in footer - 10..c.h as i32 {
        let alpha = ((y - footer + 10) * 9).min(150) as u8;
        c.rect(0, y, c.w as i32, 1, [0, 0, 0, alpha]);
    }
    let margin = 18;
    let span = c.w as i32 - 2 * margin;
    text(c, status, margin, 14, span, 27);
    let size = footer_size(span);
    for (row, (left, right)) in left_notices().into_iter().zip(RIGHT).enumerate() {
        let y = footer + 32 * row as i32;
        let right_w = line_width(right, size);
        text(c, left, margin, y, span - right_w - 24, size);
        text(c, right, margin + span - right_w, y, right_w + 2, size);
    }
}

fn footer_size(span: i32) -> u32 {
    (10..=22)
        .rev()
        .find(|&size| {
            left_notices()
                .into_iter()
                .zip(RIGHT)
                .all(|(left, right)| line_width(left, size) + line_width(right, size) + 24 <= span)
        })
        .unwrap_or(10)
}

fn text(c: &mut Canvas, s: &str, x: i32, y: i32, w: i32, size: u32) {
    label(c, s, x - 1, y - 1, w, size, false, [0, 0, 0, 170]);
    label(c, s, x + 1, y + 2, w, size, false, [0, 0, 0, 235]);
    label(c, s, x, y, w, size, false, [255, 255, 255, 255]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_sheets_stay_in_their_selected_game() {
        for (profile, large, small, pal) in [
            (ProfileId::Yuri, "glslmd.shp", "glssmd.shp", "glsmd.pal"),
            (ProfileId::Ra2, "glsl.shp", "glss.shp", "gls.pal"),
        ] {
            assert_eq!(sheets(profile, 640), ([small, large], pal));
            assert_eq!(sheets(profile, 1280), ([large, small], pal));
        }
    }

    #[test]
    fn each_pair_of_notices_fits_without_truncating_the_address() {
        let span = 1280 - 2 * 18;
        let size = footer_size(span);
        for (left, right) in left_notices().into_iter().zip(RIGHT) {
            assert!(line_width(left, size) + line_width(right, size) + 24 <= span);
        }
    }
}
