//! Mission cue 55 (CreateRadarEvent) consumer for the sidebar radar.
//!
//! Mirrors verified cue→type conversion, near-duplicate suppression, lifetime,
//! and visibility/color display gates. A turning frame marks a visible event.

use crate::canvas::Image;
use crate::terrain::radar::Radar;
use rera21_assets::ini::Ini;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, TAU};

/// Mission presentation cue kind for CreateRadarEvent.
pub const CUE_RADAR_EVENT: u32 = 55;

const EVENT_TYPE_MAX: u8 = 16;
const EVENT_TYPE_COUNT: usize = (EVENT_TYPE_MAX as usize) + 1;

/// Active radar alert held for suppression / display.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ActiveRadarEvent {
    pub event_type: u8,
    pub x: i32,
    pub y: i32,
    pub start_tick: u32,
    /// Frame on the small map. It follows from the other fields, so a saved
    /// game leaves it out.
    #[serde(skip)]
    ping: Option<Ping>,
}

impl ActiveRadarEvent {
    pub(super) fn valid(&self) -> bool {
        use rera21_match::battle::MAX_MAP_AXIS;
        let cells = -MAX_MAP_AXIS..=MAX_MAP_AXIS;
        self.event_type <= EVENT_TYPE_MAX && cells.contains(&self.x) && cells.contains(&self.y)
    }

    /// Whether `length` steps have not yet passed. They count from the moment
    /// the frame around the event comes to rest.
    fn within(&self, length: u32, tick: u32) -> bool {
        match self.ping {
            Some(ping) => ping
                .settled
                .is_none_or(|at| tick.saturating_sub(at) < length),
            None => tick.saturating_sub(self.start_tick) < length,
        }
    }
}

/// Marker ready to paint on the live radar plate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadarEventMarker {
    pub x: i32,
    pub y: i32,
    pub high: [u8; 4],
    pub low: [u8; 4],
    ping: Option<Ping>,
}

#[derive(Clone, Copy)]
struct EventRule {
    suppression: u32,
    visibility: u32,
    duration: u32,
    unique: bool,
    colors: Option<(u32, u32)>,
}

/// Sidebar radar-event state: cue ingest, dedupe, expiry, display gates.
#[derive(Debug)]
pub struct RadarEventState {
    events: Vec<ActiveRadarEvent>,
    uses_yuri: bool,
    /// Classic `[General]` arrays; empty slots fall back to the Yuri table.
    classic_suppression: [Option<u32>; EVENT_TYPE_COUNT],
    classic_visibility: [Option<u32>; EVENT_TYPE_COUNT],
    classic_duration: [Option<u32>; EVENT_TYPE_COUNT],
    last_tick: u32,
    rules: PingRules,
}

impl Default for RadarEventState {
    fn default() -> Self {
        Self {
            events: Vec::new(),
            uses_yuri: false,
            classic_suppression: [None; EVENT_TYPE_COUNT],
            classic_visibility: [None; EVENT_TYPE_COUNT],
            classic_duration: [None; EVENT_TYPE_COUNT],
            last_tick: 0,
            rules: PingRules::default(),
        }
    }
}

impl RadarEventState {
    /// Bind edition flag and classic INI arrays from `[General]`.
    pub fn configure(&mut self, uses_yuri_events: bool, rules: &Ini) {
        self.uses_yuri = uses_yuri_events;
        self.classic_suppression = [None; EVENT_TYPE_COUNT];
        self.classic_visibility = [None; EVENT_TYPE_COUNT];
        self.classic_duration = [None; EVENT_TYPE_COUNT];
        fill_classic_array(
            rules.get("General", "RadarEventSuppressionDistances"),
            &mut self.classic_suppression,
        );
        fill_classic_array(
            rules.get("General", "RadarEventVisibilityDurations"),
            &mut self.classic_visibility,
        );
        fill_classic_array(
            rules.get("General", "RadarEventDurations"),
            &mut self.classic_duration,
        );
        let number = |key, default| {
            rules
                .get("General", key)
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(default)
        };
        let default = PingRules::default();
        self.rules = PingRules {
            radius: number("RadarEventMinRadius", default.radius),
            speed: number("RadarEventSpeed", default.speed),
            turn: number("RadarEventRotationSpeed", default.turn),
            fade: number("RadarEventColorSpeed", default.fade),
        };
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.last_tick = 0;
    }

    pub(super) fn restore_events(&mut self, events: Vec<ActiveRadarEvent>) {
        self.events = events;
    }

    pub fn active(&self) -> &[ActiveRadarEvent] {
        &self.events
    }

    /// Drop state when the battle clock rewinds (mission / session restart).
    ///
    /// `tick` is the live battle clock from the HUD (`apply_mission_cues`), not
    /// a cue payload stamp. Returns `true` when a rewind cleared events so the
    /// HUD can restore lower cue-seq consumption without a manual reset.
    pub fn note_tick(&mut self, tick: u32) -> bool {
        let rewound = tick < self.last_tick;
        if rewound {
            self.events.clear();
        }
        self.last_tick = tick;
        rewound
    }

    /// Ingest one CreateRadarEvent cue payload (type param + cell).
    ///
    /// `tick` is the original cue start stamp (`cue.tick`). Age is measured
    /// against the battle clock from [`Self::note_tick`]: late-but-not-expired
    /// cues keep their remaining visibility; already-expired cues are skipped.
    /// Ingest never advances or rewinds the battle watermark (no receive-time
    /// revive via `max(cue.tick, battle)`).
    pub fn ingest_cue(&mut self, value: &str, x: i32, y: i32, tick: u32) {
        let Some(type_index) = parse_type_param(value) else {
            return;
        };
        // Yuri forwards the map value; classic Action 55 stays one-based (typeIndex - 1).
        let radar_type = if self.uses_yuri {
            type_index
        } else {
            type_index - 1
        };
        if !is_radar_event_type(radar_type) {
            return;
        }
        self.insert(radar_type as u8, x, y, tick, self.last_tick);
    }

    /// Live notifications already carry the event index and original tick.
    /// A simulation batch can advance several ticks between HUD draws.
    pub(super) fn notify(&mut self, event_type: u8, x: i32, y: i32, tick: u32) -> bool {
        self.insert(event_type, x, y, tick, self.last_tick.max(tick))
    }

    fn insert(&mut self, event_type: u8, x: i32, y: i32, tick: u32, battle: u32) -> bool {
        let duration = duration_for(self.uses_yuri, &self.classic_duration, event_type);
        // Already past lifetime vs the live clock → drop (do not restart at receive).
        if battle.saturating_sub(tick) >= duration {
            return false;
        }
        self.expire(battle);
        if self.should_suppress(event_type, x, y) {
            return false;
        }
        self.events.push(ActiveRadarEvent {
            event_type,
            x,
            y,
            start_tick: tick,
            ping: None,
        });
        true
    }

    /// Move the frames to the given step. A new frame starts at the farthest
    /// border of the small map.
    pub(super) fn animate(&mut self, radar: &Radar, tick: u32) {
        let (w, h) = (radar.plate().w as i32, radar.plate().h as i32);
        for event in &mut self.events {
            let ping = event.ping.get_or_insert_with(|| {
                let (x, y) = radar.point(event.x * 256, event.y * 256);
                Ping::new(
                    &self.rules,
                    x.max(y).max(w - x).max(h - y),
                    event.start_tick,
                )
            });
            ping.advance(&self.rules, tick);
        }
    }

    pub(super) fn draw(&self, picture: &mut Image, radar: &Radar, tick: u32) {
        self.for_each_visible_marker(tick, |marker| {
            if let Some(ping) = &marker.ping {
                let at = radar.point(marker.x * 256, marker.y * 256);
                ping.draw(picture, at, marker.high, marker.low);
            }
        });
    }

    /// Remove events past their lifetime.
    ///
    /// Duration is resolved from rule fields before the queue is mutated so
    /// `retain` does not alias `self`; the event list is not copied.
    pub fn expire(&mut self, tick: u32) {
        let Self {
            events,
            uses_yuri,
            classic_duration,
            ..
        } = self;
        events.retain(|e| {
            let duration = duration_for(*uses_yuri, classic_duration, e.event_type);
            e.within(duration, tick)
        });
    }

    #[cfg(test)]
    fn has_visible_marker(&self, tick: u32) -> bool {
        self.events
            .iter()
            .any(|e| self.marker_if_visible(e, tick).is_some())
    }

    /// Production path: visit visible markers without allocating a Vec.
    ///
    pub fn for_each_visible_marker(&self, tick: u32, mut visit: impl FnMut(RadarEventMarker)) {
        for e in &self.events {
            if let Some(marker) = self.marker_if_visible(e, tick) {
                visit(marker);
            }
        }
    }

    /// Collect visible markers for tests. Prefer
    /// [`Self::for_each_visible_marker`] on the live radar draw path.
    #[cfg(test)]
    pub fn visible_markers(&self, tick: u32) -> Vec<RadarEventMarker> {
        let mut out = Vec::new();
        self.for_each_visible_marker(tick, |m| out.push(m));
        out
    }

    fn marker_if_visible(&self, e: &ActiveRadarEvent, tick: u32) -> Option<RadarEventMarker> {
        let visibility = self.event_visibility(e.event_type);
        if visibility == 0 {
            return None;
        }
        if !e.within(visibility, tick) {
            return None;
        }
        let (high, low) = self.event_marker_colors(e.event_type)?;
        Some(RadarEventMarker {
            x: e.x,
            y: e.y,
            high: rgb_u32(high),
            low: rgb_u32(low),
            ping: e.ping,
        })
    }

    fn should_suppress(&self, event_type: u8, x: i32, y: i32) -> bool {
        if !self.should_suppress_event(event_type) {
            return false;
        }
        // Classic compares truncated distance <= radius. Yuri uses < radius.
        let limit = u128::from(self.event_suppression(event_type)) + u128::from(!self.uses_yuri);
        self.events.iter().any(|e| {
            if e.event_type != event_type {
                return false;
            }
            let dx = u128::from(x.abs_diff(e.x));
            let dy = u128::from(y.abs_diff(e.y));
            dx * dx + dy * dy < limit * limit
        })
    }

    fn should_suppress_event(&self, event_type: u8) -> bool {
        self.uses_classic_event(event_type) || yuri_rule(event_type).is_some_and(|r| r.unique)
    }

    fn uses_classic_event(&self, event_type: u8) -> bool {
        !self.uses_yuri && event_type <= 5
    }

    fn event_suppression(&self, event_type: u8) -> u32 {
        if self.uses_yuri {
            return yuri_rule(event_type).map(|r| r.suppression).unwrap_or(0);
        }
        self.classic_suppression
            .get(event_type as usize)
            .copied()
            .flatten()
            .or_else(|| yuri_rule(event_type).map(|r| r.suppression))
            .unwrap_or(0)
    }

    fn event_visibility(&self, event_type: u8) -> u32 {
        if self.uses_yuri || event_type == 13 {
            return yuri_rule(event_type).map(|r| r.visibility).unwrap_or(0);
        }
        self.classic_visibility
            .get(event_type as usize)
            .copied()
            .flatten()
            .or_else(|| yuri_rule(event_type).map(|r| r.visibility))
            .unwrap_or(0)
    }

    fn event_marker_colors(&self, event_type: u8) -> Option<(u32, u32)> {
        if self.uses_classic_event(event_type) {
            return Some(match event_type {
                5 => (rgb(255, 255, 0), rgb(132, 132, 0)),
                1 => (rgb(0, 255, 255), rgb(0, 132, 132)),
                _ => (rgb(255, 0, 255), rgb(132, 0, 132)),
            });
        }
        yuri_rule(event_type).and_then(|r| r.colors)
    }
}

/// Duration lookup decoupled from the mutable event queue (see [`RadarEventState::expire`]).
fn duration_for(
    uses_yuri: bool,
    classic_duration: &[Option<u32>; EVENT_TYPE_COUNT],
    event_type: u8,
) -> u32 {
    if uses_yuri || event_type == 13 {
        return yuri_rule(event_type).map(|r| r.duration).unwrap_or(0);
    }
    classic_duration
        .get(event_type as usize)
        .copied()
        .flatten()
        .or_else(|| yuri_rule(event_type).map(|r| r.duration))
        .unwrap_or(0)
}

/// Pack 24-bit RGB as `0x00RRGGBB` without hex literals.
const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    u32::from_be_bytes([0, r, g, b])
}

fn is_radar_event_type(value: i32) -> bool {
    (0..=i32::from(EVENT_TYPE_MAX)).contains(&value)
}

fn parse_type_param(value: &str) -> Option<i32> {
    let t = value.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<i32>().ok()
}

fn rgb_u32(packed: u32) -> [u8; 4] {
    let [_, r, g, b] = packed.to_be_bytes();
    [r, g, b, 255]
}

fn fill_classic_array(raw: Option<&str>, out: &mut [Option<u32>; EVENT_TYPE_COUNT]) {
    let Some(raw) = raw else {
        return;
    };
    for (i, part) in raw.split(',').enumerate() {
        if i >= EVENT_TYPE_COUNT {
            break;
        }
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(n) = t.parse::<u32>() {
            out[i] = Some(n);
        }
    }
}

fn yuri_rule(event_type: u8) -> Option<EventRule> {
    // Rows: suppression, visibility, duration, unique, optional high/low marker.
    // Gap: type 16 (AllyUnderAttack) has visibility 200 but no marker colors yet —
    // resource/art wiring for that ping is not connected; markers stay hidden.
    const TABLE: &[(u8, EventRule)] = &[
        (
            0,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 400,
                unique: true,
                colors: Some((rgb(255, 0, 255), rgb(128, 0, 128))),
            },
        ),
        (
            1,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 400,
                unique: false,
                colors: Some((rgb(255, 255, 0), rgb(128, 128, 0))),
            },
        ),
        (
            2,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 400,
                unique: false,
                colors: Some((rgb(255, 255, 0), rgb(128, 128, 0))),
            },
        ),
        (
            3,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 600,
                unique: true,
                colors: Some((rgb(255, 0, 255), rgb(128, 0, 128))),
            },
        ),
        (
            4,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 400,
                unique: true,
                colors: Some((rgb(255, 0, 255), rgb(128, 0, 128))),
            },
        ),
        (
            5,
            EventRule {
                suppression: 6,
                visibility: 200,
                duration: 400,
                unique: true,
                colors: Some((rgb(0, 255, 255), rgb(0, 128, 128))),
            },
        ),
        (
            6,
            EventRule {
                suppression: 2,
                visibility: 0,
                duration: 200,
                unique: true,
                colors: None,
            },
        ),
        (
            7,
            EventRule {
                suppression: 8,
                visibility: 0,
                duration: 200,
                unique: true,
                colors: None,
            },
        ),
        (
            8,
            EventRule {
                suppression: 2,
                visibility: 0,
                duration: 400,
                unique: true,
                colors: None,
            },
        ),
        (
            9,
            EventRule {
                suppression: 5,
                visibility: 0,
                duration: 400,
                unique: false,
                colors: None,
            },
        ),
        (
            10,
            EventRule {
                suppression: 8,
                visibility: 0,
                duration: 100,
                unique: false,
                colors: None,
            },
        ),
        (
            11,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 200,
                unique: true,
                colors: Some((rgb(255, 255, 0), rgb(128, 128, 0))),
            },
        ),
        (
            12,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 400,
                unique: false,
                colors: Some((rgb(255, 255, 0), rgb(128, 128, 0))),
            },
        ),
        (
            13,
            EventRule {
                suppression: 8,
                visibility: 0,
                duration: 5,
                unique: false,
                colors: None,
            },
        ),
        (
            14,
            EventRule {
                suppression: 8,
                visibility: 0,
                duration: 200,
                unique: true,
                colors: None,
            },
        ),
        (
            15,
            EventRule {
                suppression: 8,
                visibility: 0,
                duration: 400,
                unique: true,
                colors: None,
            },
        ),
        (
            16,
            EventRule {
                suppression: 8,
                visibility: 200,
                duration: 600,
                unique: true,
                // Gap: no high/low RGB until the AllyUnderAttack marker resource is wired.
                colors: None,
            },
        ),
    ];
    TABLE
        .iter()
        .find(|(k, _)| *k == event_type)
        .map(|(_, r)| *r)
}

/// How the frame around an event moves, from `[General]`.
#[derive(Clone, Copy, Debug)]
struct PingRules {
    /// Smallest distance of a corner from the event, in pixels.
    radius: f32,
    /// Pixels per step by which the frame closes in.
    speed: f32,
    /// Radians per step.
    turn: f32,
    /// Share of the way between the two colours per step.
    fade: f32,
}

impl Default for PingRules {
    fn default() -> Self {
        Self {
            radius: 5.0,
            speed: 1.0,
            turn: 0.1,
            fade: 0.05,
        }
    }
}

/// A square that closes in on the event while it turns, slows down, and stops
/// with level sides. The time an event stays visible starts when it stops.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ping {
    radius: f32,
    angle: f32,
    turn: f32,
    shade: f32,
    fade: f32,
    /// Step this state belongs to.
    tick: u32,
    settled: Option<u32>,
}

impl Ping {
    fn new(rules: &PingRules, radius: i32, tick: u32) -> Self {
        Self {
            radius: radius as f32,
            angle: FRAC_PI_4,
            turn: rules.turn,
            shade: 0.0,
            fade: rules.fade,
            tick,
            settled: None,
        }
    }

    fn advance(&mut self, rules: &PingRules, tick: u32) {
        while self.tick < tick {
            self.tick += 1;
            self.radius = (self.radius - rules.speed).max(rules.radius);
            if self.settled.is_none() {
                // Angle since the sides were last level.
                let past = (self.angle + FRAC_PI_4) % FRAC_PI_2;
                if (self.radius - rules.radius).abs() >= 0.01 {
                    self.angle += self.turn;
                } else if past < self.turn {
                    self.angle += past;
                    self.settled = Some(self.tick);
                } else {
                    self.angle += self.turn;
                    self.turn = (self.turn - rules.turn * 0.02).max(rules.turn / 3.0);
                }
                self.angle %= TAU;
            }
            swing(&mut self.shade, &mut self.fade);
        }
    }

    fn corners(&self, (x, y): (i32, i32)) -> [(i32, i32); 4] {
        let dx = (self.radius * self.angle.cos()) as i32;
        let dy = (self.radius * self.angle.sin()) as i32;
        [
            (x + dx, y + dy),
            (x - dy, y + dx),
            (x - dx, y - dy),
            (x + dy, y - dx),
        ]
    }

    fn draw(&self, picture: &mut Image, at: (i32, i32), high: [u8; 4], low: [u8; 4]) {
        let corners = self.corners(at);
        let (a, b) = (corners[0], corners[1]);
        let length = (a.0 - b.0).abs().max((a.1 - b.1).abs()).max(1) as f32;
        // The colours run along the sides as fast as they change over time.
        let mut fade = self.radius * 2.0 * FRAC_1_SQRT_2 / length * self.fade;
        let mut shade = self.shade;
        let size = (picture.w as i32, picture.h as i32);
        for (i, &from) in corners.iter().enumerate() {
            let Some((a, b)) = cut(from, corners[(i + 1) % 4], size) else {
                continue;
            };
            line(a, b, |x, y| {
                let i = 4 * (y as usize * picture.w + x as usize);
                for ((out, high), low) in picture.pixels[i..i + 3].iter_mut().zip(high).zip(low) {
                    *out = (f32::from(high) * (1.0 - shade) + f32::from(low) * shade) as u8;
                }
                swing(&mut shade, &mut fade);
            });
        }
    }
}

/// Move `value` by `step` and turn round at zero and one.
fn swing(value: &mut f32, step: &mut f32) {
    *value += *step;
    if (*value < 0.0 && *step < 0.0) || (*value > 1.0 && *step > 0.0) {
        *value = value.clamp(0.0, 1.0);
        *step = -*step;
    }
}

/// The part of a side that lies on the picture. Its ends are whole pixels, so
/// a side that leaves the picture runs at a slightly different slope.
fn cut(a: (i32, i32), b: (i32, i32), (w, h): (i32, i32)) -> Option<((i32, i32), (i32, i32))> {
    let (right, bottom) = (f64::from(w - 1), f64::from(h - 1));
    let mut ends = [a, b].map(|(x, y)| (f64::from(x), f64::from(y)));
    let (dx, dy) = (ends[1].0 - ends[0].0, ends[1].1 - ends[0].1);
    // Outside above, below, right and left. One end can be outside of two.
    let sides = |(x, y): (f64, f64)| [y < 0.0, y >= bottom + 1.0, x >= right + 1.0, x < 0.0];
    // Each pass moves one end onto one border.
    for _ in 0..8 {
        let out = ends.map(sides);
        if (0..4).any(|i| out[0][i] && out[1][i]) {
            return None;
        }
        let Some(i) = out.iter().position(|o| o.contains(&true)) else {
            return Some(ends.map(|(x, y)| (x as i32, y as i32)).into());
        };
        let (x, y) = ends[0];
        let across = |row: f64| ((row - y) * (dx / dy) + x, row);
        let along = |column: f64| (column, (column - x) * (dy / dx) + y);
        ends[i] = match out[i] {
            [true, ..] => across(0.0),
            [_, true, ..] => across(bottom),
            [_, _, true, _] => along(right),
            _ => along(0.0),
        };
    }
    None
}

/// Every pixel from the left end to the right end, both included.
fn line(a: (i32, i32), b: (i32, i32), mut plot: impl FnMut(i32, i32)) {
    let (a, b) = if a.0 > b.0 { (b, a) } else { (a, b) };
    let (dx, dy, down) = (b.0 - a.0, (b.1 - a.1).abs(), (b.1 - a.1).signum());
    let (mut x, mut y) = a;
    let steep = dy >= dx;
    let (long, short) = if steep { (dy, dx) } else { (dx, dy) };
    let mut error = 2 * short - long;
    for _ in 0..=long {
        plot(x, y);
        if error > 0 {
            if steep {
                x += 1
            } else {
                y += down
            }
            error -= 2 * long;
        }
        error += 2 * short;
        if steep { y += down } else { x += 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_are_cut_at_the_border_of_the_picture() {
        let size = (100, 50);
        assert_eq!(cut((3, 4), (90, 40), size), Some(((3, 4), (90, 40))));
        assert_eq!(cut((-10, 10), (10, 20), size), Some(((0, 15), (10, 20))));
        assert_eq!(cut((50, -20), (50, 80), size), Some(((50, 0), (50, 49))));
        assert_eq!(cut((-20, -10), (120, 60), size), Some(((0, 0), (98, 49))));
        assert_eq!(cut((-20, 10), (-1, 40), size), None);
        // Crosses neither border, but no side excludes both ends at once.
        assert_eq!(cut((-30, 20), (10, -30), size), None);
    }

    /// Steps and shape recorded from the reference client for an event at pixel
    /// (79, 51) of a picture of 118 x 108 pixels, with the stock rules.
    #[test]
    fn the_frame_closes_in_and_settles_with_level_sides() {
        let rules = PingRules {
            radius: 8.0,
            speed: 1.2,
            turn: 0.05,
            fade: 0.1,
        };
        let mut ping = Ping::new(&rules, 79, 180);
        assert_eq!(ping.corners((79, 51))[0], (134, 106));
        ping.advance(&rules, 210);
        assert!((ping.radius - 43.0).abs() < 0.01);
        assert!((ping.angle - (FRAC_PI_4 + 1.5)).abs() < 0.001);
        ping.advance(&rules, 243);
        assert_eq!((ping.radius, ping.settled), (8.0, None));
        ping.advance(&rules, 400);
        assert_eq!(ping.settled, Some(244));
        let [(x, y), ..] = ping.corners((0, 0));
        assert_eq!((x.abs(), y.abs()), (5, 5));
        // Skipped steps lead to the same state.
        let mut stepped = Ping::new(&rules, 79, 180);
        (181..=400).for_each(|tick| stepped.advance(&rules, tick));
        assert_eq!(stepped, ping);
    }

    fn yuri_state() -> RadarEventState {
        let mut s = RadarEventState::default();
        s.configure(true, &Ini::default());
        s
    }

    fn classic_state_with_duration(duration: u32) -> RadarEventState {
        let ini = Ini::parse(
            format!(
                "[General]\n\
                 RadarEventSuppressionDistances=2\n\
                 RadarEventVisibilityDurations=200\n\
                 RadarEventDurations={duration}\n"
            )
            .as_bytes(),
        )
        .expect("ini");
        let mut s = RadarEventState::default();
        s.configure(false, &ini);
        s
    }

    #[test]
    fn bridge_repair_alerts_obey_distance_and_expire_between_draws() {
        let mut s = yuri_state();
        let kind = rera21_match::battle::BridgeRepairCue::EVENT_TYPE;
        assert!(s.notify(kind, 10, 10, 12));
        assert!(!s.notify(kind, 13, 14, 211));
        assert!(s.notify(kind, 18, 10, 211));
        assert!(s.notify(kind, 10, 10, 212));
        assert_eq!(s.active().len(), 2);
        assert!(!s.has_visible_marker(212));
    }

    #[test]
    fn yuri_cue_type_index_is_forwarded_raw() {
        let mut s = yuri_state();
        // Allied map Action 55 type 11 → BeaconPlaced.
        s.ingest_cue("11", 4, 5, 10);
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].event_type, 11);
        assert_eq!(s.active()[0].x, 4);
        assert_eq!(s.active()[0].y, 5);
    }

    #[test]
    fn classic_cue_type_index_is_one_based() {
        let mut s = classic_state_with_duration(37);
        // Classic Action 55 param 1 → GenericCombat (0).
        s.ingest_cue("1", 2, 3, 0);
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].event_type, 0);
    }

    #[test]
    fn unknown_or_blank_type_is_ignored() {
        let mut s = yuri_state();
        s.ingest_cue("", 0, 0, 0);
        s.ingest_cue("99", 0, 0, 0);
        s.ingest_cue("nope", 0, 0, 0);
        assert!(s.active().is_empty());
    }

    #[test]
    fn unique_events_dedupe_within_suppression_distance() {
        let mut s = yuri_state();
        s.ingest_cue("11", 10, 10, 0);
        s.ingest_cue("11", 12, 10, 1); // dist 2 < 8 → suppressed
        assert_eq!(s.active().len(), 1);
        s.ingest_cue("11", 30, 10, 2); // far → kept
        assert_eq!(s.active().len(), 2);
    }

    #[test]
    fn non_unique_events_are_not_suppressed() {
        let mut s = yuri_state();
        // ConstructionComplete (12) is not unique.
        s.ingest_cue("12", 0, 0, 0);
        s.ingest_cue("12", 1, 0, 1);
        assert_eq!(s.active().len(), 2);
    }

    #[test]
    fn classic_near_duplicate_uses_inclusive_range() {
        let mut s = classic_state_with_duration(37);
        s.ingest_cue("1", 0, 0, 0); // type 0, unique via classic 0..=5
        s.ingest_cue("1", 2, 0, 1); // dist 2 <= suppression 2 → suppressed
        assert_eq!(s.active().len(), 1);
        s.ingest_cue("1", 3, 0, 2); // dist 3 > 2 → kept
        assert_eq!(s.active().len(), 2);
    }

    #[test]
    fn events_expire_after_duration() {
        let mut s = yuri_state();
        // BuildingCaptured (10): duration 100.
        s.ingest_cue("10", 1, 1, 0);
        assert_eq!(s.active().len(), 1);
        s.expire(99);
        assert_eq!(s.active().len(), 1);
        s.expire(100);
        assert!(s.active().is_empty());
    }

    #[test]
    fn visibility_zero_or_missing_colors_hide_markers() {
        let mut s = yuri_state();
        s.ingest_cue("10", 1, 1, 0); // BuildingCaptured: visibility 0, no colors
        s.ingest_cue("16", 2, 2, 0); // AllyUnderAttack: visibility 200, no colors
        s.ingest_cue("11", 3, 3, 0); // BeaconPlaced: visible
        let markers = s.visible_markers(0);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0].x, 3);
        assert_eq!(markers[0].high, [255, 255, 0, 255]);
    }

    #[test]
    fn visibility_duration_gates_markers_before_lifetime_ends() {
        let mut s = yuri_state();
        s.ingest_cue("11", 0, 0, 0); // visibility 200, duration 200
        assert_eq!(s.visible_markers(199).len(), 1);
        assert!(s.visible_markers(200).is_empty());
        assert_eq!(s.active().len(), 1);
        s.expire(200);
        assert!(s.active().is_empty());
    }

    #[test]
    fn start_tick_drives_visibility_and_expire_age() {
        let mut s = yuri_state();
        // BeaconPlaced: visibility 200, duration 200; age from original cue stamp.
        s.note_tick(50);
        s.ingest_cue("11", 0, 0, 50);
        assert_eq!(s.visible_markers(50).len(), 1);
        assert_eq!(s.visible_markers(249).len(), 1);
        assert!(s.visible_markers(250).is_empty());
        assert_eq!(s.active().len(), 1);
        s.expire(249);
        assert_eq!(s.active().len(), 1);
        s.expire(250);
        assert!(s.active().is_empty());
        // Rewind battle clock, then ingest under the new watermark.
        assert!(s.note_tick(0));
        s.note_tick(10);
        let mut painted = 0u32;
        s.ingest_cue("11", 1, 1, 10);
        s.for_each_visible_marker(10, |_| painted += 1);
        assert_eq!(painted, 1);
    }

    #[test]
    fn battle_tick_rewind_clears_active_events() {
        let mut s = yuri_state();
        s.note_tick(50);
        s.ingest_cue("11", 0, 0, 50);
        assert_eq!(s.active().len(), 1);
        assert!(s.note_tick(0));
        assert!(s.active().is_empty());
    }

    /// Late cross-frame cues: battle clock (`note_tick`) vs original cue stamp.
    ///
    /// Mirrors HUD `apply_mission_cues`: `note_tick(battle)` then
    /// `ingest_cue(..., cue.tick)`. Late-but-live keeps remaining visibility;
    /// expired late cues are skipped; ingest does not move the battle clock.
    #[test]
    fn delayed_batch_cues_keep_remaining_or_skip_expired() {
        let mut s = yuri_state();
        // BeaconPlaced: visibility 200, duration 200.
        s.note_tick(100);
        s.ingest_cue("11", 0, 0, 50); // age 50 < 200 → remaining window
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].start_tick, 50);
        assert_eq!(s.visible_markers(100).len(), 1);
        assert_eq!(s.visible_markers(249).len(), 1);
        assert!(s.visible_markers(250).is_empty());

        // Same-batch second late cue: unique near-dupe suppressed; clock unchanged.
        s.ingest_cue("11", 1, 0, 55);
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].x, 0);
        // Rewind from 100 (not from cue stamps) proves ingest did not advance the clock.
        assert!(s.note_tick(99));
        assert!(s.active().is_empty());

        // Expired late cue: age >= duration → skip (no receive-time revive).
        s.note_tick(300);
        s.ingest_cue("11", 3, 3, 50);
        assert!(s.active().is_empty());

        // Session restart then a fresh in-window cue.
        assert!(s.note_tick(0));
        s.note_tick(60);
        s.ingest_cue("11", 9, 9, 40);
        assert_eq!(s.active().len(), 1);
        assert_eq!(s.active()[0].x, 9);
        assert_eq!(s.active()[0].start_tick, 40);
        assert_eq!(s.visible_markers(60).len(), 1);
        assert!(s.visible_markers(240).is_empty()); // age 200
    }

    #[test]
    fn configure_reads_classic_ini_duration_and_visibility() {
        let mut s = classic_state_with_duration(37);
        s.ingest_cue("1", 0, 0, 0);
        // Duration 37 from INI (not Yuri table 400).
        s.expire(36);
        assert_eq!(s.active().len(), 1);
        s.expire(37);
        assert!(s.active().is_empty());

        s.ingest_cue("1", 0, 0, 100);
        assert_eq!(s.visible_markers(100).len(), 1);
        // Visibility 200 from INI.
        assert!(s.visible_markers(300).is_empty());
    }
}
