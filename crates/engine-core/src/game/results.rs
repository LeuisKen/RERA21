//! End-of-skirmish transitions. Leaving from the in-game menu and
//! acknowledging the final standings both return to the previous setup.
use super::{BattleResponse, BattleSession, Canvas, Game};
use crate::menu::results::{Results, Stage};

impl Game {
    fn return_from_skirmish(&mut self) {
        if self.direct {
            self.quit = true;
            return;
        }
        let lan = self.cfg.setup.lan_humans != 0;
        self.leave_battle();
        if lan {
            return;
        }
        if let Some(menu) = &mut self.menu {
            menu.resume_skirmish(&mut self.cfg);
        }
    }

    pub(super) fn resign_skirmish(&mut self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.lan.active() {
            if self
                .session
                .as_deref()
                .is_none_or(BattleSession::local_human_defeated)
            {
                return false;
            }
            self.lan_submit(crate::lan::Input::Resign);
            return true;
        }
        if self.cfg.campaign
            || !self
                .session
                .as_deref_mut()
                .is_some_and(BattleSession::resign_player)
        {
            return false;
        }
        self.return_from_skirmish();
        true
    }

    pub(super) fn settled_skirmish(&self) -> bool {
        !self.cfg.campaign
            && matches!(
                self.state,
                Some(BattleResponse::State {
                    winner: Some(_),
                    ..
                })
            )
    }

    /// The battle has a result, `0` for the player. Announce it and take the
    /// controls away while the last moments play out.
    pub(super) fn begin_announcement(&mut self, result: u8) {
        if self.cfg.campaign {
            self.audio.eva(if result == 0 {
                "eva_missionaccomplished"
            } else {
                "eva_missionfailed"
            });
        } else {
            self.audio.skirmish_result(result == 0);
        }
        let now = self.hud.ui_now();
        self.declared_at = Some(now);
        self.over_at = (self.mission_over() || self.settled_skirmish()).then_some(now);
        self.leave_canvas();
        self.clear_keys();
        self.nav = Default::default();
        self.input.mode = super::Mode::Normal;
        self.input.cancel();
        self.pending_order_tick = None;
        self.target_lines = super::TargetLines::default();
        self.pointer_icon = crate::cursor::Icon::Arrow;
    }

    pub(super) fn score_cue(audio: &crate::audio::Audio, stage: Stage) {
        match stage {
            Stage::Entering => audio.general("guimoveinsound"),
            Stage::Exiting => audio.general("guimoveoutsound"),
            _ => {}
        }
    }

    pub(super) fn draw_results(&mut self, c: &mut Canvas) -> bool {
        if !self.settled_skirmish() {
            return false;
        }
        if self.results.is_none() {
            // Switching music also clears the battle mixer. Let live EVA
            // announcements finish without advancing the settled simulation.
            if let Some(painted) = self.wait_for_announcer(c) {
                return painted;
            }
            let Some(rows) = self
                .session
                .as_deref()
                .and_then(BattleSession::skirmish_results)
            else {
                return false;
            };
            let elapsed = self.sync_match_time();
            self.press_origin = None;
            self.pending_order_tick = None;
            self.pointer_icon = Default::default();
            self.body_hit = None;
            self.key_pan = (0, 0);
            self.audio.screen("score");
            self.results = Some(Results::new(
                &self.lib, &self.cfg, &self.hud, elapsed, &rows,
            ));
        }
        if let Some(results) = &mut self.results {
            let stage = results.draw(c, self.hover.unwrap_or((-1, -1)), self.hud.ui_now());
            Self::score_cue(&self.audio, stage);
            if stage == Stage::Gone {
                self.return_from_skirmish();
            }
        }
        true
    }

    pub(super) fn results_key(&mut self, key: crate::commands::Chord) -> bool {
        if self.debrief_key(key.index()) {
            return true;
        }
        if let Some(results) = &mut self.results {
            if matches!(key.index(), 13 | 27) {
                results.rail.proceed();
            } else {
                results.key(key.index());
            }
            return true;
        }
        self.closing()
    }

    pub(super) fn results_pointer(&mut self, action: &str, x: i32, y: i32) -> bool {
        if self.debrief_pointer(action, x, y) {
            return true;
        }
        if let Some(results) = &mut self.results {
            self.hover = Some((x, y));
            if results.rail.pointer(action, x, y) {
                self.audio.general("guimainbuttonsound");
            }
            return true;
        }
        // A click begun before the outcome must not dismiss the new page.
        self.closing()
    }
}
