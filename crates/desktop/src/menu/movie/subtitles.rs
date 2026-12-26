//! Timed text is indexed by the decoded picture, independently of game time.
use crate::canvas::Canvas;
use crate::library::{Library, ProfileId};
use crate::menu::font;

#[derive(Default)]
pub(super) struct Track {
    cues: Vec<Cue>,
    next: usize,
    frame: u64,
    units_per_frame: u64,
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

fn read_section(bytes: &[u8], movie: &str) -> Vec<Cue> {
    let Some(data) = bytes.strip_prefix(&[255, 254]) else {
        return vec![];
    };
    let source: String = char::decode_utf16(
        data.as_chunks()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit)),
    )
    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect();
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
        let files: &[&str] = match lib.profile() {
            ProfileId::Ra2 => &["subtitle.txt", "subtitlemd.txt"],
            ProfileId::Yuri => &["subtitlemd.txt"],
        };
        let Some(units) = num.checked_div(den).and_then(|fps| 60u32.checked_div(fps)) else {
            return Self::default();
        };
        for file in files {
            if let Ok(bytes) = lib.read(file) {
                let cues = read_section(&bytes, stem);
                if !cues.is_empty() {
                    return Self {
                        cues,
                        units_per_frame: units.into(),
                        ..Self::default()
                    };
                }
            }
        }
        Self::default()
    }

    pub(super) fn picture(&mut self, mut post: impl FnMut(&str, u32)) {
        self.frame += 1;
        while let Some(cue) = self.cues.get(self.next) {
            if cue.start > self.frame * self.units_per_frame {
                break;
            }
            self.next += 1;
            post(&cue.text, cue.duration);
        }
    }

    pub(super) fn overlay(&self, canvas: &mut Canvas) {
        let Some(i) = self.next.checked_sub(1) else {
            return;
        };
        let cue = &self.cues[i];
        if self.frame * self.units_per_frame >= cue.start + u64::from(cue.duration) {
            return;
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_section_keeps_commas_and_sends_each_due_line_once() {
        let raw = "\u{feff}BeginMovie X\r\n<Time=00:00:00:08, Text=\"中文, one\">\r\n<Time=00:00:00:08, Duration=00:00:02:10, Text=\"two\">\r\nEndMovie\r\nBeginMovie Y\n<Text=\"later\">";
        let bytes: Vec<_> = raw.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut track = Track {
            cues: read_section(&bytes, "x"),
            units_per_frame: 4,
            ..Track::default()
        };
        track.picture(|_, _| panic!("not due"));
        let mut lines = Vec::new();
        track.picture(|s, d| lines.push((s.to_owned(), d)));
        assert_eq!(lines, [("中文, one".into(), 1200), ("two".into(), 130)]);
        track.picture(|_, _| panic!("replayed"));
        assert!(read_section(&bytes, "missing").is_empty());
        assert!(read_section(b"broken", "x").is_empty());
        assert_eq!(clock("00:01:03:30"), Some(3810));
        assert!(parse_line("<Time=invalid, Text=\"ignored\">").is_none());
    }
}
