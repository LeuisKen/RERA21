//! Battlefield bottom command bar: end caps, tiled chrome, and hotkey buttons.

use rera21_assets::pal::Palette;
use rera21_assets::shp::Shp;

use crate::canvas::{Canvas, Image};
use crate::commands::{Command, Team};
use crate::library::Library;

const BATTLE_W: i32 = 1112;
const BAR_X0: i32 = 0;
const BAR_Y0: i32 = 928;
const BAR_H: i32 = 32;
const CAP_W: i32 = 28;
const BTN_W: i32 = 52;
const BTN_H: i32 = 32;

/// Icon file and logical action. Remapping keys never changes the buttons.
const BUTTONS: &[(&str, Command)] = &[
    ("button00.shp", Command::Team(Team::Select, 1)),
    ("button01.shp", Command::Team(Team::Select, 2)),
    ("button03.shp", Command::TypeSelect),
    ("button04.shp", Command::DeployObject),
    ("button06.shp", Command::GuardObject),
    ("button09.shp", Command::PlanningMode),
];

/// Bottom action bar drawn along the lower edge of the battle strip.
pub struct Bar {
    width: i32,
    caps: Vec<Image>,
    state: StripState,
    spacer: Option<Image>,
    rendcap: Option<Image>,
    bttnbkgd: Option<Image>,
    buttons: Vec<Option<ButtonArt>>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum StripState {
    Expanded,
    Collapsed,
    Disabled,
}

struct ButtonArt {
    frames: Vec<Image>,
    command: Command,
}

type ButtonLayoutItem<'a> = ((i32, i32, i32, i32), &'a ButtonArt);

impl Bar {
    /// Load end caps, tile chrome, and command buttons from `sidebar.pal` + SHPs.
    ///
    /// Missing or undecodable assets stay `None`; nothing is invented.
    pub fn new(lib: &Library) -> Self {
        let pal = load_pal(lib, "sidebar.pal");
        let caps = load_frames(lib, "lendcap.shp", pal.as_ref());
        let spacer = load_first_frame(lib, "lspacer.shp", pal.as_ref());
        let rendcap = load_first_frame(lib, "rendcap.shp", pal.as_ref());
        let bttnbkgd = load_first_frame(lib, "bttnbkgd.shp", pal.as_ref());
        let mut buttons = Vec::with_capacity(BUTTONS.len());
        for &(name, command) in BUTTONS {
            let frames = load_frames(lib, name, pal.as_ref());
            if frames.is_empty() {
                buttons.push(None);
            } else {
                buttons.push(Some(ButtonArt { frames, command }));
            }
        }
        Self {
            width: BATTLE_W,
            caps,
            state: StripState::Expanded,
            spacer,
            rendcap,
            bttnbkgd,
            buttons,
        }
    }

    /// The message plate does not repeat across a wider display. Its two
    /// command-strip end caps close together at the sidebar edge.
    pub(crate) fn draw_message_strip(&self, c: &mut Canvas, inset: (i32, i32)) {
        self.draw_chrome(c, StripState::Disabled, false, inset);
    }

    pub(crate) fn disable(&mut self) {
        self.state = StripState::Disabled;
    }

    pub(crate) fn set_width(&mut self, width: i32) {
        self.width = width.max(BATTLE_W);
    }

    fn left_width(&self) -> i32 {
        self.caps.first().map_or(CAP_W, |img| img.w as i32)
    }

    fn right_edge(&self, width: i32) -> i32 {
        width - self.rendcap.as_ref().map_or(0, |img| img.w as i32)
    }

    // The button background consists of whole tiles anchored to the
    // sidebar. Any unused width exposes the spacer at the left.
    fn thumb_x(&self, expanded: bool, edge: i32) -> i32 {
        let span = (edge - self.left_width() - BAR_X0).max(0);
        if !expanded {
            return BAR_X0 + span;
        }
        let width = self.bttnbkgd.as_ref().map_or(0, |tile| tile.w as i32);
        BAR_X0 + if width > 0 { span % width } else { 0 }
    }

    fn draw_chrome(
        &self,
        c: &mut Canvas,
        state: StripState,
        pressed: bool,
        (left, top): (i32, i32),
    ) {
        // Pause panels keep the classic canvas even when the live battlefield
        // is wider. Do not replace the active hit-test width when drawing one.
        let edge = self.right_edge(c.field_width() - left);
        let y = BAR_Y0 - top;
        let expanded = state == StripState::Expanded;
        let frame = if state == StripState::Disabled {
            2
        } else {
            usize::from(pressed)
        };
        // The fixed-size spacer can leave some of the track exposed on wide screens.
        if state == StripState::Collapsed {
            self.draw_track(c, edge);
        }
        if let Some(img) = &self.spacer {
            c.blit(img, BAR_X0 + left, y);
        }
        let x = self.thumb_x(expanded, edge);
        if let Some(img) = self.caps.get(frame).or_else(|| self.caps.first()) {
            c.blit(img, x, y);
        }
        if expanded {
            self.draw_track(c, edge);
        }
        if let Some(img) = &self.rendcap {
            c.blit(img, edge, y);
        }
    }

    fn draw_track(&self, c: &mut Canvas, edge: i32) {
        if let Some(tile) = &self.bttnbkgd
            && tile.w > 0
        {
            let first = self.thumb_x(true, edge) + self.left_width();
            for at in (first..edge).step_by(tile.w) {
                c.blit(tile, at, BAR_Y0);
            }
        }
    }

    #[cfg(test)]
    fn draw(&self, c: &mut Canvas, hover: (i32, i32)) {
        self.draw_commands(c, hover, false);
    }

    pub(crate) fn draw_commands(&self, c: &mut Canvas, held: (i32, i32), planning: bool) {
        let thumb = self.on_thumb(held);
        self.draw_chrome(c, self.state, thumb, (0, 0));
        if self.state != StripState::Expanded {
            return;
        }
        for (rect, art) in self.button_layout() {
            let pressed = if art.command == Command::PlanningMode {
                planning
            } else {
                point_in(held, rect)
            };
            let frame = if pressed && art.frames.len() > 1 {
                1
            } else {
                0
            };
            if let Some(img) = art.frames.get(frame).or_else(|| art.frames.first()) {
                c.blit(img, rect.0, rect.1);
            }
        }
    }

    fn on_thumb(&self, point: (i32, i32)) -> bool {
        let Some(cap) = self.caps.first() else {
            return false;
        };
        if self.state == StripState::Disabled {
            return false;
        }
        let x = self.thumb_x(
            self.state == StripState::Expanded,
            self.right_edge(self.width),
        );
        point_in(point, (x, BAR_Y0, cap.w as i32, cap.h as i32))
    }

    pub fn same_control(&self, down: (i32, i32), up: (i32, i32)) -> bool {
        if self.on_thumb(down) {
            self.on_thumb(up)
        } else {
            self.hit(down.0, down.1)
                .is_some_and(|cmd| self.hit(up.0, up.1) == Some(cmd))
        }
    }

    /// Only a completed click on the movable end cap changes the strip.
    pub fn toggle_thumb(&mut self, point: (i32, i32)) -> Option<bool> {
        if !self.on_thumb(point) {
            return None;
        }
        self.state = match self.state {
            StripState::Disabled => return None,
            StripState::Collapsed => StripState::Expanded,
            StripState::Expanded => StripState::Collapsed,
        };
        Some(self.state == StripState::Expanded)
    }

    /// Map a pointer to the command key for the button under `(x, y)`.
    ///
    /// The thumb is a separate control, never a unit command.
    pub fn hit(&self, x: i32, y: i32) -> Option<Command> {
        if self.state != StripState::Expanded
            || !(BAR_Y0..BAR_Y0 + BAR_H).contains(&y)
            || !(BAR_X0..self.width).contains(&x)
        {
            return None;
        }
        for (rect, art) in self.button_layout() {
            if point_in((x, y), rect) {
                return Some(art.command);
            }
        }
        None
    }

    /// Use the live hit test so hidden, collapsed and missing buttons have no tip.
    pub(crate) fn tip_at(&self, x: i32, y: i32) -> Option<(&'static str, &'static str)> {
        if self.on_thumb((x, y)) {
            return Some(if self.state == StripState::Expanded {
                ("tip:thumbopen", "Hide Advanced Commands")
            } else {
                ("tip:thumbclosed", "Show Advanced Commands")
            });
        }
        Some(match self.hit(x, y)? {
            Command::Team(Team::Select, 1) => ("tip:team01", "Team 01"),
            Command::Team(Team::Select, 2) => ("tip:team02", "Team 02"),
            Command::TypeSelect => ("tip:typeselect", "Type Select"),
            Command::DeployObject => ("tip:deploy", "Deploy"),
            Command::GuardObject => ("tip:guard", "Guard"),
            Command::PlanningMode => ("tip:planningmode", "Waypoints"),
            _ => return None,
        })
    }

    fn button_layout(&self) -> impl Iterator<Item = ButtonLayoutItem<'_>> {
        let mut x = self.thumb_x(true, self.right_edge(self.width)) + self.left_width();
        self.buttons.iter().flatten().map(move |art| {
            let img = art.frames.first();
            let w = img.map(|i| i.w as i32).unwrap_or(BTN_W);
            let h = img.map(|i| i.h as i32).unwrap_or(BTN_H);
            let y = BAR_Y0 + ((BAR_H - h).max(0) / 2);
            let item = ((x, y, w, h), art);
            x += w;
            item
        })
    }
}

fn point_in(p: (i32, i32), r: (i32, i32, i32, i32)) -> bool {
    p.0 >= r.0 && p.1 >= r.1 && p.0 < r.0 + r.2 && p.1 < r.1 + r.3
}

fn load_pal(lib: &Library, name: &str) -> Option<Palette> {
    if !lib.has(name) {
        return None;
    }
    let bytes = lib.read(name).ok()?;
    Palette::parse(&bytes).ok()
}

fn load_frames(lib: &Library, name: &str, pal: Option<&Palette>) -> Vec<Image> {
    let Some(pal) = pal else {
        return Vec::new();
    };
    if !lib.has(name) {
        return Vec::new();
    }
    let Ok(bytes) = lib.read(name) else {
        return Vec::new();
    };
    let Ok(shp) = Shp::parse(&bytes) else {
        return Vec::new();
    };
    let mut frames = Vec::with_capacity(shp.frame_count());
    for i in 0..shp.frame_count() {
        let Ok(fr) = shp.frame(i) else {
            continue;
        };
        frames.push(frame_to_image(&fr, shp.width, shp.height, pal));
    }
    frames
}

fn load_first_frame(lib: &Library, name: &str, pal: Option<&Palette>) -> Option<Image> {
    load_frames(lib, name, pal).into_iter().next()
}

fn frame_to_image(
    fr: &rera21_assets::shp::Frame,
    sheet_w: usize,
    sheet_h: usize,
    pal: &Palette,
) -> Image {
    let w = sheet_w.max(1);
    let h = sheet_h.max(1);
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
            let di = (dy as usize * w + dx as usize) * 4;
            pixels[di..di + 4].copy_from_slice(&rgba);
        }
    }
    Image::new(w, h, pixels)
}

#[cfg(test)]
mod tests;
