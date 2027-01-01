//! Browse the active binding table. All persistence and conflict resolution stay
//! with the command dispatcher. A captured key is just a draft until Assign.
use super::*;

const GROUPS: &[(&str, &str)] = &[
    ("txt_selection", "Selection"),
    ("txt_control", "Control"),
    ("txt_team", "Team"),
    ("txt_interface", "Interface"),
];
const VISIBLE: usize = 9;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
    Dropdown,
    Group(usize),
    Row(usize),
    Up,
    Down,
    Field,
    Assign,
    Reset,
    Confirm,
    Cancel,
}
struct Row {
    command: Command,
    value: Option<Chord>,
    label: String,
    desc: String,
    group: usize,
    rank: usize,
}
#[derive(Default)]
pub(super) struct Keys {
    rows: Vec<Row>,
    group: usize,
    selected: Option<usize>,
    offset: usize,
    expanded: bool,
    capture: bool,
    preview: Option<Chord>,
    reset: bool,
    error: Option<String>,
}
impl Keys {
    fn shown(&self) -> impl Iterator<Item = (usize, &Row)> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.group == self.group)
    }
    pub(super) fn back(&mut self) -> bool {
        if self.expanded {
            self.expanded = false;
        } else if self.reset {
            self.reset = false;
        } else {
            return false;
        }
        true
    }
    pub(super) fn hit(&self, p: (i32, i32)) -> Option<Action> {
        use Action::*;
        if self.reset {
            return if point_in_box(p, (375, 593, 126, 25)) {
                Some(Confirm)
            } else if point_in_box(p, (579, 593, 126, 25)) {
                Some(Cancel)
            } else {
                None
            };
        }
        if self.expanded {
            let box_ = (333, 338, 210, 20 * GROUPS.len() as i32);
            return Some(if point_in_box(p, box_) {
                Group(((p.1 - 338) / 20) as usize)
            } else {
                Dropdown
            });
        }
        if point_in_box(p, (333, 312, 210, 27)) {
            return Some(Dropdown);
        }
        if point_in_box(p, (575, 312, 207, 182)) {
            if p.0 >= 759 && self.shown().count() > VISIBLE {
                return Some(if p.1 < 403 { Up } else { Down });
            }
            let n = ((p.1 - 312) / 19) as usize;
            return (n < VISIBLE)
                .then(|| self.shown().nth(n + self.offset))
                .flatten()
                .map(|(index, _)| Row(index));
        }
        if self.selected.is_some() {
            if point_in_box(p, (334, 578, 192, 28)) {
                return Some(Field);
            }
            if self.preview.is_some() && point_in_box(p, (576, 580, 126, 25)) {
                return Some(Assign);
            }
        }
        point_in_box(p, (576, 633, 126, 25)).then_some(Reset)
    }
    pub(super) fn action(&mut self, key: Action) -> PanelCommand {
        self.error = None;
        match key {
            Action::Dropdown => self.expanded = !self.expanded,
            Action::Group(n) => {
                self.group = n;
                self.offset = 0;
                self.expanded = false;
                self.selected = None;
                self.capture = false;
                self.preview = None;
            }
            Action::Row(n) => {
                self.selected = Some(n);
                self.capture = true;
                self.preview = None;
            }
            Action::Up => self.offset = self.offset.saturating_sub(1),
            Action::Down => {
                let max = self.shown().count().saturating_sub(VISIBLE);
                self.offset = (self.offset + 1).min(max);
            }
            Action::Field => self.capture = true,
            Action::Assign => {
                if let Some(key) = self.preview
                    && let Some(row) = self.selected.and_then(|n| self.rows.get(n))
                {
                    return PanelCommand::Assign(row.command, Some(key));
                }
            }
            Action::Reset => self.reset = true,
            Action::Cancel => self.reset = false,
            Action::Confirm => {
                self.reset = false;
                return PanelCommand::Reset;
            }
        }
        PanelCommand::None
    }
    pub(super) fn draw(&self, c: &mut Canvas, h: &Hud, g: &Graphics, hover: (i32, i32)) {
        let text = |c: &mut Canvas, s: &str, x, y, w| font::label(c, s, x, y, w, 15, false, INK);
        let button = |c: &mut Canvas, key: &str, fallback: &str, x, y, enabled| {
            let frame = usize::from(enabled && point_in_box(hover, (x, y, 126, 25)));
            if let Some(img) = g.button.as_ref().and_then(|a| a.frames.get(frame)) {
                c.blit(img, x, y);
            }
            font::label(
                c,
                h.panel_text(key, fallback),
                x,
                y + 5,
                126,
                15,
                true,
                if enabled { INK } else { TRACK },
            );
        };
        if self.reset {
            font::label(
                c,
                h.panel_text("txt_reset_hotkeys", "Reset all keyboard shortcuts?"),
                330,
                451,
                450,
                16,
                true,
                INK,
            );
            button(c, "gui:yes", "Yes", 375, 593, true);
            button(c, "gui:no", "No", 579, 593, true);
            return;
        }
        font::label(
            c,
            h.panel_text("gui:customizekeyboard", "Customize Keyboard"),
            330,
            253,
            451,
            16,
            true,
            INK,
        );
        for (key, label, x, y, w) in [
            ("gui:category", "Category", 333, 290, 204),
            ("gui:commands", "Commands", 576, 290, 205),
            ("gui:currentshortcut", "Current Shortcut", 333, 511, 210),
            ("gui:pressshortcut", "Press Shortcut", 334, 560, 205),
            ("gui:curassignedto", "Currently assigned to", 334, 615, 235),
        ] {
            text(c, h.panel_text(key, label), x, y, w)
        }
        for (x, y, w, height) in [
            (333, 312, 210, 27),
            (334, 347, 208, 147),
            (575, 312, 207, 182),
            (334, 578, 192, 28),
        ] {
            c.outline(x, y, w, height, TRACK);
        }
        let (key, label) = GROUPS[self.group];
        text(c, h.panel_text(key, label), 336, 317, 180);
        if let Some(img) = &g.arrow {
            c.blit(img, 522, 315);
        }
        text(
            c,
            h.panel_text("gui:description", "Description"),
            343,
            339,
            186,
        );
        let scrolling = self.shown().count() > VISIBLE;
        for (n, (idx, row)) in self.shown().skip(self.offset).take(VISIBLE).enumerate() {
            let y = 313 + 19 * n as i32;
            let width = if scrolling { 178 } else { 201 };
            if self.selected == Some(idx) {
                c.rect(577, y, width, 19, [112, 16, 8, 230]);
            }
            text(c, &row.label, 578, y + 1, width);
        }
        if scrolling && let Some(img) = &g.arrow {
            c.blit(img, 760, 469);
            if let Some(up) = &g.up {
                c.blit(up, 760, 315);
            }
        }
        if let Some(row) = self.selected.and_then(|i| self.rows.get(i)) {
            font::label_wrap(c, &row.desc, 340, 361, 196, 127, 15, INK);
            if let Some(v) = row.value {
                text(c, &v.label(), 578, 511, 203);
            }
        }
        if let Some(v) = self.preview {
            text(c, &v.label(), 338, 584, 184);
            if let Some(row) = self.rows.iter().find(|row| row.value == Some(v)) {
                text(c, &row.label, 334, 638, 232);
            }
        }
        button(c, "gui:assign", "Assign", 576, 580, self.preview.is_some());
        button(c, "gui:resetall", "Reset All", 576, 633, true);
        if let Some(err) = self.error.as_deref() {
            let (left, top, width, _) = h.panel.layout.body();
            font::label(c, err, left + 12, 938 - top, width - 62, 15, false, INK);
        }
        if self.expanded {
            let hgt = 20 * GROUPS.len() as i32;
            c.labels.cover(333, 338, 210, hgt, c.w as i32);
            c.rect(333, 338, 210, hgt, [0, 0, 0, 255]);
            c.outline(333, 338, 210, hgt, TRACK);
            for (n, &(k, f)) in GROUPS.iter().enumerate() {
                let y = 338 + 20 * n as i32;
                if point_in_box(hover, (333, y, 210, 20)) {
                    c.rect(334, y + 1, 208, 19, [112, 16, 8, 255]);
                }
                text(c, h.panel_text(k, f), 337, y + 2, 200)
            }
        }
    }
}

impl Hud {
    pub(crate) fn panel_chord(&mut self, chord: Chord) -> bool {
        if !self.menu || self.panel.page != PanelPage::Keyboard {
            return false;
        }
        let keys = &mut self.panel.keyboard;
        if keys.capture && !keys.expanded && !keys.reset {
            keys.preview = Some(chord);
            keys.error = None;
        }
        true
    }
    pub(crate) fn load_keyboard(
        &mut self,
        entries: Vec<(Command, Option<Chord>)>,
        error: Option<String>,
    ) {
        let mut rows: Vec<Row> = entries
            .into_iter()
            .map(|(command, key)| {
                let (group, rank, id) = row_text(command);
                let fallback = command.name();
                let (title, desc) = if id.starts_with("cmnd:") {
                    (id.to_string(), format!("{id}desc"))
                } else {
                    (id.to_string(), format!("{id}_desc"))
                };
                let (fallback, detail) = if command == Command::MergeWaypoint {
                    (
                        "合并路径点",
                        "路径点模式中将鼠标停在另一队的节点上，按键接入后续路线。",
                    )
                } else {
                    (fallback.as_str(), "")
                };
                let mut label = self.panel_text(&title, fallback).to_string();
                let mut help = self.panel_text(&desc, detail).to_string();
                if let Command::Team(_, slot) = command {
                    let slot = slot.to_string();
                    label = label.replace("%2d", &slot).replace("%d", &slot);
                    help = help.replace("%2d", &slot).replace("%d", &slot);
                }
                Row {
                    command,
                    value: key,
                    label,
                    desc: help,
                    group,
                    rank,
                }
            })
            .collect();
        rows.sort_by_key(|r| (r.group, r.rank));
        let keys = &mut self.panel.keyboard;
        let selected = keys
            .selected
            .and_then(|idx| keys.rows.get(idx))
            .map(|row| row.command);
        keys.selected = selected.and_then(|cmd| rows.iter().position(|r| r.command == cmd));
        keys.rows = rows;
        if error.is_none() {
            keys.preview = None;
        }
        keys.error = error;
    }
}

fn row_text(cmd: Command) -> (usize, usize, &'static str) {
    use Command::*;
    match cmd {
        NextObject => (0, 0, "txt_next_object"),
        HealthNav => (0, 1, "cmnd:healthnavigation"),
        VeterancyNav => (0, 2, "cmnd:vetnavigation"),
        PreviousObject => (0, 3, "txt_prev_object"),
        TypeSelect => (0, 4, "cmnd:typeselect"),
        CombatantSelect => (0, 5, "cmnd:combatantselect"),
        CenterView => (0, 6, "txt_center_view"),
        CenterBase => (0, 7, "txt_center_base"),
        DeployObject => (1, 0, "txt_deploy_object"),
        GuardObject => (1, 1, "txt_guard"),
        StopObject => (1, 2, "txt_stop_object"),
        ScatterObject => (1, 3, "txt_scatter"),
        AttackMove => (1, 4, "cmnd:attackmove"),
        PlanningMode => (1, 5, "cmnd:planningmode"),
        Delete => (1, 6, "cmnd:delete"),
        AllToCheer => (1, 7, "cmnd:allcheer"),
        Follow => (1, 8, "txt_follow"),
        MergeWaypoint => (1, 9, "cmnd:mergewaypoint"),
        Team(op, n) => (
            2,
            usize::from(n),
            match op {
                crate::commands::Team::Create => "txt_create_team",
                crate::commands::Team::Select => "txt_select_team",
                crate::commands::Team::Add => "txt_add_select_team",
                crate::commands::Team::Center => "txt_center_team",
            },
        ),
        ToggleRepair => (3, 0, "txt_repair_mode"),
        ToggleSell => (3, 1, "txt_sell_mode"),
        Options => (3, 2, "txt_options"),
        ToggleAlliance => (3, 3, "txt_alliance"),
        PlaceBeacon => (3, 4, "txt_place_beacon"),
        PageUser => (3, 5, "txt_pageuser"),
        SidebarUp => (3, 6, "txt_sidebar_up"),
        SidebarDown => (3, 7, "txt_sidebar_down"),
        Tab(i) => (
            3,
            8 + usize::from(i),
            [
                "txt_structure_tab",
                "txt_defense_tab",
                "txt_infantry_tab",
                "txt_unit_tab",
            ]
            .get(usize::from(i))
            .copied()
            .unwrap_or(""),
        ),
        _ => (3, 20, ""),
    }
}
