//! Save browser. A row is a stable file identity, not the user-editable title.
use super::*;
use crate::game::saves::SaveInfo;
use crate::menu::dialogs::EDIT;

const SAVE: &[Rail] = &[
    Rail::row(0, "gui:save", "Save", Some(Button::Commit)),
    BACK[0],
];
const LOAD: &[Rail] = &[
    Rail::row(0, "gui:load", "Load", Some(Button::Commit)),
    BACK[0],
];
const DELETE: &[Rail] = &[
    Rail::row(0, "gui:delete", "Delete", Some(Button::Commit)),
    BACK[0],
];
pub(super) fn rail(kind: Storage) -> &'static [Rail] {
    match kind {
        Storage::Save => SAVE,
        Storage::Load => LOAD,
        Storage::Delete => DELETE,
    }
}

pub(super) fn hint(mode: Storage, button: Button) -> Option<&'static str> {
    Some(match (mode, button) {
        (Storage::Load, Button::Slot(_)) => "stt:loadlist",
        (Storage::Load, Button::Commit) => "stt:loadbuttonload",
        (Storage::Load, Button::Back) => "stt:loadbuttonback",
        (Storage::Save, Button::Edit) => "stt:msnsaveeditname",
        (Storage::Save, Button::Slot(_)) => "stt:msnsavelistmission",
        (Storage::Save, Button::Commit) => "stt:msnsavebuttonsave",
        (Storage::Save, Button::Back) => "stt:msnsavebuttonback",
        (Storage::Delete, Button::Slot(_)) => "stt:msndltlistmission",
        (Storage::Delete, Button::Commit) => "stt:msndltbuttondelete",
        (Storage::Delete, Button::Back) => "stt:msndltbuttonback",
        _ => return None,
    })
}

pub(super) enum Prompt {
    Replace,
    Delete,
    Saved,
    Error(String),
}
const OK: Rect = (725, 601, 126, 25);
const YES: Rect = (725, 568, 126, 25);

impl Prompt {
    pub(super) fn tag(&self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::Delete => "delete",
            Self::Saved => "saved",
            Self::Error(_) => "error",
        }
    }
    fn asks(&self) -> bool {
        matches!(self, Self::Replace | Self::Delete)
    }
    pub(super) fn hit(&self, xy: (i32, i32)) -> Option<Button> {
        if point_in_box(xy, OK) {
            Some(if self.asks() {
                Button::Cancel
            } else {
                Button::Confirm
            })
        } else if self.asks() && point_in_box(xy, YES) {
            Some(Button::Confirm)
        } else {
            None
        }
    }

    pub(super) fn draw(&self, c: &mut Canvas, h: &Hud, g: &Graphics, hover: (i32, i32)) {
        if matches!(self, Self::Delete)
            && let Some(bg) = &g.backdrop
        {
            c.clear([0, 0, 0, 255]);
            c.blit(bg, 240, 180);
        }
        c.labels.cover(415, 316, 451, 326, c.w as i32);
        if let Some(img) = g.popup.as_ref().and_then(|art| art.frames.first()) {
            c.blit(img, 415, 316);
        } else {
            c.rect(415, 316, 451, 326, [0, 0, 0, 255]);
            c.outline(415, 316, 451, 326, TRACK);
        }
        let text = match self {
            Self::Replace => h.panel_text("txt_confirm_save", "Overwrite the existing save?"),
            Self::Delete => h.panel_text("txt_delete_file_query", "Delete this file?"),
            Self::Saved => h.panel_text("txt_game_was_saved", "Game saved"),
            Self::Error(err) => err,
        };
        font::label_wrap(c, text, 475, 382, 334, 163, 16, INK);
        if self.asks() {
            if let Some(row) = h.panel.files.selected() {
                font::label(c, &row.name, 475, 416, 330, 16, false, INK)
            }
            g.small_button(c, h.panel_text("gui:yes", "Yes"), YES, hover, true);
            g.small_button(c, h.panel_text("gui:no", "No"), OK, hover, true);
        } else {
            g.small_button(c, h.panel_text("gui:ok", "OK"), OK, hover, true)
        }
    }
}

impl Graphics {
    pub(super) fn small_button(
        &self,
        c: &mut Canvas,
        text: &str,
        rect: Rect,
        hover: (i32, i32),
        enabled: bool,
    ) {
        let (x, y, w, _) = rect;
        let frame = usize::from(enabled && point_in_box(hover, rect));
        if let Some(img) = self
            .button
            .as_ref()
            .and_then(|art| art.frames.get(frame).or_else(|| art.frames.first()))
        {
            c.blit(img, x, y);
        }
        font::label(
            c,
            text,
            x,
            y + 5,
            w,
            15,
            true,
            if enabled { INK } else { TRACK },
        );
    }
}
impl Panel {
    pub(super) fn active(&self, rail: Rail) -> Option<Button> {
        match rail.button? {
            Button::Open(Storage::Load | Storage::Delete) if self.files.rows.is_empty() => None,
            Button::Commit if !self.files.can_run() => None,
            button => Some(button),
        }
    }

    pub(super) fn file_hit(&self, xy: (i32, i32)) -> Option<Button> {
        let f = &self.files;
        if f.mode == Storage::Save && point_in_box(xy, EDIT) {
            return Some(Button::Edit);
        }
        f.list.hit(xy, f.count(), f.mode.bounds()).map(Button::Slot)
    }

    fn commit(&mut self) -> PanelCommand {
        if !self.files.can_run() {
            return PanelCommand::None;
        }
        match self.files.mode {
            Storage::Save if self.files.selected().is_some() => self.prompt = Some(Prompt::Replace),
            Storage::Save => return PanelCommand::Save,
            Storage::Load => return PanelCommand::Load,
            Storage::Delete => self.prompt = Some(Prompt::Delete),
        }
        PanelCommand::None
    }

    pub(super) fn file_command(&mut self, action: Button, x: i32, now: Instant) -> PanelCommand {
        match action {
            Button::Open(mode) => {
                self.page = PanelPage::Files(mode);
                self.files.switch(mode);
            }
            Button::Edit => self.files.click_edit(x),
            Button::Slot(pick) => {
                if self.files.pick(pick, self.files.mode.bounds(), Some(now)) {
                    return self.commit();
                }
            }
            Button::Commit => return self.commit(),
            Button::Confirm => match self.prompt.take() {
                Some(Prompt::Replace) => return PanelCommand::Save,
                Some(Prompt::Delete) => return PanelCommand::Delete,
                Some(Prompt::Saved) => {
                    self.page = PanelPage::Options;
                    return PanelCommand::RefreshSlots;
                }
                _ => {}
            },
            Button::Cancel => return self.dismiss_prompt(),
            _ => {}
        }
        PanelCommand::None
    }
    pub(super) fn dismiss_prompt(&mut self) -> PanelCommand {
        if matches!(self.prompt.take(), Some(Prompt::Saved)) {
            self.page = PanelPage::Options;
            PanelCommand::RefreshSlots
        } else {
            PanelCommand::None
        }
    }
}

impl Hud {
    pub(crate) fn needs_slots(&self) -> bool {
        self.menu && self.panel.page == PanelPage::Options
    }
    pub(crate) fn load_slots(&mut self, rows: Vec<SaveInfo>) {
        let blank = self.panel_text("txt_empty_slot", "[Empty slot]").to_owned();
        let title = if self.panel.campaign && !self.panel.map_label.is_empty() {
            self.panel.map_label.clone()
        } else {
            self.panel_text("gui:skirmishgame", "Skirmish").to_owned()
        };
        let mode = match self.panel.page {
            PanelPage::Files(mode) => mode,
            _ => Storage::Load,
        };
        self.panel.files.open(mode, rows, &blank, &title);
    }
    pub(crate) fn saved_ok(&mut self) {
        self.panel.prompt = Some(Prompt::Saved)
    }
    pub(crate) fn deleted_ok(&mut self) {
        self.panel.page = PanelPage::Options;
    }
    pub(crate) fn panel_error(&mut self, error: String) {
        self.panel.prompt = Some(Prompt::Error(error));
        self.panel.pressed = None;
    }
    pub(crate) fn save_id(&self) -> Option<&str> {
        self.panel.files.id()
    }
    pub(crate) fn save_name(&self) -> &str {
        self.panel.files.name()
    }
    pub(crate) fn editing_save(&self) -> bool {
        self.menu
            && self.panel.prompt.is_none()
            && self.panel.page == PanelPage::Files(Storage::Save)
    }
    pub(crate) fn save_edit_area(&self) -> Option<Rect> {
        self.editing_save()
            .then(|| self.panel.layout.screen_rect(EDIT))
    }
    pub(crate) fn input_name(&mut self, value: &str) {
        if self.editing_save() {
            self.panel.files.insert(value)
        }
    }

    pub(super) fn draw_files(&self, c: &mut Canvas, g: &Graphics, mode: Storage) {
        let (k, label, y) = match mode {
            Storage::Save => ("gui:savemission", "Save Mission", 255),
            Storage::Load => ("gui:selectmission", "Select Mission", 252),
            Storage::Delete => ("gui:deletemission", "Delete Mission", 249),
        };
        let rect = mode.bounds();
        font::label(
            c,
            self.panel_text(k, label),
            rect.0,
            y,
            rect.2,
            16,
            true,
            INK,
        );
        self.panel
            .files
            .draw(c, rect, [g.up.as_ref(), g.arrow.as_ref()]);
    }

    pub(crate) fn panel_wheel(&mut self, up: bool) {
        if self.panel.prompt.is_some() {
            return;
        }
        let pick = if up { Pick::Up } else { Pick::Down };
        match self.panel.page {
            PanelPage::Diplomacy => self.panel.roster_wheel(up),
            PanelPage::Files(mode) => {
                self.panel.files.pick(pick, mode.bounds(), None);
            }
            PanelPage::Sound => {
                self.panel.sound.scroll(pick);
            }
            _ => {}
        }
    }
    pub(crate) fn dialog_key(&mut self, key: &str) -> Option<PanelCommand> {
        if !self.menu {
            return None;
        }
        let enter = matches!(key, "Enter" | "NumpadEnter");
        if self.panel.prompt.is_some() {
            return Some(if enter || key == "KeyY" {
                self.panel.file_command(Button::Confirm, 0, self.ui_now())
            } else if matches!(key, "Escape" | "KeyN") {
                self.panel.dismiss_prompt()
            } else {
                PanelCommand::None
            });
        }
        if key == "Escape" {
            return None;
        }
        match self.panel.page {
            PanelPage::Diplomacy => self.panel.roster_key(key),
            PanelPage::Files(mode) => Some(if enter {
                self.panel.commit()
            } else {
                self.panel.files.key(key, mode.bounds());
                PanelCommand::None
            }),
            PanelPage::Sound => Some(self.panel.sound.key(key, enter)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(n: u32) -> SaveInfo {
        SaveInfo {
            id: format!("{n:032x}"),
            name: format!("存档 {n}"),
            map: "test".into(),
            campaign: false,
            tick: n,
            timestamp: 1_700_000_000 + n as u64,
        }
    }
    fn tap(h: &mut Hud, x: i32, y: i32) -> PanelCommand {
        let mut speed = 6;
        h.panel_pointer("down", x, y, &mut speed);
        h.panel_pointer("up", x, y, &mut speed)
    }

    #[test]
    fn touch_save_editor_and_modal_use_the_displayed_bounds() {
        let mut h = Hud::default();
        h.set_touch_panel(Some(Default::default()));
        h.show_panel(PanelPage::Options);
        h.load_slots(Vec::new());
        tap(&mut h, 1145, 464);
        let (x, y, w, height) = h.save_edit_area().unwrap();
        let layout = h.panel.layout;
        assert_eq!(layout.point((x, y)), (EDIT.0, EDIT.1));
        assert!(point_in_box(
            layout.point((x + w - 1, y + height - 1)),
            EDIT
        ));
        assert!(!point_in_box(layout.point((x + w, y)), EDIT));
        h.saved_ok();
        assert!(h.save_edit_area().is_none());
        assert_eq!(tap(&mut h, 1145, 889), PanelCommand::None);
        assert!(h.panel.prompt.is_some());
        let (x, y, _, _) = layout.screen_rect(OK);
        tap(&mut h, x, y);
        assert!(h.panel.prompt.is_none());
    }

    #[test]
    fn empty_slots_enable_new_saves_only_and_unicode_names_keep_codepoint_boundaries() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Options);
        h.load_slots(Vec::new());
        for y in [260, 312] {
            tap(&mut h, 1195, y);
            assert_eq!(h.panel.page, PanelPage::Options)
        }
        tap(&mut h, 1195, 287);
        assert!(h.editing_save());
        assert_eq!(h.save_id(), None);
        h.dialog_key("Ctrl+KeyA");
        h.input_name("高地\n🌲 2");
        h.dialog_key("Home");
        h.dialog_key("ArrowRight");
        h.dialog_key("Delete");
        h.input_name("山");
        assert_eq!(h.save_name(), "高山🌲 2");
        h.dialog_key("Ctrl+KeyA");
        h.dialog_key("Backspace");
        assert_eq!(h.dialog_key("Enter"), Some(PanelCommand::None));
        h.input_name(&"☀".repeat(200));
        assert_eq!(h.save_name().chars().count(), 128);
        assert_eq!(h.dialog_key("Enter"), Some(PanelCommand::Save));
        h.saved_ok();
        assert!(!h.editing_save());
        assert_eq!(tap(&mut h, 1195, 238), PanelCommand::None);
        assert_eq!(tap(&mut h, 780, 610), PanelCommand::RefreshSlots);
        assert!(h.needs_slots());
    }

    #[test]
    fn overwrite_requires_confirmation_and_does_not_use_an_edited_name_as_id() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Options);
        h.load_slots(vec![entry(0), entry(1)]);
        tap(&mut h, 1195, 287);
        tap(&mut h, 551, 356);
        assert_eq!(h.save_id(), Some(entry(1).id.as_str()));
        h.dialog_key("Ctrl+KeyA");
        h.input_name("存档 0");
        assert_eq!(tap(&mut h, 1195, 238), PanelCommand::Click);
        assert!(matches!(h.panel.prompt, Some(Prompt::Replace)));
        assert_eq!(tap(&mut h, 779, 610), PanelCommand::Click);
        assert!(h.editing_save());
        assert_eq!(tap(&mut h, 1195, 238), PanelCommand::Click);
        assert_eq!(tap(&mut h, 779, 580), PanelCommand::Save);
        assert_eq!(h.save_name(), "存档 0");
        assert_eq!(h.save_id(), Some(entry(1).id.as_str()));
    }

    #[test]
    fn scrollbar_captures_vertical_motion_without_selecting_the_row_on_release() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Options);
        h.load_slots((0..40).map(entry).collect());
        tap(&mut h, 1195, 262);
        let mut speed = 6;
        h.panel_pointer("down", 749, 333, &mut speed);
        h.panel_pointer("move", 590, 730, &mut speed);
        h.panel_pointer("up", 590, 650, &mut speed);
        assert_eq!(h.save_id(), Some(entry(0).id.as_str()));
        tap(&mut h, 529, 602);
        assert_eq!(h.save_id(), Some(entry(39).id.as_str()));
        h.panel_pointer("down", 749, 583, &mut speed);
        h.panel_pointer("up", 529, 290, &mut speed);
        tap(&mut h, 529, 318);
        assert_eq!(h.save_id(), Some(entry(0).id.as_str()));
    }

    #[test]
    fn scroll_and_row_selection_use_the_same_offset_and_deletion_guards_the_clicked_slot() {
        let mut h = Hud::default();
        h.show_panel(PanelPage::Options);
        h.load_slots((0..40).map(entry).collect());
        tap(&mut h, 1195, 262);
        h.panel_wheel(false);
        tap(&mut h, 512, 319);
        assert_eq!(h.save_id(), Some(entry(1).id.as_str()));
        h.dialog_key("End");
        assert_eq!(h.save_id(), Some(entry(39).id.as_str()));
        assert_eq!(tap(&mut h, 1195, 239), PanelCommand::Load);
        h.panel_error("input missing".into());
        assert_eq!(h.dialog_key("Enter"), Some(PanelCommand::None));
        assert!(h.panel_back());
        tap(&mut h, 1195, 311);
        tap(&mut h, 529, 351);
        assert_eq!(h.save_id(), Some(entry(2).id.as_str()));
        assert_eq!(tap(&mut h, 1195, 238), PanelCommand::Click);
        h.panel_wheel(false);
        tap(&mut h, 510, 317);
        assert_eq!(h.save_id(), Some(entry(2).id.as_str()));
        assert_eq!(h.dialog_key("Escape"), Some(PanelCommand::None));
        assert!(h.panel.prompt.is_none());
        assert_eq!(tap(&mut h, 1195, 238), PanelCommand::Click);
        assert_eq!(tap(&mut h, 780, 580), PanelCommand::Delete);
        h.deleted_ok();
        assert!(h.needs_slots());
    }
}
