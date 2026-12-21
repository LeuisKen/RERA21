//! Song selection is separate from playback. The list can be browsed while
//! another track plays. Only a committed Play command replaces it.
use super::*;
const SONGS: Rect = (474, 389, 265, 163);
const PLAY: Rect = (361, 581, 126, 25);
const STOP: Rect = (613, 581, 126, 25);
const SHUFFLE: Rect = (361, 484, 106, 22);
const REPEAT: Rect = (361, 529, 106, 22);

pub(super) fn hint(button: Button) -> Option<&'static str> {
    Some(match button {
        Button::Back => "stt:soundoptbuttonback",
        Button::Volume(Channel::Music) => "stt:soundoptslidermusic",
        Button::Volume(Channel::Effects) => "stt:soundoptslidersound",
        Button::Volume(Channel::Voice) => "stt:soundoptslidervoice",
        Button::Track(_) => "stt:soundoptlistscore",
        Button::Listen => "stt:soundoptbuttonplay",
        Button::Stop => "stt:soundoptbuttonstop",
        Button::Shuffle => "stt:soundoptcboxshuffle",
        Button::Repeat => "stt:soundoptcboxrepeat",
        _ => return None,
    })
}

#[derive(Default)]
pub(super) struct Sound {
    settings: Settings,
    titles: Vec<String>,
    list: List,
}

impl Sound {
    pub(super) fn hit(&self, p: (i32, i32)) -> Option<Button> {
        for (channel, rect) in GAME_BARS {
            if point_in_box(p, rect) {
                return Some(Button::Volume(channel));
            }
        }
        if let Some(pick) = self.list.hit(p, self.titles.len(), SONGS) {
            return Some(Button::Track(pick));
        }
        if !self.titles.is_empty() && point_in_box(p, PLAY) {
            return Some(Button::Listen);
        }
        [
            (STOP, Button::Stop),
            (SHUFFLE, Button::Shuffle),
            (REPEAT, Button::Repeat),
        ]
        .into_iter()
        .find_map(|(rect, b)| point_in_box(p, rect).then_some(b))
    }

    pub(super) fn adjust(&mut self, channel: Channel, x: i32) -> PanelCommand {
        if let Some((_, rect)) = GAME_BARS.into_iter().find(|(which, _)| channel == *which)
            && channel.update(&mut self.settings, x, rect)
        {
            return PanelCommand::Preview(self.settings);
        }
        PanelCommand::None
    }
    pub(super) fn drag(&mut self, anchor: i32, y: i32) {
        self.list.drag(anchor, y, self.titles.len(), SONGS)
    }
    pub(super) fn scroll(&mut self, p: Pick) {
        self.list.scroll(p, self.titles.len(), SONGS)
    }
    pub(super) fn key(&mut self, key: &str, enter: bool) -> PanelCommand {
        if enter && !self.titles.is_empty() {
            return PanelCommand::Listen(self.list.index);
        }
        if let Some(n) = self.list.move_key(key, self.titles.len(), SONGS) {
            self.list.choose(n, self.titles.len(), SONGS, None);
        }
        PanelCommand::None
    }
    pub(super) fn command(&mut self, b: Button, now: Instant) -> PanelCommand {
        match b {
            Button::Track(Pick::Row(n)) => {
                if self.list.choose(n, self.titles.len(), SONGS, Some(now)) {
                    return PanelCommand::Listen(n);
                }
            }
            Button::Track(pick) => self.scroll(pick),
            Button::Listen => return PanelCommand::Listen(self.list.index),
            Button::Stop => return PanelCommand::StopMusic,
            Button::Shuffle => {
                self.settings.shuffle = !self.settings.shuffle;
                return PanelCommand::Preview(self.settings);
            }
            Button::Repeat => {
                self.settings.repeat = !self.settings.repeat;
                return PanelCommand::Preview(self.settings);
            }
            _ => {}
        }
        PanelCommand::None
    }

    pub(super) fn report(&self) -> serde_json::Value {
        serde_json::json!({"music":self.settings.music,"effects":self.settings.effects,"voice":self.settings.voice,
            "shuffle":self.settings.shuffle,"repeat":self.settings.repeat,"track":self.list.index,"tracks":self.titles.len(),"titles":self.titles})
    }

    pub(super) fn draw(&self, c: &mut Canvas, h: &Hud, g: &Graphics, hover: (i32, i32)) {
        for (channel, rect) in GAME_BARS {
            let (k, label) = channel.label();
            let caption = h.panel_text(k, label);
            let width = font::line_width(caption, 16).min(136);
            font::label(c, caption, 467 - width, rect.1 + 1, width, 16, false, INK);
            menu::dialogs::slider(
                c,
                rect,
                channel.position(self.settings),
                g.grip.as_ref(),
                g.counter.as_ref(),
            );
        }
        self.list.draw(
            c,
            SONGS,
            self.titles.len(),
            [g.up.as_ref(), g.arrow.as_ref()],
            |c, n, x, y, w| {
                font::label(c, &self.titles[n], x, y, w, 15, false, INK);
            },
        );
        for (rect, key, fallback, checked) in [
            (SHUFFLE, "gui:shuffle", "Shuffle", self.settings.shuffle),
            (REPEAT, "gui:repeat", "Repeat", self.settings.repeat),
        ] {
            g.checkbox(c, rect.0, rect.1, checked);
            font::label(
                c,
                h.panel_text(key, fallback),
                rect.0 + 25,
                rect.1 + 3,
                rect.2 - 25,
                16,
                false,
                INK,
            );
        }
        g.small_button(
            c,
            h.panel_text("gui:play", "Play"),
            PLAY,
            hover,
            !self.titles.is_empty(),
        );
        g.small_button(c, h.panel_text("gui:stop", "Stop"), STOP, hover, true);
    }
}
impl Hud {
    pub(crate) fn sound_open(&self) -> bool {
        self.menu && self.panel.page == PanelPage::Sound && self.panel.prompt.is_none()
    }
    pub(crate) fn open_sound(
        &mut self,
        settings: Settings,
        titles: &[String],
        current: Option<usize>,
    ) {
        self.panel.page = PanelPage::Sound;
        let panel = &mut self.panel.sound;
        panel.settings = settings;
        titles.clone_into(&mut panel.titles);
        panel.list = List::default();
        panel
            .list
            .choose(current.unwrap_or(0), titles.len(), SONGS, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tap(h: &mut Hud, x: i32, y: i32) -> PanelCommand {
        let mut speed = 9;
        h.panel_pointer("down", x, y, &mut speed);
        h.panel_pointer("up", x, y, &mut speed)
    }
    #[test]
    fn sound_panel_previews_independent_buses_and_commits_on_return() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Controls);
        assert_eq!(tap(&mut h, 1195, 237), PanelCommand::OpenSound);
        let mut v = Settings::default();
        h.open_sound(v, &[], None);
        let mut speed = 9;
        v.music = 0;
        assert_eq!(
            h.panel_pointer("down", 474, 284, &mut speed),
            PanelCommand::Preview(v)
        );
        v.music = 100;
        assert_eq!(
            h.panel_pointer("move", 1100, 342, &mut speed),
            PanelCommand::Preview(v)
        );
        h.panel_pointer("up", 1195, 913, &mut speed);
        assert_eq!(speed, 9);
        assert!(h.sound_open());
        v.effects = 0;
        assert_eq!(
            h.panel_pointer("down", 475, 322, &mut speed),
            PanelCommand::Preview(v)
        );
        h.panel_pointer("up", 475, 322, &mut speed);
        v.voice = 50;
        assert_eq!(
            h.panel_pointer("down", 580, 358, &mut speed),
            PanelCommand::Preview(v)
        );
        h.panel_pointer("up", 580, 358, &mut speed);
        v.shuffle = true;
        assert_eq!(tap(&mut h, 384, 497), PanelCommand::Preview(v));
        v.repeat = true;
        assert_eq!(tap(&mut h, 394, 540), PanelCommand::Preview(v));
        assert_eq!(tap(&mut h, 446, 598), PanelCommand::None);
        assert_eq!(tap(&mut h, 1195, 916), PanelCommand::Persist);
        assert_eq!(h.panel.page, PanelPage::Controls);
    }

    #[test]
    fn changing_song_selection_alone_does_not_interrupt_playback() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Controls);
        let songs = (0..15).map(|i| format!("Song {i}")).collect::<Vec<_>>();
        h.open_sound(Settings::default(), &songs, Some(2));
        assert_eq!(tap(&mut h, 412, 590), PanelCommand::Listen(2));
        assert_eq!(tap(&mut h, 530, 453), PanelCommand::None);
        assert_eq!(tap(&mut h, 412, 590), PanelCommand::Listen(3));
        assert_eq!(tap(&mut h, 639, 595), PanelCommand::StopMusic);
        h.dialog_key("End");
        assert_eq!(h.dialog_key("Enter"), Some(PanelCommand::Listen(14)));
    }
}
