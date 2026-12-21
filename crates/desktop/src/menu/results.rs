//! Skirmish standings on the same logical canvas as the rest of the shell.
use super::{
    Canvas, Config, LOGIC_H, LOGIC_W, Library, RailNav, Skin, clear_logic, font, present_logic,
    rail_row_at, setup, to_logic,
};
use crate::canvas::Image;
use rera21_match::battle::SkirmishResult;

const YELLOW: [u8; 4] = [255, 255, 0, 255];
const COL_RIGHT: [i32; 4] = [288, 370, 452, 530];
const FONTSIZE: u32 = 15;

struct Line {
    player: String,
    color: [u8; 4],
    fields: [String; 4],
}

pub(crate) struct Results {
    skin: Skin,
    bars: Vec<Option<Image>>,
    lines: Vec<Line>,
    time: String,
    logic: Canvas,
    pressed: bool,
}

fn clock(elapsed: u32) -> String {
    format!(
        "時間:{:02}:{:02}:{:02}",
        elapsed / 3600,
        elapsed / 60 % 60,
        elapsed % 60
    )
}

fn aligned(canvas: &mut Canvas, text: &str, right: i32, y: i32, color: [u8; 4]) {
    let width = font::line_width(text, FONTSIZE);
    font::label(
        canvas,
        text,
        right - width,
        y,
        width + 1,
        FONTSIZE,
        false,
        color,
    );
}

fn continue_press(pressed: &mut bool, action: &str, x: i32, y: i32) -> bool {
    let (x, y) = to_logic(x, y);
    let hit = rail_row_at(x, y) == Some(8);
    match action {
        "down" => *pressed = hit,
        "right" => *pressed = false,
        "up" => return std::mem::take(pressed) && hit,
        _ => {}
    }
    false
}

impl Results {
    pub(crate) fn new(
        lib: &Library,
        cfg: &Config,
        hud: &crate::hud::Hud,
        elapsed: u32,
        standings: &[SkirmishResult],
    ) -> Self {
        let stem = match cfg.faction {
            1 => "mpsscrn",
            2 => "mpyscrn",
            _ => "mpascrn",
        };
        let colors = cfg.setup.resolved_colors();
        let lines = standings
            .iter()
            .map(|r| Line {
                player: hud.skirmish_player_name(r.side).to_owned(),
                color: colors
                    .get(usize::from(r.side))
                    .copied()
                    .flatten()
                    .and_then(|n| setup::COLORS.get(usize::from(n)).copied())
                    .unwrap_or(YELLOW),
                fields: [r.killed, r.lost, r.built, r.score].map(|n| n.to_string()),
            })
            .collect();
        let bars = (1..=standings.len() + 2)
            .map(|n| setup::load_pcx(lib, &format!("{stem}lbar{n:02}.pcx")))
            .collect();
        Self {
            skin: Skin::with_backdrop(lib, Some(stem)),
            bars,
            lines,
            time: clock(elapsed),
            logic: Canvas {
                labels: Default::default(),
                w: LOGIC_W as usize,
                h: LOGIC_H as usize,
                pixels: vec![0; (LOGIC_W * LOGIC_H * 4) as usize],
            },
            pressed: false,
        }
    }

    pub(crate) fn cancel_press(&mut self) {
        self.pressed = false;
    }

    pub(crate) fn pointer(&mut self, action: &str, x: i32, y: i32) -> bool {
        continue_press(&mut self.pressed, action, x, y)
    }

    pub(crate) fn draw(&mut self, dest: &mut Canvas, hover: (i32, i32)) {
        let c = &mut self.logic;
        std::mem::swap(&mut c.labels, &mut dest.labels);
        c.labels.clear();
        clear_logic(c);
        self.skin.base(c, "results");
        for (n, bar) in self.bars.iter().enumerate() {
            if let Some(bar) = bar {
                c.blit(bar, 95, 115 + (n as i32 * 110 + 1) / 3);
            }
        }
        font::label(c, "遊戲:1", 99, 123, 174, FONTSIZE, false, YELLOW);
        aligned(c, &self.time, 530, 123, YELLOW);
        font::label(c, "玩家", 99, 159, 113, FONTSIZE, false, YELLOW);
        for (text, right) in ["摧毀數", "損失數", "建造數", "分數"]
            .into_iter()
            .zip(COL_RIGHT)
        {
            aligned(c, text, right, 159, YELLOW);
        }
        for (n, line) in self.lines.iter().enumerate() {
            let y = 196 + (n as i32 * 110 + 1) / 3;
            font::label(c, &line.player, 99, y, 113, FONTSIZE, false, line.color);
            for (text, right) in line.fields.iter().zip(COL_RIGHT) {
                aligned(c, text, right, y, line.color);
            }
        }
        self.skin.rail(
            c,
            "results",
            "遭遇戰積分",
            &[(8, "繼續", true)],
            to_logic(hover.0, hover.1),
            self.pressed,
            "",
            RailNav::default(),
        );
        present_logic(c, dest);
        std::mem::swap(&mut c.labels, &mut dest.labels);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_requires_a_fresh_press_and_release_on_the_last_row() {
        let mut down = false;
        assert!(!continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "down", 1140, 890));
        assert!(!continue_press(&mut down, "up", 1140, 810));
        assert!(!continue_press(&mut down, "down", 500, 890));
        assert!(!continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "down", 1140, 890));
        assert!(continue_press(&mut down, "up", 1140, 890));
        assert!(!continue_press(&mut down, "up", 1140, 890));
    }

    #[test]
    fn time_has_independent_hours_minutes_and_seconds() {
        assert_eq!(clock(31), "時間:00:00:31");
        assert_eq!(clock(3_719), "時間:01:01:59");
    }
}
