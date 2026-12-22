//! Match clocks use simulation frames. Only the zero-time flash uses UI time.
use super::{BATTLE_W, Canvas, Hud, cameo, radar};
use crate::menu::font;
use rera21_match::battle::{BattleSession, support::TacticalClock};
use std::fmt::Write;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Panel {
    rows: Vec<Row>,
}

struct Row {
    id: (u64, u8),
    label: String,
    digits: String,
    seconds: u32,
    flash: bool,
    deadline: Instant,
    present: bool,
}

impl Row {
    fn update(&mut self, remaining: u32, now: Instant) {
        self.present = true;
        let seconds = remaining / 15;
        if self.seconds != seconds {
            self.seconds = seconds;
            self.digits.clear();
            if seconds >= 3600 {
                write!(&mut self.digits, "{}:", seconds / 3600).unwrap();
            }
            write!(
                &mut self.digits,
                "{:02}:{:02}",
                seconds / 60 % 60,
                seconds % 60
            )
            .unwrap();
        }
        if seconds == 0 && now >= self.deadline {
            self.deadline = now + Duration::from_secs(1);
            self.flash = !self.flash;
        }
    }
}

impl Panel {
    fn sync<'a>(
        &mut self,
        times: impl Iterator<Item = TacticalClock<'a>>,
        now: Instant,
        label: impl Fn(Option<&str>) -> String,
    ) {
        for row in &mut self.rows {
            row.present = false;
        }
        for clock in times {
            let id = (clock.order, clock.side);
            let index = self
                .rows
                .binary_search_by_key(&id, |r| r.id)
                .unwrap_or_else(|index| {
                    let mut title = label(clock.weapon);
                    title.push_str("  ");
                    self.rows.insert(
                        index,
                        Row {
                            id,
                            label: title,
                            digits: String::with_capacity(8),
                            seconds: u32::MAX,
                            flash: false,
                            deadline: now,
                            present: true,
                        },
                    );
                    index
                });
            self.rows[index].update(clock.remaining, now);
        }
        self.rows.retain(|r| r.present);
    }
}

impl Hud {
    pub(super) fn draw_tactical_timers(&mut self, c: &mut Canvas, session: &BattleSession) {
        let Some(assets) = self.assets.as_ref() else {
            return;
        };
        let now = self.ui_now();
        self.tactical_timers
            .sync(session.tactical_clocks(), now, |weapon| match weapon {
                Some(name) => {
                    cameo::support_display_name(Some(&assets.rules_ini), Some(&assets.csf), name)
                }
                None => cameo::lookup_csf(&assets.csf, "MSG:BlackoutTimer").unwrap_or_default(),
            });
        let face = assets.game_font.as_ref();
        let height = face.map_or(16, |f| f.height());
        let mut y = crate::game::BAR_Y0 - 2;
        for row in &self.tactical_timers.rows {
            y -= height;
            if y < 0 {
                break;
            }
            let ink = radar::seat_rgba(
                row.id.1,
                &self.seat_colors,
                &self.seat_palette,
                self.campaign_ink,
            );
            let tint = if row.seconds == 0 && row.flash && row.id.0 != u64::MAX {
                [236, 236, 236, 255]
            } else {
                ink
            };
            let mut end = BATTLE_W - 3;
            for (text, color) in [(&row.digits, tint), (&row.label, ink)] {
                let bitmap = face.and_then(|f| f.width(text));
                let w = bitmap.unwrap_or_else(|| font::line_width(text, height as u32));
                end -= w;
                c.rect(end - 1, y - 1, w + 2, height + 2, [0, 0, 0, 255]);
                if let Some(f) = face
                    && bitmap.is_some()
                {
                    f.line(c, text, end, y, color);
                } else {
                    font::label(c, text, end, y, w, height as u32, false, color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timers_follow_grant_order_and_only_the_digits_flash() {
        let now = Instant::now();
        let mut panel = Panel::default();
        let clock = |order, remaining| TacticalClock {
            side: 1,
            order,
            remaining,
            weapon: Some("test"),
        };
        panel.sync([clock(7, 14), clock(4, 15 * 3601)].into_iter(), now, |_| {
            "title".into()
        });
        assert_eq!(panel.rows[0].digits, "1:00:01");
        assert_eq!(panel.rows[1].digits, "00:00");
        assert!(panel.rows[1].flash);
        panel.sync(
            [clock(7, 0)].into_iter(),
            now + Duration::from_secs(1),
            |_| panic!(),
        );
        assert_eq!(panel.rows.len(), 1);
        assert!(!panel.rows[0].flash);
        assert_eq!(panel.rows[0].label, "title  ");
        panel.sync(
            [clock(7, 30)].into_iter(),
            now + Duration::from_secs(2),
            |_| panic!(),
        );
        assert_eq!(panel.rows[0].digits, "00:02");
    }
}
