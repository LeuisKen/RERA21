//! Cursor frames from the mounted player archive, in logical canvas pixels.
use crate::{
    canvas::{Canvas, Image},
    library::Library,
};
use rera21_assets::{pal::Palette, shp::Shp};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Icon {
    #[default]
    Arrow,
    Waypoint,
    Scroll(u8, bool),
    Pan,
    Select,
    Move,
    Blocked,
    Attack,
    AttackInRange,
    Gather,
    Dynamite,
    Disarm,
    Demolish,
    EngineerRepair,
    NoDeploy,
    NoEnter,
    Enter,
    Deploy,
    Sell(bool),
    Repair(bool),
    AttackMove,
    Support,
    Chrono,
    Nuke,
    Curtain,
    Storm,
    Shield(bool),
    Mutate,
    Dominator,
    Reveal,
    SpyPlane,
}

impl Icon {
    pub(crate) fn attack(in_reach: bool) -> Self {
        if in_reach {
            Self::AttackInRange
        } else {
            Self::Attack
        }
    }

    /// The pointer remains on the boundary while the entire scroll shape
    /// extends inward. Hotspots refer to the sheet canvas, not the sprite crop.
    fn hotspot(self, w: i32, h: i32) -> (i32, i32) {
        match self {
            Self::Arrow | Self::Waypoint => (0, 0),
            Self::Scroll(direction, _) => {
                let d = direction % 8;
                let x = match d { 1..=3 => w, 5..=7 => 0, _ => w / 2 };
                let y = match d { 7 | 0 | 1 => 0, 3..=5 => h, _ => h / 2 };
                (x, y)
            }
            _ => (w / 2, h / 2),
        }
    }

    fn frames(self) -> (usize, usize) {
        match self {
            Self::Arrow => (0, 1),
            Self::Waypoint => (1, 1),
            Self::Scroll(direction, stopped) => {
                ((if stopped { 10 } else { 2 }) + (direction % 8) as usize, 1)
            }
            Self::Pan => (385, 1),
            Self::Select => (18, 13),
            Self::Move => (31, 10),
            Self::Blocked => (41, 1),
            Self::AttackInRange => (53, 5),
            Self::Attack => (58, 5),
            Self::Gather => (68, 5),
            Self::Dynamite => (204, 5),
            Self::Disarm => (369, 15),
            Self::Demolish => (309, 10),
            Self::EngineerRepair => (150, 20),
            Self::NoDeploy => (119, 1),
            Self::NoEnter => (99, 1),
            Self::Enter => (89, 10),
            Self::Deploy => (110, 9),
            Self::Sell(true) => (129, 10),
            Self::Sell(false) => (149, 1),
            Self::Repair(true) => (170, 20),
            Self::Repair(false) => (190, 1),
            Self::AttackMove => (404, 9),
            Self::Support => (259, 10),
            Self::Chrono => (357, 1),
            Self::Nuke => (319, 10),
            Self::Curtain => (346, 1),
            Self::Storm => (279, 20),
            Self::Shield(ok) => (if ok { 450 } else { 460 }, 10),
            Self::Mutate => (470, 10),
            Self::Dominator => (488, 8),
            Self::Reveal => (496, 8),
            Self::SpyPlane => (504, 8),
        }
    }
}

#[derive(Default)]
pub struct Pointer {
    frames: Vec<Option<Image>>,
    icon: Icon,
    age_ms: f64,
}

impl Pointer {
    pub fn load(lib: &Library, expansion: bool) -> Option<Self> {
        let pal = Palette::parse(&lib.read("mousepal.pal").ok()?).ok()?;
        let bytes = expansion
            .then(|| lib.read("mouse.sha").ok())
            .flatten()
            .or_else(|| lib.read("mouse.shp").ok())?;
        let sheet = Shp::parse(&bytes).ok()?;
        let (w, h) = (sheet.width, sheet.height);
        if w == 0 || h == 0 || w > 256 || h > 256 || sheet.frame_count() > 1024 {
            return None;
        }
        let mut frames = Vec::with_capacity(sheet.frame_count());
        for i in 0..sheet.frame_count() {
            frames.push(sheet.frame(i).ok().and_then(|fr| {
                let mut pixels = vec![0; w * h * 4];
                let mut visible = false;
                for (pos, &idx) in fr.pixels.iter().enumerate() {
                    if idx == 0 {
                        continue;
                    }
                    let x = fr.x + (pos % fr.width) as i32;
                    let y = fr.y + (pos / fr.width) as i32;
                    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                        continue;
                    }
                    let start = (y as usize * w + x as usize) * 4;
                    pixels[start..start + 4].copy_from_slice(&pal.rgba(idx, None));
                    visible = true;
                }
                visible.then(|| Image::new(w, h, pixels))
            }));
        }
        frames.first()?.as_ref()?;
        Some(Self {
            frames,
            ..Default::default()
        })
    }

    /// Small stationary attack-move glyph used on patrol legs.
    pub(crate) fn waypoint_marker(&self) -> Option<&Image> {
        self.frames.get(434)?.as_ref()
    }

    pub fn draw(&mut self, c: &mut Canvas, (x, y): (i32, i32), icon: Icon, dt_ms: f64) {
        if self.icon != icon {
            self.icon = icon;
            self.age_ms = 0.0;
        } else {
            self.age_ms += dt_ms;
        }
        let (base, count) = icon.frames();
        let hz = match icon {
            Icon::Storm | Icon::Nuke | Icon::Shield(_) | Icon::Mutate | Icon::Dominator
            | Icon::Reveal | Icon::SpyPlane => 15.0,
            _ => 22.5,
        };
        let index = base + (self.age_ms * hz / 1000.0) as usize % count;
        if let Some(img) = self
            .frames
            .get(index)
            .and_then(Option::as_ref)
            .filter(|_| base != 0)
        {
            let (hx, hy) = icon.hotspot(img.w as i32, img.h as i32);
            let (left, top) = (x - hx, y - hy);
            c.labels.cursor(img, left, top);
            c.blit(img, left, top);
        } else if let Some(Some(img)) = self.frames.first() {
            c.labels.cursor(img, x, y);
            c.blit(img, x, y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attack_feedback_and_harvesting_use_distinct_strips() {
        assert_eq!(Icon::attack(true).frames(), (53, 5));
        assert_eq!(Icon::attack(false).frames(), (58, 5));
        assert_eq!(Icon::Gather.frames(), (68, 5));
        assert_eq!(Icon::Chrono.frames(), (357, 1));
        assert_eq!(Icon::Blocked.frames(), (41, 1));
    }

    #[test]
    fn scroll_art_faces_inward_for_active_and_blocked_edges() {
        for stopped in [false, true] {
            let expected = [(27,0), (55,0), (55,21), (55,43), (27,43), (0,43), (0,21), (0,0)];
            for (direction, point) in expected.into_iter().enumerate() {
                assert_eq!(Icon::Scroll(direction as u8, stopped).hotspot(55,43), point);
            }
        }
        assert_eq!(Icon::Pan.hotspot(55,43), (27,21));
        assert_eq!(Icon::Pan.frames(), (385,1));
    }

    #[test]
    fn disarm_uses_the_dedicated_animated_strip() {
        assert_eq!(Icon::Disarm.frames(), (369, 15));
    }

    #[test]
    fn move_animates_about_center_while_arrow_uses_top_left() {
        let mut p = Pointer::default();
        p.frames.resize_with(42, || None);
        for i in [0, 31, 32] {
            p.frames[i] = Some(Image::new(3, 3, [i as u8 + 1, 30, 40, 255].repeat(9)));
        }
        let mut c = Canvas::new();
        p.draw(&mut c, (10, 10), Icon::Arrow, 0.0);
        assert_eq!(c.pixels[(10 * c.w + 10) * 4], 1);
        assert_eq!(c.pixels[(9 * c.w + 9) * 4], 0);
        p.draw(&mut c, (10, 10), Icon::Move, 0.0);
        assert_eq!(c.pixels[(9 * c.w + 9) * 4], 32);
        p.draw(&mut c, (10, 10), Icon::Move, 45.0);
        assert_eq!(c.pixels[(9 * c.w + 9) * 4], 33);
    }
}
