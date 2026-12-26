//! Body animation for visible infantry fire. Only completed simulation steps
//! start playback. Rendering and picking sample the same frame without advancing it.
use super::{
    Art, Image, InfantrySeqs, InfantryStance, Ini, KIND_INFANTRY, Library, Seq, SpritePose,
    TypeKind, UnitAction, clamp_seq, flag_yes, parse_seq_facing, sequence_frame, shp_facing_to_map,
};
use rera21_match::battle::{ShotDto, UnitDto};
use std::{collections::HashMap, fmt::Write as _, rc::Rc};

const TICKS_PER_FRAME: u32 = 2;
const TREAD_TICKS: u32 = 3;
const SHOVEL_TICKS: u32 = 6;

#[derive(Debug, Copy, Clone)]
struct Strip {
    seq: Seq,
    locked: Option<u8>,
}

impl Strip {
    fn stage(self, facing: u8, stage: u16) -> Option<usize> {
        let frame = usize::from(stage);
        let seq = self.seq;
        let face = self.locked.map(shp_facing_to_map).unwrap_or(facing);
        (frame < seq.frames)
            .then(|| sequence_frame(seq.start, seq.frames, seq.facing_mult, face, frame, 0))
    }
}

#[derive(Debug, Default)]
pub(super) struct Sheet {
    tid: String,
    standing: Option<Strip>,
    cheer: Option<Strip>,
    shovel: Option<Strip>,
    carry: Option<Strip>,
    secondary: Option<Strip>,
    prone: Option<Strip>,
    secondary_prone: Option<Strip>,
    down: Option<Strip>,
    lying: Option<Strip>,
    crawl: Option<Strip>,
    up: Option<Strip>,
    braced: Option<Strip>,
    wet: Option<Strip>,
    tread: Option<Strip>,
    swim: Option<Strip>,
    wet_idle: [Option<Strip>; 2],
    airborne: Option<Strip>,
    jumpjet: bool,
    fly: Option<Strip>,
    hover: Option<Strip>,
    lead: u32,
    secondary_lead: Option<u32>,
    transitions: [u32; 2],
}

impl Sheet {
    pub(super) fn read(
        rules: &Ini,
        art: &Ini,
        tid: &str,
        image: &str,
        body_count: usize,
        seqs: InfantrySeqs,
    ) -> Self {
        let Some(section) = art.get(image, "Sequence").map(str::trim) else {
            return Self::default();
        };
        let read = |key| {
            let (seq, locked) = parse_seq_facing(art.get(section, key)?);
            if seq.start >= body_count {
                return None;
            }
            let seq = clamp_seq(seq, body_count);
            (seq.frames > 0).then_some(Strip { seq, locked })
        };
        // The scalar on the image is the delay before release. The identically
        // named entry on its Sequence section is a directional strip of body frames.
        let delay = |key| {
            rules
                .get(tid, key)
                .or_else(|| art.get(image, key))?
                .trim()
                .parse::<u32>()
                .ok()
        };
        Self {
            tid: tid.to_owned(),
            standing: read("FireUp"),
            cheer: read("Cheer"),
            shovel: read("Shovel"),
            carry: read("Carry"),
            secondary: read("SecondaryFire"),
            prone: read("FireProne"),
            secondary_prone: read("SecondaryProne"),
            down: read("Down"),
            lying: read("Prone"),
            crawl: read("Crawl"),
            up: read("Up"),
            braced: read("DeployedFire").or_else(|| read("DeployFire")),
            wet: read("WetAttack"),
            tread: read("Tread"),
            swim: read("Swim"),
            wet_idle: [read("WetIdle1"), read("WetIdle2")],
            airborne: read("FireFly"),
            jumpjet: flag_yes(rules.get(tid, "JumpJet"))
                || rules
                    .get(tid, "Locomotor")
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("Jumpjet")),
            fly: read("Fly"),
            hover: read("Hover"),
            lead: delay("FireUp").unwrap_or_default(),
            secondary_lead: delay("SecondaryFire"),
            transitions: [seqs.undeploy.frames as u32, seqs.deploy.frames as u32],
        }
    }

    /// The firing action starts on the ground as well as in flight. Its
    /// stage advances once per simulation tick and never wraps to frame zero.
    fn fire_fly_frame(&self, facing: u8, stage: u16) -> Option<usize> {
        self.airborne?.stage(facing, stage)
    }

    pub(super) fn flight_frame(&self, facing: u8, moving: bool, frame: u32) -> Option<usize> {
        let strip = if moving {
            self.fly.or(self.hover)
        } else {
            self.hover.or(self.fly)
        }?;
        let face = strip.locked.map(shp_facing_to_map).unwrap_or(facing);
        let seq = strip.seq;
        Some(sequence_frame(
            seq.start,
            seq.frames,
            seq.facing_mult,
            face,
            frame as usize,
            0,
        ))
    }

    fn water_frame(
        &self,
        facing: u8,
        walk: u32,
        sentry: Option<(u8, u32)>,
        still: u32,
    ) -> Option<usize> {
        let sample = |strip: Strip, frame: usize| {
            let s = strip.seq;
            let face = strip.locked.map(shp_facing_to_map).unwrap_or(facing);
            sequence_frame(s.start, s.frames, s.facing_mult, face, frame, 0)
        };
        if walk > 0 {
            return Some(sample(self.swim.or(self.tread)?, (walk - 1) as usize));
        }
        if let Some((slot @ 1..=2, age)) = sentry
            && let Some(idle) = self.wet_idle[usize::from(slot - 1)]
        {
            let stage = (age / super::SENTRY_STAGE_TICKS) as usize;
            if stage < idle.seq.frames {
                return Some(sample(idle, stage));
            }
        }
        Some(sample(self.tread?, (still / TREAD_TICKS) as usize))
    }

    fn posture_frame(&self, facing: u8, walk: u32, (prone, age): (bool, u32)) -> Option<usize> {
        let sample = |strip: Strip, stage| {
            let seq = strip.seq;
            let face = strip.locked.map(shp_facing_to_map).unwrap_or(facing);
            sequence_frame(seq.start, seq.frames, seq.facing_mult, face, stage, 0)
        };
        let transition = if prone { self.down } else { self.up };
        if let Some(transition) = transition
            && (age as usize) < transition.seq.frames
        {
            return Some(sample(transition, age as usize));
        }
        if !prone {
            return None;
        }
        let elapsed = age.saturating_sub(self.down.map_or(0, |s| s.seq.frames as u32));
        if walk != 0
            && let Some(strip) = self.crawl
        {
            // Both a new movement and completing Down start a fresh crawl.
            return Some(sample(strip, elapsed.min(walk - 1) as usize));
        }
        Some(sample(self.lying?, (elapsed / 6) as usize))
    }

    fn ground_strip(&self, slot: u8, prone: bool) -> Option<Strip> {
        match (slot, prone) {
            (1, true) => self.secondary_prone.or(self.prone),
            (_, true) => self.prone,
            (1, false) => self.secondary.or(self.standing),
            _ => self.standing,
        }
    }

    fn transitioning(&self, stance: InfantryStance) -> bool {
        stance.elapsed < self.transitions[usize::from(stance.deployed)]
    }

    fn ground_frame(
        &self,
        facing: u8,
        (stage, slot, prone): (u16, u8, bool),
        stance: Option<InfantryStance>,
    ) -> Option<usize> {
        if let Some(stance) = stance {
            if self.transitioning(stance) {
                return None;
            }
            if stance.deployed {
                return self.braced?.stage(facing, stage);
            }
        }
        self.ground_strip(slot, prone)?.stage(facing, stage)
    }

    fn released(
        self: &Rc<Self>,
        shot: &ShotDto,
        deployed: bool,
        wet: bool,
        release: Option<(u16, u8, bool)>,
    ) -> Option<Playback> {
        let secondary = shot.slot == 1;
        let flying = !deployed && shot.source_air_height > 0;
        // Physical height controls the drawing pass. A jumpjet sentry can
        // already be firing in its flight sequence before it takes off.
        let fire_fly = flying || (!deployed && self.jumpjet && self.airborne.is_some());
        let action = release.filter(|_| deployed || (!fire_fly && !wet && !self.jumpjet));
        let strip = if deployed {
            self.braced?
        } else if let Some((_, slot, prone)) = action {
            self.ground_strip(slot, prone)?
        } else if fire_fly {
            self.airborne.or(self.standing)?
        } else if wet {
            self.wet.or(self.standing)?
        } else {
            self.ground_strip(shot.slot, false)?
        };
        let first = strip.stage(crate::motion::map_facing_from_yaw32(shot.yaw32), 0)?;
        let pace = if deployed || fire_fly || action.is_some() {
            1
        } else {
            TICKS_PER_FRAME
        };
        let ticks = (strip.seq.frames as u32).saturating_mul(pace);
        // A live action already includes the release delay. Earlier shots in
        // a multi-step batch only carry the shot tick and source weapon.
        let lead = if let Some((stage, _, _)) = action {
            u32::from(stage)
        } else if secondary && self.secondary.is_some() && !wet && !fire_fly {
            self.secondary_lead.unwrap_or_default()
        } else {
            self.lead
        };
        if deployed && lead >= ticks {
            return None;
        }
        Some(Playback {
            sheet: Rc::clone(self),
            tick: shot.tick,
            deployed,
            first,
            ticks,
            pace,
            flying,
            lead: lead.min(ticks - 1),
        })
    }
}

struct Playback {
    sheet: Rc<Sheet>,
    tick: u32,
    deployed: bool,
    first: usize,
    ticks: u32,
    pace: u32,
    flying: bool,
    lead: u32,
}

impl Playback {
    fn body(&self, now: u32, stance: Option<InfantryStance>) -> Option<usize> {
        let age = now.checked_sub(self.tick)?;
        if let Some(stance) = stance {
            // A transition can hide firing frames while the action clock
            // continues. A later stance change cancels the remaining frames.
            if stance.deployed != self.deployed
                || stance.elapsed < age
                || self.sheet.transitioning(stance)
            {
                return None;
            }
        } else if self.deployed {
            return None;
        }
        let phase = age.saturating_add(self.lead);
        (phase < self.ticks).then_some(self.first + (phase / self.pace) as usize)
    }

    fn visible(&self, now: u32, unit: &UnitDto) -> bool {
        let duration = self.ticks - self.lead;
        now.checked_sub(self.tick).is_some_and(|age| age < duration)
            && unit.hp > 0
            && unit.kind == KIND_INFANTRY
            && (self.flying || unit.stride == 0)
            && self.flying == (unit.air_height > 0)
            && unit
                .type_id
                .as_deref()
                .is_some_and(|tid| self.sheet.tid.eq_ignore_ascii_case(tid.trim()))
    }
}

#[derive(Default)]
pub(super) struct Tracks(HashMap<u32, Playback>);

impl Tracks {
    fn note(
        &mut self,
        sheet: &Rc<Sheet>,
        shot: &ShotDto,
        deployed: bool,
        wet: bool,
        release: Option<(u16, u8, bool)>,
    ) {
        if shot.from == 0
            || self
                .0
                .get(&shot.from)
                .is_some_and(|last| last.tick > shot.tick)
        {
            return;
        }
        if let Some(play) = sheet.released(shot, deployed, wet, release) {
            self.0.insert(shot.from, play);
        } else {
            self.0.remove(&shot.from);
        }
    }

    fn expire(&mut self, now: u32, units: &[UnitDto]) {
        self.0.retain(|id, play| {
            units
                .binary_search_by_key(id, |u| u.id)
                .is_ok_and(|i| play.visible(now, &units[i]))
        });
    }
}

impl Art {
    fn infantry_fire_sheet(&mut self, lib: &Library, tid: &str) -> Option<&Rc<Sheet>> {
        self.key_buf.clear();
        self.key_buf.push_str(tid.trim());
        self.key_buf.make_ascii_uppercase();
        if !self.types.contains_key(&self.key_buf) {
            self.resolve_type(lib, tid, KIND_INFANTRY)?;
        }
        match &self.types.get(&self.key_buf)?.as_ref()?.kind {
            TypeKind::Infantry { fire, .. } => Some(fire),
            _ => None,
        }
    }

    pub(crate) fn worker_frame(
        &mut self,
        lib: &Library,
        tid: &str,
        facing: u8,
        walk: u32,
        (carrying, age): (bool, u32),
    ) -> Option<usize> {
        let sheet = self.infantry_fire_sheet(lib, tid)?;
        let (strip, phase) = if carrying {
            (sheet.carry?, walk.saturating_sub(1) / super::WALK_TICKS)
        } else {
            (sheet.shovel?, age / SHOVEL_TICKS)
        };
        let seq = strip.seq;
        let face = strip.locked.map(shp_facing_to_map).unwrap_or(facing);
        Some(sequence_frame(
            seq.start,
            seq.frames,
            seq.facing_mult,
            face,
            phase as usize % seq.frames,
            0,
        ))
    }

    pub(crate) fn infantry_cheer_frame(
        &mut self,
        lib: &Library,
        tid: &str,
        facing: u8,
        age: u32,
    ) -> Option<usize> {
        let strip = self.infantry_fire_sheet(lib, tid)?.cheer?;
        let face = strip.locked.map(shp_facing_to_map).unwrap_or(facing);
        let seq = strip.seq;
        let frame = (age / TICKS_PER_FRAME) as usize;
        (frame < seq.frames)
            .then(|| sequence_frame(seq.start, seq.frames, seq.facing_mult, face, frame, 0))
    }

    pub(crate) fn infantry_windup_frame(
        &mut self,
        lib: &Library,
        tid: &str,
        facing: u8,
        action: (u16, u8, bool),
        stance: Option<InfantryStance>,
    ) -> Option<usize> {
        let sheet = self.infantry_fire_sheet(lib, tid)?;
        if sheet.jumpjet {
            return sheet.fire_fly_frame(facing, action.0);
        }
        sheet.ground_frame(facing, action, stance)
    }

    pub(crate) fn infantry_flight_frame(
        &mut self,
        lib: &Library,
        tid: &str,
        facing: u8,
        moving: bool,
        phase: u32,
    ) -> Option<usize> {
        self.infantry_fire_sheet(lib, tid)?
            .flight_frame(facing, moving, phase)
    }

    pub(crate) fn expire_infantry_fire(&mut self, now: u32, units: &[UnitDto]) {
        self.infantry_fire.expire(now, units);
    }

    pub(crate) fn note_infantry_fire(
        &mut self,
        lib: &Library,
        unit: &UnitDto,
        shot: &ShotDto,
        deployed: bool,
        wet: bool,
        release: Option<(u16, u8, bool)>,
    ) {
        let Some(tid) = unit.type_id.as_deref().map(str::trim) else {
            return;
        };
        if let Some(fire) = self.infantry_fire_sheet(lib, tid).cloned() {
            self.infantry_fire.note(&fire, shot, deployed, wet, release);
        }
    }

    pub(super) fn flying_fire_frame(&self, id: u32, now: u32, tid: &str) -> Option<usize> {
        self.infantry_fire
            .0
            .get(&id)
            .filter(|play| play.flying && play.sheet.tid.eq_ignore_ascii_case(tid.trim()))?
            .body(now, None)
    }

    pub(crate) fn sprite_for_unit(
        &mut self,
        lib: &Library,
        tid: &str,
        pose: SpritePose,
        action: UnitAction,
    ) -> Option<(&Image, i32, i32)> {
        if pose.kind == KIND_INFANTRY
            && let Some(body) = self.infantry_action_frame(lib, tid, pose, action)
        {
            // Different actors and repeated draws share the same SHP frame.
            self.key_buf.clear();
            self.key_buf.push_str(tid.trim());
            self.key_buf.make_ascii_uppercase();
            let _ = write!(self.key_buf, "|fire|{}|{body}", pose.owner.sprite_key());
            return self.cached_pose(lib, tid, pose, Some(body));
        }
        self.sprite_pose_at(
            lib,
            tid,
            pose,
            Some((action.id, action.tick, action.vehicle)),
        )
    }

    /// Sheet frame of a soldier that does more than stand or walk. Firing
    /// outranks a change of posture, and both outrank swimming.
    fn infantry_action_frame(
        &mut self,
        lib: &Library,
        tid: &str,
        pose: SpritePose,
        action: UnitAction,
    ) -> Option<usize> {
        let UnitAction { tick, posture, .. } = action;
        let firing = || {
            if pose.frame != 0 {
                return None;
            }
            self.infantry_fire
                .0
                .get(&action.id)
                .filter(|play| play.sheet.tid.eq_ignore_ascii_case(tid.trim()))
                .filter(|play| posture.is_none_or(|(_, age)| tick.saturating_sub(play.tick) <= age))
                .and_then(|play| play.body(tick, pose.stance))
        };
        if let Some(frame) = action.frame.or_else(firing) {
            return Some(frame);
        }
        if posture.is_none() && action.swimming.is_none() {
            return None;
        }
        let sheet = self.infantry_fire_sheet(lib, tid)?;
        posture
            .and_then(|posture| sheet.posture_frame(pose.facing, pose.frame, posture))
            .or_else(|| {
                let (sentry, still) = action.swimming?;
                sheet.water_frame(pose.facing, pose.frame, sentry, still)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swimming_uses_distinct_directional_and_stationary_actions() {
        let art = Ini::parse(
            b"[Unit]\nSequence=Body\n[Body]\nTread=8,4,4\nSwim=40,6,6\nWetIdle2=88,3,0,E\n",
        )
        .unwrap();
        let sheet = Sheet::read(
            &Ini::default(),
            &art,
            "Unit",
            "Unit",
            91,
            super::super::infantry_sequence(&art, "Unit", 91),
        );
        assert_eq!(sheet.water_frame(0, 0, None, 3), Some(37));
        assert_eq!(sheet.water_frame(2, 3, None, 0), Some(72));
        assert_eq!(sheet.water_frame(0, 0, Some((2, 4)), 0), Some(89));
        assert_eq!(sheet.water_frame(0, 0, Some((2, 12)), 0), Some(36));
        assert_eq!(Sheet::default().water_frame(0, 0, None, 0), None);
    }

    fn fixture() -> Rc<Sheet> {
        let art = Ini::parse(
            b"[Sprite]\nSequence=Actions\nFireUp=2\nSecondaryFire=4\n\
             [Actions]\nFireUp=8,4,4\nSecondaryFire=40,4,4\nDeployedFire=72,4,4\n\
             Deploy=104,3,0\nUndeploy=107,2,0\nWetAttack=109,4,4\nFireFly=141,4,4\n",
        )
        .unwrap();
        let seqs = super::super::infantry_sequence(&art, "Sprite", 173);
        Rc::new(Sheet::read(
            &Ini::default(),
            &art,
            "Unit",
            "Sprite",
            173,
            seqs,
        ))
    }

    fn shot() -> ShotDto {
        ShotDto {
            laser: None,
            from: 3,
            to: 7,
            x: 2,
            y: 2,
            tx: 5,
            ty: 5,
            tick: 90_000,
            flight: 0,
            style: 0,
            anim: String::new(),
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            beam: None,
            slot: 0,
            yaw32: 45 * 32,
            hull_yaw32: 0,
            source_lift: 0,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        }
    }

    fn unit() -> UnitDto {
        UnitDto {
            id: 3,
            side: 0,
            kind: KIND_INFANTRY,
            x: 2,
            y: 2,
            hp: 10,
            type_id: Some("Unit".to_owned()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn release_starts_on_the_authored_phase_and_repaint_is_read_only() {
        let mut tracks = Tracks::default();
        let fired = shot();
        tracks.note(&fixture(), &fired, false, false, None);
        let play = &tracks.0[&fired.from];
        assert_eq!(play.body(89_999, None), None);
        assert_eq!(play.body(90_000, None), Some(9));
        assert_eq!(play.body(90_000, None), Some(9));
        assert_eq!(play.body(90_001, None), Some(9));
        assert_eq!(play.body(90_002, None), Some(10));
        assert_eq!(play.body(90_005, None), Some(11));
        assert_eq!(play.body(90_006, None), None);
        assert_eq!(tracks.0.len(), 1);
    }

    #[test]
    fn jumpjet_windup_and_release_share_one_strip_on_the_ground_and_in_the_air() {
        let art = Ini::parse(
            b"[Suit]\nSequence=Actions\nFireUp=2\n[Actions]\nFireUp=8,4,4\nFireFly=40,6,6\n",
        )
        .unwrap();
        let rules = Ini::parse(b"[Unit]\nJumpJet=yes\n").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Suit", 88);
        let sheet = Rc::new(Sheet::read(&rules, &art, "Unit", "Suit", 88, seqs));
        for height in [0, 500] {
            let mut fired = shot();
            fired.source_air_height = height;
            let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
            for stage in 0..=2 {
                let frame = sheet.fire_fly_frame(facing, stage);
                assert_eq!(frame, Some(40 + usize::from(stage)));
                assert_eq!(sheet.fire_fly_frame(facing, stage), frame);
            }
            let mut tracks = Tracks::default();
            tracks.note(&sheet, &fired, false, false, None);
            let mut actor = unit();
            actor.air_height = height;
            for age in 0..4 {
                tracks.expire(fired.tick + age, std::slice::from_ref(&actor));
                let play = &tracks.0[&actor.id];
                assert_eq!(play.body(fired.tick + age, None), Some(42 + age as usize));
            }
            tracks.expire(fired.tick + 4, &[actor]);
            assert!(tracks.0.is_empty());
        }
        assert_eq!(sheet.fire_fly_frame(7, 6), None);
        // Merely sharing the artwork does not give a foot soldier this action.
        let foot = Rc::new(Sheet::read(&Ini::default(), &art, "Unit", "Suit", 88, seqs));
        assert_eq!(
            foot.released(&shot(), false, false, None)
                .unwrap()
                .body(90_000, None),
            Some(9)
        );
    }

    #[test]
    fn a_newer_visible_shot_controls_direction_including_beam_shots() {
        let mut tracks = Tracks::default();
        let sheet = fixture();
        let mut fired = shot();
        fired.slot = 1;
        fired.beam = Some([0, 255, 0]);
        fired.yaw32 = 0;
        fired.tick += 2;
        tracks.note(&sheet, &fired, false, false, None);
        tracks.note(&sheet, &shot(), false, false, None);
        assert_eq!(tracks.0[&3].body(fired.tick, None), Some(40 + 7 * 4 + 2));
        fired.from = 0;
        tracks.note(&sheet, &fired, false, false, None);
        assert!(!tracks.0.contains_key(&0));
    }

    #[test]
    fn prone_pose_and_release_follow_their_authored_body_strips() {
        let art = Ini::parse(
            b"[Sprite]\nSequence=Actions\nFireUp=6\n\
              [Actions]\nDown=30,2,0\nUp=40,2,0\nProne=50,1,0\nCrawl=60,3,0\n\
              FireUp=70,6,0\nFireProne=80,6,0\nSecondaryProne=90,3,0\n",
        )
        .unwrap();
        let sheet = Rc::new(Sheet::read(
            &Ini::default(),
            &art,
            "Unit",
            "Sprite",
            100,
            super::super::infantry_sequence(&art, "Sprite", 100),
        ));
        assert_eq!(sheet.posture_frame(0, 0, (true, 0)), Some(30));
        assert_eq!(sheet.posture_frame(0, 0, (true, 1)), Some(31));
        assert_eq!(sheet.posture_frame(0, 0, (true, 2)), Some(50));
        assert_eq!(sheet.posture_frame(0, 1, (true, 3)), Some(60));
        assert_eq!(sheet.posture_frame(0, 2, (true, 4)), Some(61));
        assert_eq!(sheet.posture_frame(0, 1, (true, 47)), Some(60));
        assert_eq!(sheet.posture_frame(0, 0, (false, 0)), Some(40));
        assert_eq!(sheet.posture_frame(0, 0, (false, 2)), None);
        assert_eq!(sheet.ground_frame(0, (1, 1, true), None), Some(91));
        let fired = shot();
        let mut tracks = Tracks::default();
        tracks.note(&sheet, &fired, false, false, Some((0, 0, true)));
        let play = &tracks.0[&fired.from];
        assert_eq!(play.body(fired.tick, None), Some(80));
        assert_eq!(play.body(fired.tick + 5, None), Some(85));
        assert_eq!(play.body(fired.tick + 6, None), None);
    }

    #[test]
    fn ground_windup_and_recovery_share_the_same_secondary_action() {
        let mut tracks = Tracks::default();
        let sheet = fixture();
        let mut fired = shot();
        fired.slot = 1;
        let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
        assert_eq!(sheet.ground_frame(facing, (0, 1, false), None), Some(40));
        assert_eq!(sheet.ground_frame(facing, (1, 1, false), None), Some(41));
        let release = (2, 1, false);
        tracks.note(&sheet, &fired, false, false, Some(release));
        let play = &tracks.0[&fired.from];
        assert_eq!(
            play.body(fired.tick, None),
            sheet.ground_frame(facing, release, None)
        );
        assert_eq!(play.body(fired.tick + 1, None), Some(43));
        assert_eq!(play.body(fired.tick + 2, None), None);
    }

    #[test]
    fn deployed_windup_release_and_batched_recovery_share_one_clock() {
        let art = Ini::parse(
            b"[Body]\nSequence=Actions\nFireUp=2\n\
              [Actions]\nFireUp=164,6,6\nDeploy=300,15,0\nDeployedFire=315,6,6\nUndeploy=276,2,2\n",
        )
        .unwrap();
        let seqs = super::super::infantry_sequence(&art, "Body", 363);
        let sheet = Rc::new(Sheet::read(
            &Ini::default(),
            &art,
            "Unit",
            "Body",
            363,
            seqs,
        ));
        let mut fired = shot();
        fired.slot = 1;
        let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
        let pose = |elapsed| {
            Some(InfantryStance {
                deployed: true,
                elapsed,
            })
        };
        assert_eq!(sheet.ground_frame(facing, (0, 1, false), pose(14)), None);
        for stage in 0..=2 {
            assert_eq!(
                sheet.ground_frame(facing, (stage, 1, false), pose(15 + u32::from(stage))),
                Some(315 + usize::from(stage))
            );
        }
        for release in [Some((2, 1, false)), None] {
            let mut tracks = Tracks::default();
            tracks.note(&sheet, &fired, true, false, release);
            let play = &tracks.0[&fired.from];
            for age in 0..4 {
                assert_eq!(
                    play.body(fired.tick + age, pose(17 + age)),
                    Some(317 + age as usize)
                );
            }
            assert_eq!(play.body(fired.tick + 4, pose(21)), None);
            tracks.expire(fired.tick + 4, &[unit()]);
            assert!(tracks.0.is_empty());
        }
    }

    #[test]
    fn deployment_transition_precedes_fire_and_undeploy_cancels_it() {
        let playing = fixture().released(&shot(), true, false, None).unwrap();
        let pose = |deployed, elapsed| Some(InfantryStance { deployed, elapsed });
        assert_eq!(playing.body(90_000, pose(true, 2)), None);
        assert_eq!(playing.body(90_001, pose(true, 3)), Some(75));
        assert_eq!(playing.body(90_001, pose(false, 0)), None);
        assert_eq!(playing.body(90_002, pose(true, 4)), None);
        assert_eq!(playing.body(90_004, pose(true, 1)), None);
        assert_eq!(playing.body(90_007, pose(true, 9)), None);
    }

    #[test]
    fn flying_and_hovering_use_authored_rows_every_three_ticks() {
        let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFly=12,6,6\nHover=60,6,6").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Art", 108);
        let sheet = Sheet::read(&Ini::default(), &art, "Unit", "Art", 108, seqs);
        assert_eq!(sheet.flight_frame(7, true, 0), Some(12));
        assert_eq!(sheet.flight_frame(7, false, 0), Some(60));
        assert_eq!(sheet.flight_frame(7, false, 1), Some(61));
        assert_eq!(sheet.flight_frame(7, false, 6), Some(60));
        assert_eq!(sheet.flight_frame(6, true, 0), Some(18));
    }

    #[test]
    fn water_and_permanent_flight_use_their_own_authored_frames() {
        assert_eq!(
            fixture()
                .released(&shot(), false, true, None)
                .unwrap()
                .first,
            109
        );
        let rules = Ini::parse(b"[Unit]\nBalloonHover=yes").unwrap();
        let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireFly=12,2,2\nFireUp=28,2,2").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Art", 44);
        let sheet = Rc::new(Sheet::read(&rules, &art, "Unit", "Art", 44, seqs));
        let mut airborne = shot();
        assert_eq!(
            sheet.released(&airborne, false, false, None).unwrap().first,
            28
        );
        airborne.source_air_height = 500;
        let playing = sheet.released(&airborne, false, true, None).unwrap();
        assert_eq!(playing.first, 12);
        assert_eq!(playing.body(airborne.tick + 1, None), Some(13));
        assert_eq!(playing.body(airborne.tick + 2, None), None);
    }

    #[test]
    fn no_synthetic_frame_for_missing_or_out_of_sheet_fire() {
        let art =
            Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireUp=70,4,0\nDeployedFire=2,0,0").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Art", 64);
        let sheet = Rc::new(Sheet::read(&Ini::default(), &art, "Unit", "Art", 64, seqs));
        assert!(sheet.released(&shot(), false, false, None).is_none());
        assert!(sheet.released(&shot(), true, false, None).is_none());
    }

    #[test]
    fn a_walk_interrupts_ground_recovery_even_if_the_unit_stops_again() {
        let mut tracks = Tracks::default();
        let mut actor = unit();
        let fired = shot();
        tracks.note(&fixture(), &fired, false, false, None);
        assert!(tracks.0.contains_key(&actor.id));
        actor.stride = 7;
        tracks.expire(fired.tick + 1, &[actor]);
        assert!(tracks.0.is_empty());
    }

    #[test]
    fn removal_death_and_fog_drop_only_live_body_tracks() {
        let mut tracks = Tracks::default();
        let sheet = fixture();
        let fired = shot();
        let mut actor = unit();
        tracks.note(&sheet, &fired, false, false, None);
        tracks.expire(fired.tick + 1, std::slice::from_ref(&actor));
        assert!(tracks.0.contains_key(&3));
        tracks.expire(fired.tick + 2, &[]);
        assert!(tracks.0.is_empty());
        tracks.note(&sheet, &fired, false, false, None);
        actor.hp = 0;
        tracks.expire(fired.tick + 1, &[actor]);
        assert!(tracks.0.is_empty());
        tracks.note(&sheet, &fired, false, false, None);
        tracks.expire(fired.tick + 20, &[unit()]);
        assert!(tracks.0.is_empty());
    }
}
