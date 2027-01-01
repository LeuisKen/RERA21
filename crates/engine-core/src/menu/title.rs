//! The title sheet is provided by the selected installation, just like the menu.
use super::{
    Canvas, Library, Menu,
    font::{bold_line_width as line_width, label},
    loading::{blit_dest, load_shp_frame},
};
use crate::branding::{Contact, CopyNotice, LICENSE, RIGHTS};
use crate::library::ProfileId;
use crate::menu::dialogs::{Rect, contains};
use std::sync::LazyLock;

const MARGIN: i32 = 18;
const ROWS: [(&str, Contact); 2] = [(RIGHTS, Contact::Group), (LICENSE, Contact::Project)];
const GAP: i32 = 16;

struct Notices {
    size: u32,
    links: [Rect; 2],
}

static NOTICES: LazyLock<Notices> = LazyLock::new(|| {
    let span = crate::present::CONTENT_WIDTH as i32 - MARGIN * 2;
    let size = (8..=22)
        .rev()
        .find(|&s| {
            ROWS.into_iter().zip(RIGHT).all(|((text, link), right)| {
                line_width(text, s)
                    + GAP
                    + line_width(link.label(true), s)
                    + 24
                    + line_width(right, s)
                    <= span
            })
        })
        .unwrap_or(8);
    let links = std::array::from_fn(|i| {
        let (left, contact) = ROWS[i];
        (
            MARGIN + line_width(left, size) + GAP,
            crate::present::CONTENT_HEIGHT as i32 - 62 + 32 * i as i32,
            line_width(contact.label(true), size),
            30,
        )
    });
    Notices { size, links }
});

pub(crate) fn contact_at(point: (i32, i32)) -> Option<Contact> {
    NOTICES
        .links
        .into_iter()
        .position(|area| contains(point, area))
        .map(|i| ROWS[i].1)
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
    pub(crate) fn draw_title(
        &self,
        lib: &Library,
        c: &mut Canvas,
        width: u32,
        notice: Option<CopyNotice>,
    ) {
        let status = self.maps.caption("gui:loadingex", "Loading...");
        draw(lib, c, width, notice.map_or(status, |m| m.message(true)));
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
    let span = c.w as i32 - 2 * MARGIN;
    text(c, status, MARGIN, 14, span, 27);
    let size = NOTICES.size;
    for (row, ((left, contact), right)) in ROWS.into_iter().zip(RIGHT).enumerate() {
        let (x, y, w, _) = NOTICES.links[row];
        let right_w = line_width(right, size);
        text(c, left, MARGIN, y, x - MARGIN, size);
        text(c, contact.label(true), x, y, w + 2, size);
        c.rect(x, y + size as i32 + 3, w, 1, [255, 255, 255, 180]);
        text(c, right, MARGIN + span - right_w, y, right_w + 2, size);
    }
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
        for (i, (_, contact)) in ROWS.into_iter().enumerate() {
            let (x, y, w, h) = NOTICES.links[i];
            assert!(x + w + 24 + line_width(RIGHT[i], NOTICES.size) <= 1280 - MARGIN);
            assert_eq!(contact_at((x + w / 2, y + h / 2)), Some(contact));
            assert_eq!(contact_at((x - 1, y)), None);
            assert_eq!(contact_at((x + w, y)), None);
        }
    }
}
