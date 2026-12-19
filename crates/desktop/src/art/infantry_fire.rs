//! Body animation for visible infantry fire. Only completed simulation steps
//! start playback. Rendering and picking sample the same frame without advancing it.
use super::{
    Art, Image, InfantrySeqs, InfantryStance, Ini, KIND_INFANTRY, Library, Seq, SpritePose,
    TypeArt, TypeKind, clamp_seq, flag_yes, parse_seq_facing, sequence_frame, shp_facing_to_map,
};
use rera21_match::battle::{ShotDto, UnitDto};
use std::{collections::HashMap, fmt::Write as _, rc::Rc};

const TICKS_PER_FRAME: u32 = 2;

#[derive(Debug, Copy, Clone)]
struct Strip {
    seq: Seq,
    locked: Option<u8>,
}

#[derive(Debug, Default)]
pub(super) struct Sheet {
    tid: String,
    standing: Option<Strip>,
    secondary: Option<Strip>,
    braced: Option<Strip>,
    wet: Option<Strip>,
    airborne: Option<Strip>,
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
        let delay = |key| art.get(image, key)?.trim().parse::<u32>().ok();
        Self {
            tid: tid.to_owned(),
            standing: read("FireUp"),
            secondary: read("SecondaryFire"),
            braced: read("DeployedFire").or_else(|| read("DeployFire")),
            wet: read("WetAttack"),
            airborne: if flag_yes(rules.get(tid, "BalloonHover")) {
                read("FireFly")
            } else {
                None
            },
            lead: delay("FireUp").unwrap_or_default(),
            secondary_lead: delay("SecondaryFire"),
            transitions: [seqs.undeploy.frames as u32, seqs.deploy.frames as u32],
        }
    }

    fn released(self: &Rc<Self>, shot: &ShotDto, deployed: bool, wet: bool) -> Option<Playback> {
        let secondary = shot.slot == 1;
        let strip = if deployed {
            self.braced
        } else if self.airborne.is_some() {
            self.airborne
        } else if wet {
            self.wet
        } else if secondary {
            self.secondary
        } else {
            None
        }
        .or(self.standing)?;
        let facing = strip
            .locked
            .map(shp_facing_to_map)
            .unwrap_or_else(|| crate::motion::map_facing_from_yaw32(shot.yaw32));
        let seq = strip.seq;
        let first = sequence_frame(seq.start, seq.frames, seq.facing_mult, facing, 0, 0);
        let ticks = (seq.frames as u32).saturating_mul(TICKS_PER_FRAME);
        let lead = if secondary {
            self.secondary_lead.unwrap_or(self.lead)
        } else {
            self.lead
        };
        Some(Playback {
            sheet: Rc::clone(self),
            tick: shot.tick,
            deployed,
            first,
            ticks,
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
    lead: u32,
}

impl Playback {
    fn transition(&self) -> u32 {
        self.sheet.transitions[usize::from(self.deployed)]
    }

    fn body(&self, now: u32, stance: Option<InfantryStance>) -> Option<usize> {
        let mut age = now.checked_sub(self.tick)?;
        if let Some(stance) = stance {
            // A later stance swap cancels this shot. A transition already in
            // progress at release keeps priority until its final authored frame.
            if stance.deployed != self.deployed || stance.elapsed < age {
                return None;
            }
            age = age.min(stance.elapsed.checked_sub(self.transition())?);
        }
        let phase = age.saturating_add(self.lead);
        (phase < self.ticks).then_some(self.first + (phase / TICKS_PER_FRAME) as usize)
    }

    fn visible(&self, now: u32, unit: &UnitDto) -> bool {
        let duration = (self.ticks - self.lead).saturating_add(self.transition());
        now.checked_sub(self.tick).is_some_and(|age| age < duration)
            && unit.hp > 0
            && unit.kind == KIND_INFANTRY
            && unit
                .type_id
                .as_deref()
                .is_some_and(|tid| self.sheet.tid.eq_ignore_ascii_case(tid.trim()))
    }
}

#[derive(Default)]
pub(super) struct Tracks(HashMap<u32, Playback>);

impl Tracks {
    fn note(&mut self, sheet: &Rc<Sheet>, shot: &ShotDto, deployed: bool, wet: bool) {
        if shot.from == 0
            || self
                .0
                .get(&shot.from)
                .is_some_and(|last| last.tick > shot.tick)
        {
            return;
        }
        if let Some(play) = sheet.released(shot, deployed, wet) {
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
    ) {
        let Some(tid) = unit.type_id.as_deref().map(str::trim) else {
            return;
        };
        self.key_buf.clear();
        self.key_buf.push_str(tid);
        self.key_buf.make_ascii_uppercase();
        if !self.types.contains_key(&self.key_buf)
            && self.resolve_type(lib, tid, KIND_INFANTRY).is_none()
        {
            return;
        }
        if let Some(Some(TypeArt {
            kind: TypeKind::Infantry { fire, .. },
        })) = self.types.get(&self.key_buf)
        {
            self.infantry_fire.note(fire, shot, deployed, wet);
        }
    }

    pub(crate) fn sprite_for_unit(
        &mut self,
        lib: &Library,
        tid: &str,
        id: u32,
        now: u32,
        pose: SpritePose,
    ) -> Option<(&Image, i32, i32)> {
        if pose.kind == KIND_INFANTRY {
            if let Some(body) = self
                .infantry_fire
                .0
                .get(&id)
                .filter(|play| play.sheet.tid.eq_ignore_ascii_case(tid.trim()))
                .and_then(|play| play.body(now, pose.stance))
            {
                // Different actors and repeated draws share the same SHP frame.
                self.key_buf.clear();
                self.key_buf.push_str(tid.trim());
                self.key_buf.make_ascii_uppercase();
                let _ = write!(self.key_buf, "|fire|{}|{body}", pose.side);
                return self.cached_pose(lib, tid, pose, Some(body));
            }
        }
        self.sprite_pose(lib, tid, pose)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            beam: None,
            slot: 0,
            yaw32: 45 * 32,
            hull_yaw32: 0,
            source_lift: 0,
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
            flash_until: 0,
        }
    }

    #[test]
    fn release_starts_on_the_authored_phase_and_repaint_is_read_only() {
        let mut tracks = Tracks::default();
        let fired = shot();
        tracks.note(&fixture(), &fired, false, false);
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
    fn a_newer_visible_shot_controls_direction_including_beam_shots() {
        let mut tracks = Tracks::default();
        let sheet = fixture();
        let mut fired = shot();
        fired.slot = 1;
        fired.beam = Some([0, 255, 0]);
        fired.yaw32 = 0;
        fired.tick += 2;
        tracks.note(&sheet, &fired, false, false);
        tracks.note(&sheet, &shot(), false, false);
        assert_eq!(tracks.0[&3].body(fired.tick, None), Some(40 + 7 * 4 + 2));
        fired.from = 0;
        tracks.note(&sheet, &fired, false, false);
        assert!(!tracks.0.contains_key(&0));
    }

    #[test]
    fn deployment_transition_precedes_fire_and_undeploy_cancels_it() {
        let playing = fixture().released(&shot(), true, false).unwrap();
        let pose = |deployed, elapsed| Some(InfantryStance { deployed, elapsed });
        assert_eq!(playing.body(90_000, pose(true, 2)), None);
        assert_eq!(playing.body(90_001, pose(true, 3)), Some(73));
        assert_eq!(playing.body(90_002, pose(false, 0)), None);
        assert_eq!(playing.body(90_004, pose(true, 1)), None);
        assert_eq!(playing.body(90_007, pose(true, 9)), None);
    }

    #[test]
    fn water_and_permanent_flight_use_their_own_authored_frames() {
        assert_eq!(fixture().released(&shot(), false, true).unwrap().first, 109);
        let rules = Ini::parse(b"[Unit]\nBalloonHover=yes").unwrap();
        let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireFly=12,2,2\nFireUp=28,2,2").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Art", 44);
        let sheet = Rc::new(Sheet::read(&rules, &art, "Unit", "Art", 44, seqs));
        assert_eq!(sheet.released(&shot(), false, true).unwrap().first, 12);
    }

    #[test]
    fn no_synthetic_frame_for_missing_or_out_of_sheet_fire() {
        let art =
            Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireUp=70,4,0\nDeployedFire=2,0,0").unwrap();
        let seqs = super::super::infantry_sequence(&art, "Art", 64);
        let sheet = Rc::new(Sheet::read(&Ini::default(), &art, "Unit", "Art", 64, seqs));
        assert!(sheet.released(&shot(), false, false).is_none());
        assert!(sheet.released(&shot(), true, false).is_none());
    }

    #[test]
    fn removal_death_and_fog_drop_only_live_body_tracks() {
        let mut tracks = Tracks::default();
        let sheet = fixture();
        let fired = shot();
        let mut actor = unit();
        tracks.note(&sheet, &fired, false, false);
        tracks.expire(fired.tick + 1, std::slice::from_ref(&actor));
        assert!(tracks.0.contains_key(&3));
        tracks.expire(fired.tick + 2, &[]);
        assert!(tracks.0.is_empty());
        tracks.note(&sheet, &fired, false, false);
        actor.hp = 0;
        tracks.expire(fired.tick + 1, &[actor]);
        assert!(tracks.0.is_empty());
        tracks.note(&sheet, &fired, false, false);
        tracks.expire(fired.tick + 20, &[unit()]);
        assert!(tracks.0.is_empty());
    }
}
