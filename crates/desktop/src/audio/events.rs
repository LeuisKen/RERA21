//! Turn the local player's accepted commands and filtered battle events into
//! sound requests. Nothing in this module writes back to the simulation.
use super::{
    Audio, Command, Origin, Play, TrackMode,
    catalog::{Catalog, Id, ini, tokens, value},
};
use crate::{library::Library, terrain::Terrain};
use rera21_assets::ini::Ini;
use rera21_match::battle::{
    BattleResponse, CombatVisual, CombatVisualKind, OrderFeedback, Request, UnitDto,
};
use std::collections::HashMap;

#[derive(Clone, Copy, Default)]
struct UnitSounds {
    select: Option<Id>,
    mov: Option<Id>,
    attack: Option<Id>,
    special: Option<Id>,
    harvest: Option<Id>,
    enter: Option<Id>,
    capture: Option<Id>,
    deploy: Option<Id>,
    die: Option<Id>,
    warp_out: Option<Id>,
    warp_in: Option<Id>,
    start: Option<Id>,
    on: Option<Id>,
    off: Option<Id>,
    ambient: Option<Id>,
    create: Option<Id>,
    reports: [Option<Id>; 2],
}
#[derive(Default)]
pub(super) struct Cues {
    pub general: HashMap<String, Id>,
    pub side: usize,
    units: HashMap<String, UnitSounds>,
    art: HashMap<String, Id>,
    actors: HashMap<u32, UnitSounds>,
    loops: HashMap<u32, Play>,
    charges: HashMap<u32, Option<Play>>,
    charge_tick: Option<Id>,
    last_cue: u32,
    last_pan: Option<(u32, (i32, i32))>,
}
fn get<'a, V>(m: &'a HashMap<String, V>, key: &str) -> Option<&'a V> {
    m.get(key).or_else(|| m.get(&key.to_ascii_lowercase()))
}
fn unit(units: &[UnitDto], id: u32) -> Option<&UnitDto> {
    units
        .binary_search_by_key(&id, |u| u.id)
        .ok()
        .map(|i| &units[i])
}
impl Cues {
    pub fn new(c: &Catalog, lib: &Library) -> Self {
        let mut me = Self::default();
        let art = ini(lib, lib.art_ini_names());
        for (name, props) in art.sections() {
            if let Some(id) = value(props, "Report")
                .or_else(|| value(props, "StartSound"))
                .and_then(|v| c.sound(v))
            {
                me.art.insert(name.to_ascii_lowercase(), id);
            }
        }
        me.general(c, &ini(lib, lib.rules_ini_names()));
        me
    }
    fn general(&mut self, c: &Catalog, rules: &Ini) {
        for section in ["General", "AudioVisual"] {
            for (k, v) in rules.section(section).unwrap_or_default() {
                if let Some(id) = c.sound(v).or_else(|| get(&self.art, v).copied()) {
                    self.general.insert(k.to_ascii_lowercase(), id);
                }
            }
        }
    }
    fn bind(&mut self, c: &Catalog, rules: &Ini) {
        self.general(c, rules);
        self.units.clear();
        let mut reports = HashMap::new();
        for (key, props) in rules.sections() {
            if let Some(id) =
                value(props, "Report").and_then(|v| tokens(v).find_map(|name| c.sound(name)))
            {
                reports.insert(key.to_ascii_lowercase(), id);
            }
        }
        for (name, props) in rules.sections() {
            let mut sounds = UnitSounds::default();
            let mut found = false;
            for (key, v) in props {
                if v.is_empty() {
                    continue;
                }
                let k = key.as_bytes();
                if !k.first().is_some_and(|ch| b"VvMmDdUuCcAaPpSs".contains(ch)) {
                    continue;
                }
                let dest = match key.to_ascii_lowercase().as_str() {
                    "voiceselect" => &mut sounds.select,
                    "voicemove" => &mut sounds.mov,
                    "voiceattack" => &mut sounds.attack,
                    "voicespecialattack" => &mut sounds.special,
                    "voiceenter" => &mut sounds.enter,
                    "voicecapture" => &mut sounds.capture,
                    "voicedeploy" => &mut sounds.deploy,
                    "voiceharvest" => &mut sounds.harvest,
                    "diesound" => &mut sounds.die,
                    "chronooutsound" => &mut sounds.warp_out,
                    "chronoinsound" => &mut sounds.warp_in,
                    "movesound" => &mut sounds.start,
                    "deploysound" => &mut sounds.on,
                    "undeploysound" => &mut sounds.off,
                    "ambientsound" => &mut sounds.ambient,
                    "createsound" => &mut sounds.create,
                    "primary" | "secondary" => {
                        let slot = usize::from(key.eq_ignore_ascii_case("Secondary"));
                        sounds.reports[slot] = get(&reports, v).copied();
                        found |= sounds.reports[slot].is_some();
                        continue;
                    }
                    _ => continue,
                };
                *dest = tokens(v).find_map(|sound| c.sound(sound));
                found |= dest.is_some();
            }
            if found {
                self.units.insert(name.to_ascii_lowercase(), sounds);
                self.units.insert(name.to_owned(), sounds);
            }
        }
    }
    fn sounds(&self, u: &UnitDto) -> UnitSounds {
        u.type_id
            .as_deref()
            .and_then(|k| get(&self.units, k))
            .copied()
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Receipt {
    actor: u32,
    voice: Option<Id>,
    eva: Option<&'static str>,
    click: bool,
    general: Option<&'static str>,
}
impl Audio {
    pub fn battle(&mut self, lib: &Library, rules: Option<&Ini>, side: u8, state: &BattleResponse) {
        self.send(Command::Clear);
        let c = &mut self.cues;
        c.actors.clear();
        c.loops.clear();
        c.charges.clear();
        c.last_cue = 0;
        c.last_pan = None;
        c.side = usize::from(side.min(2));
        c.general.clear();
        c.general(&self.catalog, &ini(lib, lib.rules_ini_names()));
        if let Some(rules) = rules {
            c.bind(&self.catalog, rules);
        }
        c.charge_tick = c.general.get("bombtickingsound").copied();
        if let BattleResponse::State { units, .. } = state {
            for u in units.iter() {
                let s = c.sounds(u);
                c.actors.insert(u.id, s);
            }
        }
        if self.music_enabled && !self.catalog.list.is_empty() {
            let n = if self.settings.shuffle {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .subsec_nanos() as usize
                    % self.catalog.list.len()
            } else {
                0
            };
            self.play_track(n);
        }
    }

    pub fn selection(&self, ids: &[u32]) {
        if let Some(id) = ids
            .iter()
            .rev()
            .find_map(|id| self.cues.actors.get(id)?.select)
        {
            self.send(Command::Play(Play::ui(id)));
        }
    }
    pub fn receipt(&self, r: &Request, old: Option<&BattleResponse>) -> Receipt {
        use Request::*;
        let mut result = Receipt::default();
        let Some(BattleResponse::State {
            units,
            catalog,
            queues,
            ..
        }) = old
        else {
            return result;
        };
        match r {
            Build { type_id } => {
                result.click = true;
                if !queues
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|q| q.head.type_id == *type_id && !q.paused)
                {
                    result.eva = Some(
                        if catalog.iter().any(|c| c.type_id == *type_id && c.kind != 2) {
                            "eva_training"
                        } else {
                            "eva_building"
                        },
                    );
                }
            }
            Produce { .. } => {
                result.eva = Some("eva_training");
                result.click = true;
            }
            PauseBuild { type_id } => {
                result.eva = Some(
                    if queues
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|q| q.head.type_id == *type_id && q.paused)
                    {
                        "eva_building"
                    } else {
                        "eva_onhold"
                    },
                );
            }
            Cancel {} | CancelAllBuild { .. } | CancelBuild { .. } => {
                result.eva = Some("eva_canceled")
            }
            Stop { .. } => result.general = Some("stopsound"),
            Guard { .. } => result.general = Some("guardsound"),
            Scatter { .. } => result.general = Some("scattersound"),
            Repair { .. } => result.eva = Some("eva_repairing"),
            Sell { .. } | SellWall { .. } => {
                result.eva = Some("eva_structuresold");
                result.general = Some("sellsound");
            }
            _ => {
                let actor = match r {
                    Move { ids, .. }
                    | Gather { ids, .. }
                    | Attack { ids, .. }
                    | ForceAttack { ids, .. }
                    | AttackMove { ids, .. }
                    | AttackGround { ids, .. }
                    | AttackTerrain { ids, .. }
                    | Board { ids, .. }
                    | Garrison { ids, .. }
                    | GroupTarget { ids, .. }
                    | EnterFacility { ids, .. }
                    | Dock { ids, .. }
                    | DeploySelected { ids, .. }
                    | RepairTarget { ids, .. }
                    | DisarmCharge { ids, .. } => ids.first().copied(),
                    Deploy { id }
                    | Unload { id }
                    | Capture { id, .. }
                    | PlantCharge { id, .. }
                    | EngineerRepair { id, .. }
                    | Demolish { id, .. }
                    | Infiltrate { id, .. } => Some(*id),
                    _ => None,
                };
                let Some(actor) = actor else {
                    return result;
                };
                let Some(u) = unit(units, actor).filter(|u| u.side == 0 && u.hp > 0) else {
                    return result;
                };
                let s = self
                    .cues
                    .actors
                    .get(&actor)
                    .copied()
                    .unwrap_or_else(|| self.cues.sounds(u));
                result.actor = actor;
                result.voice = match r {
                    Attack { .. }
                    | ForceAttack { .. }
                    | AttackGround { .. }
                    | AttackTerrain { .. } => s.attack.or(s.mov),
                    PlantCharge { .. } | Demolish { .. } => s.special.or(s.attack),
                    Gather { .. } => s.harvest.or(s.mov),
                    Capture { .. } | EngineerRepair { .. } | Infiltrate { .. } => {
                        s.capture.or(s.special).or(s.mov)
                    }
                    Deploy { .. } | DeploySelected { .. } | Unload { .. } => s.deploy,
                    Board { .. } | Garrison { .. } | EnterFacility { .. } | Dock { .. } => {
                        s.enter.or(s.mov)
                    }
                    _ => s.mov,
                };
            }
        }
        result
    }
    pub fn accepted(&self, r: Receipt, feedback: &[rera21_match::battle::FeedbackPulse]) {
        if let Some(key) = r.general {
            self.general(key);
        }
        if r.click {
            self.general("guibuildsound");
        }
        if let Some(key) = r.eva {
            self.eva(key);
        }
        let mut voice = r.voice;
        if let Some(f) = feedback.first()
            && let Some(s) = self.cues.actors.get(&f.unit)
        {
            voice = match f.kind {
                OrderFeedback::SpecialAttack => s.special.or(s.attack),
                OrderFeedback::Capture => s.capture.or(voice),
                OrderFeedback::Enter => s.enter.or(voice),
                OrderFeedback::Attack => s.attack,
                _ => voice,
            }
            .or(voice);
        }
        if let Some(id) = voice {
            self.send(Command::Play(Play {
                id,
                origin: Origin::Actor(r.actor),
                gain: 1.,
                pan: 0,
            }));
        }
    }
    fn spatial(
        &self,
        id: Id,
        origin: Origin,
        cell: (i32, i32),
        land: &Terrain,
        cam: (i32, i32),
    ) -> Option<Play> {
        let s = &self.catalog.specs[id];
        let (x, y) = land.world(cell.0, cell.1);
        let dx = x - cam.0;
        let dy = y - cam.1;
        let outside_x = (dx.abs() - 556).max(0) as f32 / 30.;
        let outside_y = (dy.abs() - 480).max(0) as f32 / 15.;
        let outside = (0.5 * (outside_x * outside_x + outside_y * outside_y)).sqrt();
        let gain = if s.local {
            1.
        } else {
            (1. - outside / s.range).max(if s.global { s.min } else { 0. })
        };
        if gain <= 0. {
            return None;
        }
        let pan = if s.local {
            0
        } else {
            // Pan uses the entire tactical viewport, with signed floor for
            // left-of-centre positions.
            viewport_pan(dx)
        };
        Some(Play {
            id,
            origin,
            gain,
            pan,
        })
    }
    fn at(&self, id: Option<Id>, origin: Origin, x: i32, y: i32, land: &Terrain, cam: (i32, i32)) {
        if let Some(p) = id.and_then(|id| self.spatial(id, origin, (x, y), land, cam)) {
            self.send(Command::Play(p));
        }
    }
    pub fn radar_change(&self, online: bool) {
        self.general(if online { "radaron" } else { "radaroff" });
    }
    pub fn bridge_repaired(
        &self,
        (x, y): (i32, i32),
        announce: bool,
        land: &Terrain,
        cam: (i32, i32),
    ) {
        if announce {
            self.eva("eva_bridgerepaired");
        }
        // An independent world effect. It can be global, spatial or absent
        // according to the selected rules and sound catalog.
        let id = self.cues.general.get("repairbridgesound").copied();
        self.at(id, Origin::Cell(x, y), x, y, land, cam);
    }
    pub fn loss(&mut self, event: CombatVisual, ty: Option<&str>, land: &Terrain, cam: (i32, i32)) {
        match event.kind {
            CombatVisualKind::BridgeBlast => {
                let cue = ty.and_then(|key| get(&self.cues.art, key)).copied();
                self.at(cue, Origin::Cell(event.x, event.y), event.x, event.y, land, cam);
                return;
            }
            CombatVisualKind::ChronoSparkle(_) => return,
            CombatVisualKind::WarpOut(_) | CombatVisualKind::WarpArrival { .. }
            | CombatVisualKind::ChronoBlast { .. } | CombatVisualKind::WarpAway => {
                let actor = self.cues.actors.get(&event.target);
                let (cue, key) = match event.kind {
                    CombatVisualKind::WarpOut(_) => (actor.and_then(|s| s.warp_out), "chronooutsound"),
                    CombatVisualKind::WarpArrival { .. } => (actor.and_then(|s| s.warp_in), "chronoinsound"),
                    CombatVisualKind::ChronoBlast { destination: true } => (None, "chronoblastdest"),
                    CombatVisualKind::ChronoBlast { destination: false } => (None, "chronoblast"),
                    _ => (None, "warpaway"),
                };
                self.at(cue.or_else(|| self.cues.general.get(key).copied()),
                    Origin::Actor(event.target), event.x, event.y, land, cam);
                return;
            }
            _ => {}
        }
        let kind = ty
            .and_then(|key| get(&self.cues.units, key))
            .copied()
            .or_else(|| self.cues.actors.get(&event.target).copied());
        let effect = ty.and_then(|key| get(&self.cues.art, key)).copied();
        let fallback = match event.kind {
            CombatVisualKind::BuildingDeath => self.cues.general.get("buildingdiesound").copied(),
            _ => None,
        };
        self.at(
            effect.or_else(|| kind?.die).or(fallback),
            Origin::Actor(event.target),
            event.x,
            event.y,
            land,
            cam,
        );
        if !matches!(event.kind, CombatVisualKind::ChargeBlast) && event.side == 0 {
            self.eva("eva_unitlost");
        }
    }
    pub fn updates(
        &mut self,
        state: &BattleResponse,
        old: Option<&BattleResponse>,
        land: &Terrain,
        cam: (i32, i32),
    ) {
        let BattleResponse::State {
            units,
            shots,
            impacts,
            mission,
            power,
            cargo,
            queues,
            deployed,
            credits,
            winner,
            ..
        } = state
        else {
            return;
        };
        if let Some(m) = mission {
            for cue in &m.cues {
                if cue.seq <= self.cues.last_cue {
                    continue;
                }
                self.cues.last_cue = cue.seq;
                let pos = cue.x.zip(cue.y);
                match cue.kind {
                    19 | 98 | 99 => {
                        if let Some(id) = self.catalog.sound(&cue.value) {
                            if let Some((x, y)) = pos {
                                if self.catalog.specs[id].shroud
                                    || crate::scene::cell_explored(state, x, y)
                                {
                                    self.at(Some(id), Origin::Cell(x, y), x, y, land, cam);
                                }
                            } else {
                                self.send(Command::Play(Play::ui(id)));
                            }
                        }
                    }
                    116 => {
                        if let Some((x, y)) = pos {
                            self.send(Command::StopAt(Origin::Cell(x, y)));
                        }
                    }
                    21 => self.eva(&cue.value.to_ascii_lowercase()),
                    20 => {
                        if let Some(&i) = self.catalog.tracks.get(&cue.value.to_ascii_lowercase()) {
                            self.send(Command::Music(TrackMode::Screen(i)));
                        }
                    }
                    _ => {}
                }
            }
        }
        let Some(BattleResponse::State {
            units: past,
            power: prior,
            cargo: riders,
            queues: previous,
            deployed: before,
            credits: money,
            winner: last,
            ..
        }) = old
        else {
            return;
        };
        for row in cargo.as_deref().unwrap_or_default() {
            if !row.passengers.is_empty()
                && unit(units, row.carrier).is_some_and(|u| u.kind == 2 && u.side == 0)
                && !riders
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|r| r.carrier == row.carrier && !r.passengers.is_empty())
            {
                self.general("buildinggarrisonedsound");
            }
        }
        if winner != last
            && let Some(side) = winner
        {
            self.eva(if *side == 0 {
                "eva_youarevictorious"
            } else {
                "eva_youhavelost"
            });
        }
        if power.output < power.drain && prior.output >= prior.drain {
            self.eva("eva_lowpower");
        }
        if *credits == 0 && *money > 0 && queues.is_some() {
            self.eva("eva_insufficientfunds");
        }
        for q in queues.as_deref().unwrap_or_default() {
            if q.head.ready
                && !previous
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(|old| old.tab == q.tab && old.head.ready)
            {
                self.eva("eva_constructioncomplete");
            }
        }
        let mut prev = past.iter().peekable();
        for u in units.iter() {
            while let Some(p) = prev.next_if(|p| p.id < u.id) {
                self.cues.actors.remove(&p.id);
            }
            let old = prev.next_if(|p| p.id == u.id);
            let changed = old.is_none_or(|p| p.type_id != u.type_id);
            if changed {
                let sounds = self.cues.sounds(u);
                self.cues.actors.insert(u.id, sounds);
                if old.is_none() {
                    self.at(sounds.create, Origin::Actor(u.id), u.x, u.y, land, cam);
                    if u.side == 0
                        && u.kind != 2
                        && previous
                            .as_deref()
                            .unwrap_or_default()
                            .iter()
                            .any(|q| Some(&q.head.type_id) == u.type_id.as_ref())
                    {
                        self.eva("eva_unitready");
                    }
                }
            }
            if let Some(p) = old {
                if p.stride == 0 && u.stride > 0 {
                    self.at(
                        self.cues.actors.get(&u.id).and_then(|s| s.start),
                        Origin::Actor(u.id),
                        p.x,
                        p.y,
                        land,
                        cam,
                    );
                }
                if u.side == 0 && p.side != 0 && u.kind == 2 {
                    self.eva("eva_buildingcaptured");
                }
                if u.side == 0 && u.kind == 2 && p.hp > u.hp {
                    self.eva("eva_ourbaseisunderattack");
                }
            }
        }
        for p in prev {
            self.cues.actors.remove(&p.id);
        }
        if deployed != before {
            for (now, old, on) in [(deployed, before, true), (before, deployed, false)] {
                for &id in now.as_deref().unwrap_or_default() {
                    if old.as_deref().unwrap_or_default().contains(&id) {
                        continue;
                    }
                    if let Some(u) = unit(units, id)
                        && let Some(s) = self.cues.actors.get(&id)
                    {
                        self.at(
                            if on { s.on } else { s.off },
                            Origin::Actor(id),
                            u.x,
                            u.y,
                            land,
                            cam,
                        );
                    }
                }
            }
        }
        for shot in shots.iter() {
            let report = self
                .cues
                .actors
                .get(&shot.from)
                .and_then(|s| s.reports[usize::from(shot.slot.min(1))]);
            self.at(report, Origin::Actor(shot.from), shot.x, shot.y, land, cam);
        }
        if let Some(impacts) = impacts {
            for hit in impacts.iter() {
                let id = get(&self.cues.art, &hit.anim).copied();
                self.at(id, Origin::Cell(hit.tx, hit.ty), hit.tx, hit.ty, land, cam);
            }
        }
    }
    pub fn charges(
        &mut self,
        session: &rera21_match::battle::BattleSession,
        land: &Terrain,
        cam: (i32, i32),
    ) {
        let Some(sound) = self.cues.charge_tick else {
            return;
        };
        let mut charges = std::mem::take(&mut self.cues.charges);
        charges.retain(|&id, active| {
            if session.charge_ticks(id).is_some() {
                return true;
            }
            if active.is_some() {
                self.send(Command::StopAt(Origin::Charge(id)));
            }
            false
        });
        for (id, x, y) in session.visible_charges() {
            let origin = Origin::Charge(id);
            let play = self.spatial(sound, origin, (x, y), land, cam);
            let prev = charges.insert(id, play);
            if prev.is_none()
                && let Some(attach) = self.cues.general.get("bombattachsound")
            {
                self.at(Some(*attach), origin, x, y, land, cam);
            }
            match (prev.flatten(), play) {
                (None, Some(p)) => self.send(Command::Play(p)),
                (Some(_), None) => self.send(Command::StopAt(origin)),
                (Some(a), Some(b)) if a.pan != b.pan || a.gain != b.gain => {
                    self.send(Command::Position(b))
                }
                _ => {}
            }
        }
        self.cues.charges = charges;
    }

    pub fn ambient(&mut self, state: &BattleResponse, land: &Terrain, cam: (i32, i32)) {
        let BattleResponse::State { tick, units, .. } = state else {
            return;
        };
        if self.cues.last_pan == Some((*tick, cam)) {
            return;
        }
        self.cues.last_pan = Some((*tick, cam));
        let mut loops = std::mem::take(&mut self.cues.loops);
        loops.retain(|&id, p| {
            if !unit(units, id).is_some_and(|u| {
                u.hp > 0
                    && self
                        .cues
                        .actors
                        .get(&id)
                        .is_some_and(|s| s.ambient == Some(p.id))
            }) {
                self.send(Command::StopAt(p.origin));
                return false;
            }
            true
        });
        for u in units.iter().filter(|u| u.hp > 0) {
            let Some(id) = self.cues.actors.get(&u.id).and_then(|s| s.ambient) else {
                continue;
            };
            let origin = Origin::Ambient(u.id);
            match self.spatial(id, origin, (u.x, u.y), land, cam) {
                None => {
                    if loops.remove(&u.id).is_some() {
                        self.send(Command::StopAt(origin));
                    }
                }
                Some(p) => match loops.insert(u.id, p) {
                    None => self.send(Command::Play(p)),
                    Some(last) if p.pan != last.pan || p.gain != last.gain => {
                        self.send(Command::Position(p))
                    }
                    _ => {}
                },
            }
        }
        self.cues.loops = loops;
    }
}

fn viewport_pan(dx: i32) -> i32 {
    (dx.saturating_mul(100))
        .div_euclid(crate::scene::VIEW_W)
        .clamp(-100, 100)
}
#[test]
fn pan_uses_source_cell_and_full_field_width() {
    assert_eq!([-60, -30, 0, 30, 60].map(viewport_pan), [-6, -3, 0, 2, 5]);
}
