//! Match clocks use simulation frames. Only the zero-time flash uses UI time.
use super::{Canvas, Hud, cameo, radar};
use crate::art::Art;
use crate::menu::font;
use rera21_match::battle::{BattleSession, support::TacticalClock};
use rera21_match::mission::MissionStatus;
use std::fmt::Write;
use std::time::{Duration, Instant};

/// The countdown is written in the local player's color.
const LOCAL_SIDE: u8 = 0;
/// Rows between two lines, beyond the line height of the type.
const LINE_GAP: i32 = 2;
/// Line height for text the bitmap type cannot write.
const PLAIN_LINE: i32 = 17;
const SIZE: u32 = 16;

/// The mission countdown takes the lowest line. Powers stack above it.
#[derive(Default)]
pub(super) struct Panel {
    mission: Option<(Option<String>, Row)>,
    rows: Vec<Row>,
}

struct Row {
    id: (u64, u8, Option<u32>),
    house: Option<u32>,
    label: String,
    ink: [u8; 4],
    digits: String,
    seconds: u32,
    flash: bool,
    deadline: Instant,
    present: bool,
}

impl Row {
    fn new(id: (u64, u8, Option<u32>), mut label: String, ink: [u8; 4], now: Instant) -> Self {
        label.push_str("  ");
        Self {
            id,
            house: None,
            label,
            ink,
            digits: String::with_capacity(8),
            seconds: u32::MAX,
            flash: false,
            deadline: now,
            present: true,
        }
    }

    fn update(&mut self, seconds: u32, now: Instant) {
        self.present = true;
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
        ink: impl Fn(u8, Option<u32>) -> [u8; 4],
        label: impl Fn(Option<&str>) -> String,
    ) {
        for row in &mut self.rows {
            row.present = false;
        }
        for clock in times {
            // Every outage follows the weapon clocks. Two campaign houses
            // on the same side can lose power independently.
            let id = (
                clock.order,
                clock.side,
                clock.house.filter(|_| clock.weapon.is_none()),
            );
            let index = self
                .rows
                .binary_search_by_key(&id, |r| r.id)
                .unwrap_or_else(|index| {
                    let title = label(clock.weapon);
                    let ink = ink(clock.side, clock.house);
                    let mut row = Row::new(id, title, ink, now);
                    row.house = clock.house;
                    self.rows.insert(index, row);
                    index
                });
            let row = &mut self.rows[index];
            if row.house != clock.house {
                row.house = clock.house;
                row.ink = ink(clock.side, clock.house);
            }
            row.update(clock.remaining / 15, now);
        }
        self.rows.retain(|r| r.present);
    }

    /// `label` resolves a string key and runs only when the mission names another one.
    fn sync_mission(
        &mut self,
        mission: Option<&MissionStatus>,
        now: Instant,
        ink: impl Fn(u8) -> [u8; 4],
        label: impl Fn(&str) -> String,
    ) {
        let Some((seconds, key)) =
            mission.and_then(|m| Some((m.timer_seconds?, m.timer_label.as_deref())))
        else {
            self.mission = None;
            return;
        };
        if self
            .mission
            .as_ref()
            .is_none_or(|(old, _)| old.as_deref() != key)
        {
            let title = key.map(label).unwrap_or_default();
            self.mission = Some((
                key.map(str::to_owned),
                Row::new((0, LOCAL_SIDE, None), title, ink(LOCAL_SIDE), now),
            ));
        }
        if let Some((_, row)) = &mut self.mission {
            row.update(seconds, now);
        }
    }
}

impl Hud {
    /// Countdowns stand on the bottom edge of the battlefield, against its right side.
    pub(super) fn draw_tactical_timers(
        &mut self,
        c: &mut Canvas,
        owners: Option<(&BattleSession, &Art)>,
        mission: Option<&MissionStatus>,
    ) {
        let now = self.ui_now();
        let ink = |side, house: Option<u32>| {
            owners
                .and_then(|(_, art)| {
                    let house = house.and_then(|slot| art.house_text(slot));
                    house.or_else(|| art.seat_text(side))
                })
                .map(|[r, g, b]| [r, g, b, 255])
                .unwrap_or_else(|| {
                    radar::seat_rgba(
                        side,
                        &self.seat_colors,
                        &self.seat_palette,
                        self.campaign_ink,
                    )
                })
        };
        let mut timers = std::mem::take(&mut self.tactical_timers);
        timers.sync_mission(
            mission,
            now,
            |side| ink(side, None),
            |key| self.panel_text(&key.to_ascii_lowercase(), key).to_owned(),
        );
        let assets = self.assets.as_ref();
        if let (Some((session, _)), Some(assets)) = (owners, assets) {
            timers.sync(session.tactical_clocks(), now, ink, |weapon| match weapon {
                Some(name) => {
                    cameo::support_display_name(Some(&assets.rules_ini), Some(&assets.csf), name)
                }
                None => cameo::lookup_csf(&assets.csf, "MSG:BlackoutTimer").unwrap_or_default(),
            });
        }
        let face = assets.and_then(|a| a.game_font.as_ref());
        let height = face.map_or(PLAIN_LINE, |f| f.line_height());
        let mut y = crate::game::BAR_Y0;
        let mission = timers.mission.iter().map(|(_, row)| (row, false));
        let powers = timers.rows.iter().map(|row| (row, row.id.0 != u64::MAX));
        for (row, flashes) in mission.chain(powers) {
            y -= height + LINE_GAP;
            if y < 0 {
                break;
            }
            let ink = row.ink;
            let tint = if row.seconds == 0 && row.flash && flashes {
                [236, 236, 236, 255]
            } else {
                ink
            };
            // The plate of the digits overlaps the end of the label, never the reverse.
            let mut end = self.viewport.sidebar_x - 3;
            let [digits, label] = [(&row.digits, tint), (&row.label, ink)].map(|(text, color)| {
                let bitmap = face.and_then(|f| f.width(text));
                let w = bitmap.unwrap_or_else(|| font::line_width(text, SIZE));
                end -= w;
                (text, color, face.filter(|_| bitmap.is_some()), end, w)
            });
            for (text, color, face, x, w) in [label, digits] {
                c.rect(x - 1, y - 1, w + 2, height + 2, [0, 0, 0, 255]);
                match face {
                    Some(face) => face.line(c, text, x, y, color),
                    None => font::label(c, text, x, y, w, SIZE, false, color),
                }
            }
        }
        self.tactical_timers = timers;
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
            house: None,
            order,
            remaining,
            weapon: Some("test"),
        };
        panel.sync(
            [clock(7, 14), clock(4, 15 * 3601)].into_iter(),
            now,
            |_, _| [0; 4],
            |_| "title".into(),
        );
        assert_eq!(panel.rows[0].digits, "1:00:01");
        assert_eq!(panel.rows[1].digits, "00:00");
        assert!(panel.rows[1].flash);
        panel.sync(
            [clock(7, 0)].into_iter(),
            now + Duration::from_secs(1),
            |_, _| [0; 4],
            |_| panic!(),
        );
        assert_eq!(panel.rows.len(), 1);
        assert!(!panel.rows[0].flash);
        assert_eq!(panel.rows[0].label, "title  ");
        panel.sync(
            [clock(7, 30)].into_iter(),
            now + Duration::from_secs(2),
            |_, _| [0; 4],
            |_| panic!(),
        );
        assert_eq!(panel.rows[0].digits, "00:02");
    }
    #[test]
    fn a_line_takes_the_color_of_the_house_that_owns_the_power() {
        let now = Instant::now();
        let mut panel = Panel::default();
        let clock = |side, house, order| TacticalClock {
            side,
            house,
            order,
            remaining: 900,
            weapon: Some("test"),
        };
        let ink = |side: u8, house: Option<u32>| [side, house.map_or(0, |h| h as u8), 0, 255];
        let lines = [
            clock(1, Some(7), 1),
            clock(1, Some(9), 2),
            clock(4, None, 3),
        ];
        panel.sync(lines.into_iter(), now, ink, |_| "title".into());
        let inks = |p: &Panel| p.rows.iter().map(|r| r.ink).collect::<Vec<_>>();
        assert_eq!(
            inks(&panel),
            [[1, 7, 0, 255], [1, 9, 0, 255], [4, 0, 0, 255]]
        );
        // A building that changes hands within its side hands over the line.
        panel.sync([clock(1, Some(9), 1)].into_iter(), now, ink, |_| panic!());
        assert_eq!(inks(&panel), [[1, 9, 0, 255]]);
    }
    #[test]
    fn blackouts_on_a_shared_side_keep_independent_lines() {
        let mut panel = Panel::default();
        let times = [3, 6].map(|house| TacticalClock {
            side: 1,
            house: Some(house),
            order: u64::MAX,
            remaining: house * 15,
            weapon: None,
        });
        panel.sync(
            times.into_iter(),
            Instant::now(),
            |_, _| [0; 4],
            |_| "power".into(),
        );
        assert_eq!(panel.rows.len(), 2);
        assert_eq!(panel.rows[0].digits, "00:03");
        assert_eq!(panel.rows[1].digits, "00:06");
    }

    #[test]
    fn the_mission_line_is_steady_at_zero_and_leaves_when_the_countdown_stops() {
        let now = Instant::now();
        let mut panel = Panel::default();
        let mut mission = crate::hud::tests::mission_radar_offline(false);
        let title = |key: &str| key.to_uppercase();
        panel.sync_mission(Some(&mission), now, |_| [9; 4], title);
        assert!(panel.mission.is_none());
        mission.timer_seconds = Some(3642);
        mission.timer_label = Some("eta".into());
        panel.sync_mission(Some(&mission), now, |_| [9; 4], title);
        let row = |p: &Panel| {
            p.mission
                .as_ref()
                .map(|(_, r)| (r.label.clone(), r.digits.clone()))
        };
        assert_eq!(row(&panel), Some(("ETA  ".into(), "1:00:42".into())));
        // An unnamed countdown shows its digits only.
        mission.timer_label = None;
        mission.timer_seconds = Some(0);
        panel.sync_mission(Some(&mission), now, |_| [9; 4], title);
        assert_eq!(row(&panel), Some(("  ".into(), "00:00".into())));
        mission.timer_seconds = None;
        panel.sync_mission(Some(&mission), now, |_| [9; 4], title);
        assert!(panel.mission.is_none());
    }
}
