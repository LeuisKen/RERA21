//! The UI may submit intentions, but only a sealed turn mutates the world.
//! Apply local feedback once when its order returns in the canonical stream.
use super::{Game, Request, Setup};
use crate::lan::{Action, Input};

impl Game {
    pub(super) fn lan_action(&mut self, action: Action) {
        let Some(menu) = self.menu.as_ref() else {
            return;
        };
        let cap = menu.lan_capacity();
        if let Err(reason) = self
            .lan
            .action(action, &self.cfg, cap, self.lib.local_player_name())
        {
            if self.lan.view.room.is_none() {
                self.lan.fail(reason)
            } else {
                self.lan.status(reason.clone());
                self.show_load_error(reason)
            }
        }
        self.lan_frame();
    }
    pub(super) fn lan_failed(&mut self, reason: String) {
        let was_active = self.lan.active();
        self.lan.fail(reason.clone());
        if was_active {
            if let Some(startup) = self.startup.take() {
                startup.abort_into(&mut self.lib)
            }
            self.leave_battle();
            self.show_load_error(reason);
        }
    }
    fn lan_poll(&mut self) -> Result<(), String> {
        self.lan.poll()?;
        if self.lan.needs_stamp() {
            // Go and host loss can arrive in the same poll, before delivery.
            let stamp = if let Some(startup) = &self.startup {
                startup.opening()?.1
            } else {
                self.session
                    .as_deref()
                    .and_then(super::BattleSession::sync_stamp)
                    .ok_or("Missing battle during transfer")?
            };
            self.lan.recovered(stamp)?;
        }
        Ok(())
    }
    pub(super) fn lan_frame(&mut self) {
        if self.settled_skirmish() {
            return;
        }
        if let Err(reason) = self.lan_poll() {
            self.lan_failed(reason)
        }
        if std::mem::take(&mut self.lan.dirty)
            && let Some(menu) = self.menu.as_mut()
        {
            menu.update_lan(self.lan.view.clone(), &mut self.cfg);
        }
        if let Some(seed) = self.lan.take_start()
            && let Some(menu) = self.menu.as_mut()
        {
            let Some(room) = self.lan.view.room.as_ref() else {
                return;
            };
            self.lobby_before_load = menu.take_solo_config().map(Box::new);
            self.cfg.map.clone_from(&room.map);
            self.cfg.setup = room.setup.clone();
            self.cfg.campaign = false;
            self.cfg.speed = room.speed;
            self.cfg.setup.lan_local = room.local;
            self.cfg.setup.lan_names = vec![String::new(); room.setup.rows.len()];
            for p in &room.players {
                self.cfg.setup.lan_names[p.row].clone_from(&p.name)
            }
            self.cfg.setup.seed = Some(seed);
            self.queue_menu_load();
        }
    }
    /// Keep ownership of the staged battle until every player has checked in.
    pub(super) fn lan_ready(&mut self) -> Result<bool, String> {
        if !self.lan.local_loaded() {
            let (hash, stamp) = self
                .startup
                .as_ref()
                .ok_or("Missing LAN startup")?
                .opening()?;
            self.lan.loaded(hash, stamp)?;
        }
        Ok(self.lan.playing())
    }
    pub(super) fn lan_submit(&mut self, command: Input) {
        if let Err(reason) = self.lan.submit(&command) {
            self.message = Some(reason)
        }
    }
    pub(super) fn lan_steps(&mut self, steps: u32) {
        if let Err(e) = self.lan_advance(steps) {
            self.lan_failed(e)
        }
    }
    fn lan_advance(&mut self, steps: u32) -> Result<(), String> {
        self.lan_poll()?;
        for _ in 0..steps {
            if self.settled_skirmish() {
                break;
            }
            let Some(turn) = self.lan.turn()? else { break };
            for (row, input) in turn {
                let side = Setup::side_for_row(row);
                let local = row == self.lan.local();
                let session = self.session.as_mut().ok_or("Missing LAN session")?;
                match input {
                    Input::Order(order) if local => self.apply_order(order, None),
                    Input::Order(order) => {
                        let result = session.dispatch_human(side, order);
                        session.recycle_response(result);
                    }
                    Input::Plan(steps) => {
                        session.commit_human_plan(side, steps);
                    }
                    Input::Resign => {
                        session.resign_human(side);
                    }
                    Input::Drop => {
                        session.drop_player(side);
                    }
                    Input::Cheer => {
                        session.cheer_human(side);
                        if local {
                            self.audio.general("cheersound")
                        }
                    }
                }
            }
            let mut selected = std::mem::take(&mut self.step_selection);
            selected.clone_from(&self.input.selected);
            self.apply_order(Request::Step { ticks: 1, selected }, None);
            let stamp = if self.lan.checkpoint() {
                self.session
                    .as_deref()
                    .and_then(super::BattleSession::sync_stamp)
                    .ok_or("Missing LAN state")?
            } else {
                0
            };
            self.lan.finish(stamp)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests;
