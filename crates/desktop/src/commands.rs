//! Battle input is bound once per profile. Button art and replays can also
//! submit a command directly without reverse-mapping it to a physical key.
use crate::library::Library;
use rera21_assets::ini::Ini;
#[cfg(not(target_arch = "wasm32"))]
use winit::keyboard::{KeyCode, ModifiersState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Team {
    Create,
    Select,
    Add,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Team(Team, u8),
    View(u8),
    SetView(u8),
    Taunt(u8),
    Tab(u8),
    Pan(Direction),
    Speed(i8),
    CenterView,
    Options,
    CenterOnRadarEvent,
    ToggleAlliance,
    PlaceBeacon,
    AllToCheer,
    DeployObject,
    Follow,
    GuardObject,
    CenterBase,
    ToggleRepair,
    ToggleSell,
    PreviousObject,
    NextObject,
    CombatantSelect,
    StopObject,
    TypeSelect,
    PageUser,
    ScatterObject,
    VeterancyNav,
    HealthNav,
    PlanningMode,
    MergeWaypoint,
    SidebarDown,
    SidebarUp,
    Delete,
    ScreenCapture,
    AttackMove,
}

macro_rules! catalog {
    ($($name:ident),*)=>{const NAMED:&[(Command,&str)]=&[$((Command::$name,stringify!($name))),*];};
}
catalog!(
    NextObject,
    HealthNav,
    VeterancyNav,
    PreviousObject,
    TypeSelect,
    CombatantSelect,
    CenterView,
    CenterBase,
    Options,
    CenterOnRadarEvent,
    ToggleAlliance,
    PlaceBeacon,
    AllToCheer,
    DeployObject,
    Follow,
    GuardObject,
    ToggleRepair,
    ToggleSell,
    StopObject,
    PageUser,
    ScatterObject,
    PlanningMode,
    MergeWaypoint,
    SidebarDown,
    SidebarUp,
    Delete,
    ScreenCapture,
    AttackMove
);

impl Command {
    pub fn button(self, ctrl: bool) -> Self {
        match self {
            Self::Team(Team::Select, slot) if ctrl => Self::Team(Team::Create, slot),
            _ => self,
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Tab(n) => {
                ["StructureTab", "DefenseTab", "InfantryTab", "UnitTab"][n as usize].to_owned()
            }
            Self::Team(op, n) => {
                let op = match op {
                    Team::Create => "TeamCreate",
                    Team::Select => "TeamSelect",
                    Team::Add => "TeamAddSelect",
                    Team::Center => "TeamCenter",
                };
                format!("{op}_{}", if n == 0 { 10 } else { n })
            }
            Self::Taunt(n) => format!("Taunt_{}", n + 1),
            Self::View(n) => format!("View{}", n + 1),
            Self::SetView(n) => format!("SetView{}", n + 1),
            _ => format!("{self:?}"),
        }
    }
    fn parse(name: &str) -> Option<Self> {
        use Command::*;
        if let Some(&(cmd, _)) = NAMED.iter().find(|(_, key)| key.eq_ignore_ascii_case(name)) {
            return Some(cmd);
        }
        if let Some(i) = ["StructureTab", "DefenseTab", "InfantryTab", "UnitTab"]
            .iter()
            .position(|&s| s.eq_ignore_ascii_case(name))
        {
            return Some(Tab(i as u8));
        }
        let end = name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let n = name[end..].parse::<u8>().ok()?.checked_sub(1)?;
        let prefix = &name[..end];
        if n < 4 && prefix.eq_ignore_ascii_case("View") {
            return Some(View(n));
        }
        if n < 4 && prefix.eq_ignore_ascii_case("SetView") {
            return Some(SetView(n));
        }
        if n < 8 && prefix.eq_ignore_ascii_case("Taunt_") {
            return Some(Taunt(n));
        }
        if n >= 10 {
            return None;
        }
        use crate::commands::Team as Op;
        [
            ("TeamSelect_", Op::Select),
            ("TeamCreate_", Op::Create),
            ("TeamAddSelect_", Op::Add),
            ("TeamCenter_", Op::Center),
        ]
        .into_iter()
        .find_map(|(s, op)| {
            prefix
                .eq_ignore_ascii_case(s)
                .then_some(Team(op, (n + 1) % 10))
        })
    }
}

/// Low eight bits are the virtual key. The profile format also stores
/// modifier bits and, on some bindings, a key-up flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chord(u16);
const SHIFT: u16 = 256;
const CTRL: u16 = 512;
const ALT: u16 = 1024;
const RELEASE: u16 = 2048;

macro_rules! codes {
    ($($name:ident=$vk:literal),* $(,)?) => {
        impl Chord {
            #[cfg(not(target_arch = "wasm32"))]
            pub fn physical(code:KeyCode, m:ModifiersState)->Option<Self>{
                let vk=match code { $(KeyCode::$name=>$vk,)* _=>return None };
                Some(Self(vk | flags(m.shift_key(),m.control_key(),m.alt_key())))
            }
            pub fn script(text:&str)->Option<Self>{
                let mut parts=text.rsplit('+');
                let mut vk=match parts.next()? { $(stringify!($name)=>$vk,)* _=>return None };
                for modifier in parts {
                    vk |= match modifier { "Ctrl"=>CTRL, "Shift"=>SHIFT, "Alt"=>ALT, _=>return None };
                }
                Some(Self(vk))
            }
        }
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn flags(shift: bool, ctrl: bool, alt: bool) -> u16 {
    (u16::from(shift) * SHIFT) | (u16::from(ctrl) * CTRL) | (u16::from(alt) * ALT)
}
impl Chord {
    pub(crate) fn zoom_reset(self) -> bool {
        self.0 == CTRL | SHIFT | 48 || self.0 == CTRL | SHIFT | 96
    }
    pub(crate) fn shifted(self) -> bool {
        self.0 & SHIFT != 0
    }
    /// These unmodified actions stay available alongside a configured binding.
    pub(crate) fn reserved(self) -> Option<Command> {
        match self.0 {
            27 => Some(Command::Options),
            32 => Some(Command::CenterOnRadarEvent),
            46 => Some(Command::Delete),
            _ => None,
        }
    }
    pub fn index(self) -> usize {
        usize::from(self.0 & 255)
    }
}
codes! {
    Backspace=8,Tab=9,Numpad5=12,Enter=13,NumpadEnter=13,Pause=19,CapsLock=20,Escape=27,
    Space=32,PageUp=33,PageDown=34,End=35,Home=36,ArrowLeft=37,ArrowUp=38,
    ArrowRight=39,ArrowDown=40,PrintScreen=44,Insert=45,Delete=46,
    Digit0=48,Digit1=49,Digit2=50,Digit3=51,Digit4=52,Digit5=53,Digit6=54,Digit7=55,Digit8=56,Digit9=57,
    KeyA=65,KeyB=66,KeyC=67,KeyD=68,KeyE=69,KeyF=70,KeyG=71,KeyH=72,KeyI=73,KeyJ=74,
    KeyK=75,KeyL=76,KeyM=77,KeyN=78,KeyO=79,KeyP=80,KeyQ=81,KeyR=82,KeyS=83,
    KeyT=84,KeyU=85,KeyV=86,KeyW=87,KeyX=88,KeyY=89,KeyZ=90,
    Numpad0=96,Numpad1=97,Numpad2=98,Numpad3=99,Numpad4=100,Numpad6=102,Numpad7=103,
    Numpad8=104,Numpad9=105,NumpadMultiply=106,NumpadAdd=107,NumpadSubtract=109,
    NumpadDecimal=110,NumpadDivide=111,
    F1=112,F2=113,F3=114,F4=115,F5=116,F6=117,F7=118,F8=119,F9=120,F10=121,
    F11=122,F12=123,F13=124,F14=125,F15=126,F16=127,F17=128,F18=129,F19=130,F20=131,
    NumLock=144,ScrollLock=145,Semicolon=186,Equal=187,NumpadEqual=187,Comma=188,
    Minus=189,Period=190,Slash=191,Backquote=192,BracketLeft=219,Backslash=220,
    BracketRight=221,Quote=222,
}

#[derive(Clone)]
pub(crate) struct Bindings {
    keys: Box<[Option<Command>]>,
}
impl Bindings {
    pub fn load(lib: &Library) -> Self {
        let mut bindings = Self::defaults(lib);
        if let Ok(path) = Self::settings_path(lib)
            && let Ok(data) = std::fs::read(path)
            && let Ok(ini) = Ini::parse(&data)
        {
            bindings.overlay(&ini);
        }
        bindings
    }
    pub(crate) fn defaults(lib: &Library) -> Self {
        let ini = lib
            .read(lib.keyboard_file())
            .ok()
            .and_then(|data| Ini::parse(&data).ok());
        Self::compile(ini.as_ref())
    }
    fn compile(ini: Option<&Ini>) -> Self {
        use Command::*;
        let mut keys = vec![None; usize::from(RELEASE) * 2].into_boxed_slice();
        let section = ini.and_then(|ini| {
            ini.sections()
                .find(|(name, _)| name.eq_ignore_ascii_case("Hotkey"))
        });
        if let Some((_, values)) = section {
            for (name, value) in values {
                let Some(cmd) = Command::parse(name) else {
                    continue;
                };
                let Ok(code) = value.trim().parse::<usize>() else {
                    continue;
                };
                if code & 255 != 0
                    && code < keys.len()
                    && Chord(code as u16)
                        .reserved()
                        .is_none_or(|owner| owner == cmd)
                    && let Some(slot) = keys.get_mut(code)
                {
                    *slot = Some(cmd);
                }
            }
        }
        // Navigation outside the configurable list. Explicit mappings win.
        for (vk, cmd) in [
            (37, Pan(Direction::Left)),
            (38, Pan(Direction::Up)),
            (39, Pan(Direction::Right)),
            (40, Pan(Direction::Down)),
            (187, Speed(1)),
            (189, Speed(-1)),
            (109, Speed(-1)),
        ] {
            if keys[vk + usize::from(RELEASE)].is_none() {
                keys[vk].get_or_insert(cmd);
            }
        }
        if section.is_none() {
            for (vk, cmd) in [
                (27, Options),
                (68, DeployObject),
                (71, GuardObject),
                (72, CenterBase),
                (83, StopObject),
                (84, TypeSelect),
                (88, ScatterObject),
                (90, PlanningMode),
                (80, CombatantSelect),
                (81, Tab(0)),
                (87, Tab(1)),
                (69, Tab(2)),
                (82, Tab(3)),
            ] {
                keys[vk] = Some(cmd);
            }
            for n in 0..10u8 {
                use crate::commands::Team as Op;
                for (modifier, op) in [
                    (0, Op::Select),
                    (CTRL, Op::Create),
                    (SHIFT, Op::Add),
                    (ALT, Op::Center),
                ] {
                    keys[usize::from(modifier + 48 + u16::from(n))] = Some(Team(op, n));
                }
            }
        }
        Self { keys }
    }

    pub fn lookup(&self, chord: Chord) -> Option<(Command, bool)> {
        if let Some(cmd) = chord.reserved() {
            return Some((cmd, false));
        }
        // Some base commands own modifiers. A binding to a modified key
        // is otherwise independent of the command on its plain key.
        let code = usize::from(chord.0);
        if code != chord.index()
            && let Some(base) = self.keys[chord.index()]
        {
            let accepts = match base {
                Command::PlanningMode => true,
                Command::TypeSelect
                | Command::CombatantSelect
                | Command::HealthNav
                | Command::VeterancyNav => chord.shifted(),
                _ => false,
            };
            if accepts {
                return Some((base, false));
            }
        }
        self.keys[code]
            .map(|cmd| (cmd, false))
            .or_else(|| self.keys[code + usize::from(RELEASE)].map(|cmd| (cmd, true)))
    }
}

#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn save_screenshot(canvas: &crate::canvas::Canvas) -> Result<(), String> {
    use std::io::{BufWriter, ErrorKind, Write};
    for n in 0..=9999 {
        let file = match std::fs::File::create_new(format!("SCRN{n:04}.pcx")) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        };
        let mut out = BufWriter::new(file);
        encode_pcx(&mut out, canvas)
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    Err("No free screenshot name".to_owned())
}
#[cfg(any(test, not(target_arch = "wasm32")))]
fn encode_pcx(w: &mut impl std::io::Write, c: &crate::canvas::Canvas) -> std::io::Result<()> {
    let mut header = [0u8; 128];
    header[..4].copy_from_slice(&[10, 5, 1, 8]);
    let width = c.w as u16;
    let height = c.h as u16;
    let pitch = width.next_multiple_of(2);
    for (at, value) in [
        (8, width - 1),
        (10, height - 1),
        (12, width),
        (14, height),
        (66, pitch),
        (68, 1),
    ] {
        header[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    header[65] = 3;
    w.write_all(&header)?;
    for row in c.pixels.chunks_exact(4 * c.w) {
        for channel in 0..3 {
            let mut start = 0;
            while start < c.w {
                let byte = row[4 * start + channel];
                let mut n = 1;
                while start + n < c.w && n < 63 && row[4 * (start + n) + channel] == byte {
                    n += 1;
                }
                if n > 1 || byte >= 192 {
                    w.write_all(&[192 | n as u8])?;
                }
                w.write_all(&[byte])?;
                start += n;
            }
            if width != pitch {
                w.write_all(&[0])?;
            }
        }
    }
    Ok(())
}

impl Chord {
    pub fn label(self) -> String {
        let mut s = String::new();
        for (mask, prefix) in [(CTRL, "Ctrl+"), (SHIFT, "Shift+"), (ALT, "Alt+")] {
            if self.0 & mask != 0 {
                s.push_str(prefix);
            }
        }
        let k = self.0 & 255;
        let key = match k {
            48..=57 | 65..=90 => char::from(k as u8).to_string(),
            112..=131 => format!("F{}", k - 111),
            96..=105 => format!("Num {}", k - 96),
            _ => match k {
                8 => "Backspace",
                9 => "Tab",
                12 => "Num 5",
                13 => "Enter",
                19 => "Pause",
                20 => "Caps Lock",
                27 => "Esc",
                32 => "Space",
                33 => "Page Up",
                34 => "Page Down",
                35 => "End",
                36 => "Home",
                37 => "Left",
                38 => "Up",
                39 => "Right",
                40 => "Down",
                44 => "Print Screen",
                45 => "Insert",
                46 => "Delete",
                106 => "Num *",
                107 => "Num +",
                109 => "Num -",
                110 => "Num .",
                111 => "Num /",
                144 => "Num Lock",
                145 => "Scroll Lock",
                186 => ";",
                187 => "=",
                188 => ",",
                189 => "-",
                190 => ".",
                191 => "/",
                192 => "`",
                219 => "[",
                220 => "\\",
                221 => "]",
                222 => "'",
                _ => return format!("{s}{k}"),
            }
            .to_owned(),
        };
        s.push_str(&key);
        s
    }
}
impl Bindings {
    fn catalog() -> impl Iterator<Item = Command> {
        NAMED
            .iter()
            .map(|&(cmd, _)| cmd)
            .chain((0..4).flat_map(|i| [Command::Tab(i), Command::View(i), Command::SetView(i)]))
            .chain((0..8).map(Command::Taunt))
            .chain(
                [Team::Create, Team::Select, Team::Add, Team::Center]
                    .into_iter()
                    .flat_map(|op| (1..=10).map(move |i| Command::Team(op, i % 10))),
            )
    }
    pub fn rows(&self) -> Vec<(Command, Option<Chord>)> {
        let mut rows: Vec<_> = Self::catalog().map(|cmd| (cmd, None)).collect();
        for (code, &bound) in self.keys.iter().enumerate() {
            if let Some(cmd) = bound
                && let Some(row) = rows.iter_mut().find(|r| r.0 == cmd)
            {
                row.1 = Some(Chord(code as u16));
            }
        }
        rows
    }
    fn overlay(&mut self, ini: &Ini) {
        if let Some((_, pairs)) = ini
            .sections()
            .find(|(name, _)| name.eq_ignore_ascii_case("Hotkey"))
        {
            for (k, v) in pairs {
                if let Some(cmd) = Command::parse(k)
                    && let Ok(code) = v.parse::<u16>()
                    && code < RELEASE * 2
                    && (code == 0 || code & 255 != 0)
                {
                    self.assign(cmd, (code != 0).then_some(Chord(code)));
                }
            }
        }
    }
    pub fn assign(&mut self, cmd: Command, chord: Option<Chord>) {
        if chord
            .and_then(Chord::reserved)
            .is_some_and(|owner| owner != cmd)
        {
            return;
        }
        for key in self.keys.iter_mut() {
            if *key == Some(cmd) {
                *key = None;
            }
        }
        if let Some(Chord(k)) = chord {
            self.keys[usize::from(k ^ RELEASE)] = None;
            self.keys[usize::from(k)] = Some(cmd);
        }
    }
    fn settings_path(lib: &Library) -> Result<std::path::PathBuf, String> {
        let dir = crate::settings::directory().ok_or("Missing settings folder")?;
        Ok(dir.join(lib.keyboard_file()))
    }
    fn diff(&self, base: &Self) -> String {
        let mut out = String::from("[Hotkey]\n");
        for ((cmd, key), (_, original)) in self.rows().into_iter().zip(base.rows()) {
            if key != original {
                out.push_str(&format!("{}={}\n", cmd.name(), key.map_or(0, |ch| ch.0)));
            }
        }
        out
    }
    pub fn persist(&self, lib: &Library) -> Result<(), String> {
        use std::io::Write;
        let path = Self::settings_path(lib)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = std::fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
        let data = self.diff(&Self::defaults(lib));
        let result = file
            .write_all(data.as_bytes())
            .and_then(|_| file.sync_all())
            .and_then(|_| std::fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bindings(data: &[u8]) -> Bindings {
        Bindings::compile(Some(&Ini::parse(data).unwrap()))
    }

    #[test]
    fn resetting_zoom_leaves_team_zero_available() {
        for key in ["Digit0", "Numpad0"] {
            assert!(!Chord::script(&format!("Ctrl+{key}")).unwrap().zoom_reset());
            assert!(
                Chord::script(&format!("Ctrl+Shift+{key}"))
                    .unwrap()
                    .zoom_reset()
            );
        }
    }

    #[test]
    fn all_menu_commands_have_unique_persistent_names() {
        let mut seen = std::collections::BTreeSet::new();
        for cmd in Bindings::catalog() {
            assert!(seen.insert(cmd.name()));
            assert_eq!(Command::parse(&cmd.name()), Some(cmd));
        }
    }

    #[test]
    fn merge_waypoint_has_no_default_but_round_trips_as_an_assigned_command() {
        let mut b = Bindings::compile(None);
        let key = Chord::script("Ctrl+KeyJ").unwrap();
        assert!(
            b.keys
                .iter()
                .all(|&entry| entry != Some(Command::MergeWaypoint))
        );
        b.assign(Command::MergeWaypoint, Some(key));
        let ini = Ini::parse(b.diff(&Bindings::compile(None)).as_bytes()).unwrap();
        let mut loaded = Bindings::compile(None);
        loaded.overlay(&ini);
        assert_eq!(loaded.lookup(key), Some((Command::MergeWaypoint, false)));
    }

    #[test]
    fn mounted_keys_respect_modifiers_tenth_team_and_release() {
        let b=bindings(b"[Hotkey]\nTeamCenter_10=1072\nHealthNav=586\nSidebarUp=2086\nOptions=27\nStopObject=0\nForceWin=599\n");
        let lookup = |name| b.lookup(Chord::script(name).unwrap());
        assert_eq!(
            lookup("Alt+Digit0"),
            Some((Command::Team(Team::Center, 0), false))
        );
        assert_eq!(lookup("Ctrl+KeyJ"), Some((Command::HealthNav, false)));
        assert_eq!(lookup("ArrowUp"), Some((Command::SidebarUp, true)));
        assert_eq!(lookup("KeyS"), None);
        assert_eq!(lookup("Ctrl+KeyW"), None);
        assert_eq!(lookup("KeyJ"), None);
        assert_eq!(lookup("Ctrl+Shift+KeyJ"), None);
    }

    #[test]
    #[ignore = "requires stock player archives in RERA21_ASSETS"]
    fn mounted_profiles_map_their_own_combinations_and_all_team_slots() {
        use crate::commands::Team as Op;
        use Command::*;
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        for (profile, capture) in [("ra2", "Ctrl+KeyC"), ("yuri", "Shift+KeyS")] {
            let lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
            let b = Bindings::defaults(&lib);
            let find = |key: &str| b.lookup(Chord::script(key).unwrap()).map(|e| e.0);
            assert_eq!(find(capture), Some(ScreenCapture));
            assert_eq!(find("Delete"), Some(Delete));
            assert_eq!(find("KeyP"), Some(CombatantSelect));
            assert_eq!(find("KeyZ"), Some(PlanningMode));
            assert_eq!(find("Ctrl+KeyW"), None);
            for n in 0..10 {
                for (prefix, op) in [
                    ("", Op::Select),
                    ("Ctrl+", Op::Create),
                    ("Alt+", Op::Center),
                    ("Shift+", Op::Add),
                ] {
                    assert_eq!(find(&format!("{prefix}Digit{n}")), Some(Team(op, n)));
                }
            }
        }
    }

    #[test]
    fn fixed_actions_survive_custom_keys_and_delete_keeps_both_bindings() {
        let mut b = bindings(b"[Hotkey]\nDelete=110\nOptions=113\nCenterOnRadarEvent=112\n");
        for key in ["Delete", "NumpadDecimal"] {
            assert_eq!(
                b.lookup(Chord::script(key).unwrap()),
                Some((Command::Delete, false))
            );
        }
        b.assign(Command::Delete, Chord::script("KeyJ"));
        assert_eq!(b.lookup(Chord::script("NumpadDecimal").unwrap()), None);
        assert_eq!(
            b.lookup(Chord::script("Delete").unwrap()),
            Some((Command::Delete, false))
        );
        b.assign(Command::Delete, Chord::script("Space"));
        assert_eq!(
            b.lookup(Chord::script("KeyJ").unwrap()),
            Some((Command::Delete, false))
        );
        assert_eq!(
            b.lookup(Chord::script("Escape").unwrap()),
            Some((Command::Options, false))
        );
        assert_eq!(
            b.lookup(Chord::script("Space").unwrap()),
            Some((Command::CenterOnRadarEvent, false))
        );
    }

    #[test]
    fn base_bindings_opt_in_to_modifiers_before_explicit_chords() {
        let b = bindings(b"[Hotkey]\nTypeSelect=84\nPlanningMode=90\nCombatantSelect=80\nStopObject=340\nTeamSelect_1=49\nTeamCreate_1=561\n");
        let find = |key| b.lookup(Chord::script(key).unwrap()).map(|entry| entry.0);
        assert_eq!(find("Shift+KeyT"), Some(Command::TypeSelect));
        assert_eq!(find("Ctrl+Shift+KeyP"), Some(Command::CombatantSelect));
        assert_eq!(find("Ctrl+KeyP"), None);
        assert_eq!(find("Alt+KeyZ"), Some(Command::PlanningMode));
        assert_eq!(find("Ctrl+Digit1"), Some(Command::Team(Team::Create, 1)));
    }

    #[test]
    fn rebinding_displaces_previous_action_and_round_trips() {
        let old = bindings(b"[Hotkey]\nDeployObject=68\nTypeSelect=84\nToggleAlliance=65\n");
        let mut new = old.clone();
        new.assign(Command::DeployObject, Chord::script("KeyT"));
        let ini = Ini::parse(new.diff(&old).as_bytes()).unwrap();
        let mut reload = old.clone();
        reload.overlay(&ini);
        assert_eq!(reload.keys, new.keys);
        assert_eq!(
            reload.lookup(Chord::script("KeyT").unwrap()),
            Some((Command::DeployObject, false))
        );
        assert_eq!(reload.lookup(Chord::script("KeyD").unwrap()), None);
        assert_eq!(
            reload.lookup(Chord::script("KeyA").unwrap()),
            Some((Command::ToggleAlliance, false))
        );
    }

    #[test]
    fn pcx_rle_preserves_odd_width_and_literal_escape() {
        let mut frame = crate::canvas::Canvas::new();
        frame.w = 3;
        frame.h = 1;
        frame.pixels = vec![7, 4, 192, 255, 7, 5, 190, 255, 7, 6, 0, 255];
        let mut bytes = vec![];
        encode_pcx(&mut bytes, &frame).unwrap();
        assert_eq!(&bytes[..4], &[10, 5, 1, 8]);
        assert_eq!(&bytes[65..68], &[3, 4, 0]);
        assert_eq!(&bytes[128..], &[195, 7, 0, 4, 5, 6, 0, 193, 192, 190, 0, 0]);
    }
}
