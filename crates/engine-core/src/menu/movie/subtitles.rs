//! Timed text is indexed by the decoded picture, independently of game time.
use crate::canvas::Canvas;
use crate::library::Library;
use crate::menu::font;

#[derive(Default)]
pub(super) struct Track {
    cues: Vec<Cue>,
    next: usize,
    frame: u64,
    fps_num: u64,
    fps_den: u64,
}

struct Cue {
    start: u64,
    duration: u32,
    line: u8,
    align: Align,
    color: [u8; 4],
    text: String,
}

enum Align {
    Left,
    Center,
    Right,
}

fn clock(raw: &str) -> Option<u32> {
    let mut parts = raw.split(':');
    let mut result = 0u32;
    for _ in 0..4 {
        result = result
            .checked_mul(60)?
            .checked_add(parts.next()?.trim().parse().ok()?)?;
    }
    parts.next().is_none().then_some(result)
}

fn parse_line(line: &str) -> Option<Cue> {
    let mut fields = line.strip_prefix('<')?.strip_suffix('>')?;
    let mut cue = Cue {
        start: 0,
        duration: 1200,
        line: 14,
        align: Align::Center,
        color: [255; 4],
        text: String::new(),
    };
    while let Some((name, rest)) = fields.trim_start_matches([',', ' ', '\t']).split_once('=') {
        let rest = rest.trim_start();
        let value;
        (value, fields) = if let Some(quoted) = rest.strip_prefix('"') {
            quoted.split_once('"')?
        } else {
            rest.split_once([',', ' ', '\t']).unwrap_or((rest, ""))
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "time" => cue.start = u64::from(clock(value)?),
            "duration" => {
                if let Some(d) = clock(value).filter(|&d| d != 0) {
                    cue.duration = d;
                }
            }
            "text" => cue.text = value.to_owned(),
            "position" => {
                if let Some((line, align)) = value.split_once(':') {
                    cue.line = line.parse().unwrap_or(14);
                    cue.align = if align.eq_ignore_ascii_case("left") {
                        Align::Left
                    } else if align.eq_ignore_ascii_case("right") {
                        Align::Right
                    } else {
                        Align::Center
                    };
                }
            }
            "color" => {
                for (ch, component) in cue.color[..3].iter_mut().zip(value.split(':')) {
                    *ch = component.parse().unwrap_or(255);
                }
            }
            _ => {}
        }
    }
    (!cue.text.is_empty()).then_some(cue)
}

fn read_section(source: &str, movie: &str) -> Vec<Cue> {
    let mut active = false;
    let mut cues = Vec::new();
    for l in source.lines().map(str::trim) {
        if let Some((head, name)) = l.split_once(char::is_whitespace)
            && head.eq_ignore_ascii_case("BeginMovie")
        {
            if active {
                break;
            }
            active = name.trim().eq_ignore_ascii_case(movie);
        } else if active {
            if l.eq_ignore_ascii_case("EndMovie") {
                break;
            }
            if let Some(cue) = parse_line(l) {
                cues.push(cue);
            }
        }
    }
    cues.sort_by_key(|c| c.start);
    cues
}

impl Track {
    pub(super) fn load(lib: &Library, name: &str, num: u32, den: u32) -> Self {
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        let Some(source) = lib.movie_subtitles() else {
            return Self::default();
        };
        Self {
            cues: read_section(source, stem),
            fps_num: num.into(),
            fps_den: den.into(),
            ..Self::default()
        }
    }

    // Cue time is in sixtieths. Carry fractional picture periods when
    // the frame rate does not divide the cue clock exactly.
    fn cue_time(&self) -> u64 {
        self.frame * 60 * self.fps_den / self.fps_num.max(1)
    }

    pub(super) fn picture(&mut self, mut post: impl FnMut(&str, u32)) {
        self.frame += 1;
        while let Some(cue) = self.cues.get(self.next) {
            if cue.start > self.cue_time() {
                break;
            }
            self.next += 1;
            post(&cue.text, cue.duration);
        }
    }

    /// Return the occupied vertical band including glyph overhang and shadow.
    pub(super) fn overlay(&self, canvas: &mut Canvas) -> Option<(i32, i32)> {
        let i = self.next.checked_sub(1)?;
        let cue = &self.cues[i];
        if self.cue_time() >= cue.start + u64::from(cue.duration) {
            return None;
        }
        let w = canvas.w as i32;
        let h = canvas.h as i32;
        let scale = (w / 640).max(1);
        let size = (16 * scale) as u32;
        let width = font::line_width(&cue.text, size).min(w - 16 * scale);
        let x = match cue.align {
            Align::Left => 8 * scale,
            Align::Center => (w - width) / 2,
            Align::Right => w - width - 8 * scale,
        };
        let y = h - (255 - 17 * i32::from(cue.line.min(14)) + 10) * scale;
        font::label(
            canvas,
            &cue.text,
            x + scale,
            y + scale,
            width,
            size,
            false,
            [0, 0, 0, 255],
        );
        font::label(canvas, &cue.text, x, y, width, size, false, cue.color);
        Some((y - 1, y + size as i32 + scale + 4))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movie_skip_hint_respects_touch_insets_and_high_subtitles() {
        let mut track = Track {
            cues: vec![parse_line(r#"<Position=0:Right, Text="Caption">"#).unwrap()],
            fps_num: 30,
            fps_den: 1,
            ..Track::default()
        };
        track.picture(|_, _| {});
        let mut c = Canvas::new();
        c.resize(640, 280);
        c.clear([255; 4]);
        let band = track.overlay(&mut c).unwrap();
        let before = c.pixels.clone();
        let safe = [20, 8, 72, 24];
        super::super::draw_skip_hint(&mut c, "Click or tap to skip", safe, Some(band));
        assert_ne!(before, c.pixels);
        for (i, (&old, &new)) in before.iter().zip(&c.pixels).enumerate() {
            if old != new {
                let x = (i / 4 % c.w) as i32;
                let y = (i / 4 / c.w) as i32;
                assert!((safe[0]..c.w as i32 - safe[2]).contains(&x));
                assert!((safe[1]..c.h as i32 - safe[3]).contains(&y));
                assert!(y >= band.1);
            }
        }
    }

    #[test]
    fn fractional_frame_period_keeps_cue_time() {
        let mut track = Track {
            fps_num: 30000,
            fps_den: 1001,
            ..Track::default()
        };
        for _ in 0..1000 {
            track.picture(|_, _| unreachable!());
        }
        assert_eq!(track.cue_time(), 2002);
    }

    #[test]
    fn local_section_keeps_commas_and_sends_each_due_line_once() {
        let raw = "BeginMovie X\r\n<Time=00:00:00:08, Text=\"中文, one\">\r\n<Time=00:00:00:08, Duration=00:00:02:10, Text=\"two\">\r\nEndMovie\r\nBeginMovie Y\n<Text=\"later\">";
        let mut track = Track {
            cues: read_section(raw, "x"),
            fps_num: 15,
            fps_den: 1,
            ..Track::default()
        };
        track.picture(|_, _| panic!("not due"));
        let mut lines = Vec::new();
        track.picture(|s, d| lines.push((s.to_owned(), d)));
        assert_eq!(lines, [("中文, one".into(), 1200), ("two".into(), 130)]);
        track.picture(|_, _| panic!("replayed"));
        assert!(read_section(raw, "missing").is_empty());
        assert!(read_section("broken", "x").is_empty());
        assert_eq!(clock("00:01:03:30"), Some(3810));
        assert!(parse_line("<Time=invalid, Text=\"ignored\">").is_none());
    }
}
