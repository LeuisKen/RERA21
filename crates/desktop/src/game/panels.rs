//! Keep modal input separate from selection, production and battlefield orders.
use super::Game;
use crate::commands::Chord;
use crate::hud::PanelCommand;

impl Game {
    pub(super) fn panel_chord(&mut self, chord: Chord) -> bool {
        if self.hud.menu && chord.reserved() == Some(crate::commands::Command::Options) {
            self.on_escape();
            return true;
        }
        self.hud.panel_chord(chord)
    }
    pub(super) fn panel_pointer(&mut self, action: &str, x: i32, y: i32) {
        self.press_origin = None;
        self.input.hover = (x, y);
        let mut speed = self.clock.speed();
        let rate = self.hud.panel_scroll_rate();
        let command = self.hud.panel_pointer(action, x, y, &mut speed);
        if rate != self.hud.panel_scroll_rate() {
            self.mouse_scroll.set_rate(self.hud.panel_scroll_rate());
        }
        if speed != self.clock.speed() {
            self.clock.set_local_speed(speed);
            self.cfg.speed = speed;
        }
        match command {
            PanelCommand::None => {}
            PanelCommand::Resume => self.close_battle_menu(),
            PanelCommand::Lines(value) => self.show_action_lines = value,
            PanelCommand::Leave => {
                self.close_battle_menu();
                if !self.resign_skirmish() {
                    self.hud.return_to_menu = true;
                    self.handle_return_to_menu();
                }
            }
            PanelCommand::Restart => {
                if self.cfg.campaign {
                    if let Err(err) = self.begin_battle() {
                        self.message = Some(err);
                        self.close_battle_menu();
                    }
                }
            }
            PanelCommand::OpenKeys => self.hud.load_keyboard(self.bindings.rows(), None),
            PanelCommand::Assign(command, key) => {
                let error = self.remap(command, key).err();
                self.hud.load_keyboard(self.bindings.rows(), error);
            }
            PanelCommand::Reset => {
                let error = self.reset_bindings().err();
                self.hud.load_keyboard(self.bindings.rows(), error);
            }
        }
    }
}
