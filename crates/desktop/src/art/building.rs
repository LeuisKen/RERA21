//! Dynamic building overlays: Idle/Active layers, Buildup progress, LightGrey neutrals.
//!
//! Timing uses battle ticks only (see `attachments`). Building-factory delivery drives
//! ProductionAnim once (replacing Idle, keeping Active). BibShape is a separate underlay
//! via `building_bib` (scene draws it before bodies). Ground factory doors use
//! `factory_door` (UnderDoor behind the vehicle / Deploying+Active in front). Occupied
//! shelters use body frame 2 and `*Garrisoned` overlay substitutes. A cut supply pauses
//! `*Powered` layers and removes `*PoweredLight` ones. Delayed tower fire plays
//! SpecialAnim for its live windup. Front and roof doors use independently authored
//! layer pairs.

mod attachments;
pub(super) mod depth;
pub(super) mod mount;

pub(super) use attachments::Attachments;
pub(crate) use attachments::{Playback, SavedAttachments};
use attachments::{Steps, Supply, standby_of};

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rera21_assets::ini::Ini;
use rera21_match::battle::{FacilityPose, PrismHead};

use super::{
    Art, BUILDING_TOP_DY, CachedSprite, KIND_BUILDING, MAX_CANVAS, ShpAnchor, TYPE_CACHE_LIMIT,
    TheaterInfo, eq_ignore, flag_no, flag_yes, normalize_id, resolve_art_section,
    resolve_image_stem, resolve_rules_image, resolve_shp,
};
use crate::canvas::{Image, SHADOW_A};
use crate::library::Library;

/// Frames/minute default: rate 900 advances one frame per tick.
const DEFAULT_RATE: u32 = 900;

/// Ready-state overlay keys (body drawn separately). Bib / Production / doors omitted.
const LAYER_KEYS: &[&str] = &[
    "IdleAnim",
    "ActiveAnim",
    "ActiveAnimTwo",
    "ActiveAnimThree",
    "ActiveAnimFour",
    "SuperAnim",
    "SuperAnimTwo",
    "SuperAnimThree",
    "SuperAnimFour",
    "LowPower",
    "SuperLowPower",
];

/// Active stack drawn with DeployingAnim on the factory-door front layer.
const ACTIVE_LAYER_KEYS: &[&str] = &[
    "ActiveAnim",
    "ActiveAnimTwo",
    "ActiveAnimThree",
    "ActiveAnimFour",
];

const DEFAULT_NEUTRAL: [u8; 3] = [240, 240, 240]; // LightGrey HSV 0,0,240
const NUM_BOUND: i32 = 1_000_000;
const META_CACHE_LIMIT: usize = TYPE_CACHE_LIMIT;

#[derive(Clone, Debug)]
struct LayerSpec {
    key: &'static str,
    name: String,
    damaged: String,
    garrisoned: String,
    x: i32,
    y: i32,
    z_adjust: i32,
    y_sort: i32,
    outage: Outage,
    /// `*PoweredSpecial`: gives way to `LowPower` during a blackout of the house.
    blackout: bool,
}

/// What a cut supply does to a layer. The first flag set in the art decides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Outage {
    /// `*Powered`, the default: keep the current cel.
    #[default]
    Hold,
    /// `*PoweredLight`: leave until the grid is back.
    Remove,
    /// `*PoweredEffect`: leave as well. An open superweapon housing shows
    /// `SuperLowPower` meanwhile.
    Replace,
    Ignore,
}

impl Outage {
    fn read(section: Option<&[(String, String)]>, key: &str) -> Self {
        let flag = |suffix: &str, fallback| {
            read_bool_flag(section_get(section, &format!("{key}{suffix}")), fallback)
        };
        if flag("Powered", true) {
            Self::Hold
        } else if flag("PoweredLight", false) {
            Self::Remove
        } else if flag("PoweredEffect", false) {
            Self::Replace
        } else {
            Self::Ignore
        }
    }
}

#[derive(Clone, Debug)]
struct AnimVariant {
    ground_sort: Option<i32>,
    shp: String,
    shadow_start: usize,
    /// Cels played once before the repeated part at `start`.
    lead: usize,
    start: usize,
    count: usize,
    rate: u32,
    reverse: bool,
    loop_count: i32,
    /// Playback is owned by the selected animation, even on a shared image.
    normalized: bool,
    /// Art `UseNormalLight` → composite marks those body pixels unlit.
    normal_light: bool,
}

impl AnimVariant {
    fn normalized_step(&self, age: u32, speed: u32) -> u32 {
        // The first visits install the slot and its timer. Quantize the
        // authored delay before scaling it to the current game speed.
        age.saturating_sub(2) / normalized_interval(self.rate, speed)
    }

    /// Whole ticks per cel. The division drops the remainder before a
    /// normalized delay is scaled. Zero never advances.
    fn interval(&self, speed: u32) -> u32 {
        match DEFAULT_RATE.checked_div(self.rate).unwrap_or(0) {
            0 => 0,
            delay if self.normalized => super::normalized_delay(delay, speed),
            delay => delay,
        }
    }

    fn step_at(&self, age: u32, speed: u32) -> u32 {
        age.checked_div(self.interval(speed)).unwrap_or(0)
    }

    /// Number of cels until a sequence that ends is over.
    fn length(&self) -> u32 {
        (self.lead + self.count.max(1) * self.loop_count.max(1) as usize) as u32
    }

    /// Position inside the sequence, with completed repetitions removed.
    fn settle(&self, step: u32) -> u32 {
        let (lead, count) = (self.lead as u32, self.count.max(1) as u32);
        match step.checked_sub(lead) {
            None => step,
            Some(rest) if self.loop_count < 0 => lead + rest % count,
            Some(rest) => lead + rest.min(count - 1),
        }
    }

    fn cel(&self, step: u32) -> usize {
        match step.checked_sub(self.lead as u32) {
            None => self.start - self.lead + step as usize,
            Some(rest) => frame_at_step(timing_of(self), rest),
        }
    }
}

#[derive(Clone, Debug)]
struct OverlayLayer {
    key: &'static str,
    x: i32,
    y: i32,
    z_adjust: i32,
    y_sort: i32,
    normal: AnimVariant,
    damaged: Option<AnimVariant>,
    garrisoned: Option<AnimVariant>,
    outage: Outage,
    blackout: bool,
}

impl OverlayLayer {
    fn cel<'a>(&'a self, variant: &'a AnimVariant, frame: usize) -> LayerCel<'a> {
        LayerCel {
            layer: self,
            variant,
            frame,
        }
    }
}

/// One picture of an attached layer, in the artwork that the state of the
/// structure selects.
#[derive(Clone, Copy)]
struct LayerCel<'a> {
    layer: &'a OverlayLayer,
    variant: &'a AnimVariant,
    frame: usize,
}

impl LayerCel<'_> {
    /// Raster the picture at its authored place on the structure.
    fn blit(self, art: &mut Art, lib: &Library, team: super::Paint) -> Option<LayerBlit> {
        let Self {
            layer,
            variant,
            frame,
        } = self;
        cached_layer_blit(art, lib, &variant.shp, frame, variant.shadow_start, team).map(|blit| {
            LayerBlit {
                normal_light: variant.normal_light,
                ..blit.moved(layer.x, layer.y)
            }
        })
    }

    /// The same picture, sorted with the other animations of the structure.
    fn attach(self, art: &mut Art, lib: &Library, team: super::Paint) -> Option<LayerBlit> {
        self.blit(art, lib, team)
            .map(|blit| blit.animation(self.layer, self.variant))
    }
}

/// What a structure is doing when it is drawn. The default is a finished,
/// undamaged and empty one without anything in motion.
#[derive(Clone, Copy, Default)]
pub struct StructurePose<'a> {
    /// Age and length of the construction, from `BattleSession::buildup`.
    pub buildup: Option<(u32, u32)>,
    pub damaged: bool,
    /// A garrison selects body frame 2 and the `*Garrisoned` layers.
    pub occupied: bool,
    /// Ticks since a construction yard began to deliver. The delivery replaces
    /// the idle animation until it ends.
    pub delivery: Option<u32>,
    /// Unit id, heading and age of the turret.
    pub mount: Option<(u32, u16, u32)>,
    pub head: Option<PrismHead>,
    /// Work of a facility, and the offset of the vehicle that it handles.
    pub facility: Option<(FacilityPose<'a>, (i32, i32))>,
}

/// Parts of a structure that move apart from the regular layers.
#[derive(Clone, Copy, Default)]
struct MovingParts<'a> {
    turret: Option<(&'a TurretLayer, TurretPose)>,
    /// Drawn above the other layers, below the turret.
    special: Option<LayerCel<'a>>,
    berth: Option<Berth<'a>>,
}

/// A bay of a structure. The vehicle stands in front of the rear wall.
#[derive(Clone, Copy)]
struct Berth<'a> {
    vehicle: Option<&'a str>,
    offset: (i32, i32),
    pose: super::SpritePose,
    rear: Option<LayerCel<'a>>,
}

/// Delivery through the doors of a factory.
#[derive(Clone, Copy, Default)]
pub struct DoorPose {
    /// Ticks since the doors began to open.
    pub elapsed: u32,
    pub damaged: bool,
    /// The vehicle leaves through the roof.
    pub roof: bool,
}

/// Independent BibShape underlay (own canvas; never composited into `building_sprite`).
#[derive(Clone, Debug)]
struct BibLayer {
    shp: String,
    shadow_start: usize,
    /// Non-shadow body frames (1 → damaged stays on frame 0).
    body_frames: usize,
}

/// Ground factory door pair: both layers required or the plan omits doors entirely.
#[derive(Clone, Debug)]
struct FactoryDoorLayers {
    /// UnderDoorAnim — rear ground layer (behind the exiting vehicle).
    under: OverlayLayer,
    /// DeployingAnim — front door sheet; `factory_door(..., front=true)` adds Active…Four.
    deploying: OverlayLayer,
}

type TurretKit = Rc<RefCell<Option<super::VxlVehicleKit>>>;

#[derive(Debug)]
enum TurretArt {
    Voxel {
        gun: Box<mount::Gun>,
        no_hva: bool,
        kit: TurretKit,
    },
    Sheet {
        shp: String,
        frames: usize,
        shadow: usize,
        normal_light: bool,
    },
}

#[derive(Debug)]
struct TurretLayer {
    rotary: bool,
    recoil: [Stroke; 2],
    x: i32,
    y: i32,
    art: TurretArt,
}

#[derive(Clone, Copy, Debug, Default)]
struct Stroke {
    travel: u32,
    compress: u32,
    hold: u32,
    recover: u32,
}

impl Stroke {
    fn read(rules: &Ini, id: &str, name: &str) -> Self {
        let value =
            |suffix: &str| bounded_i32(rules.get(id, &format!("{name}{suffix}")), 0).max(0) as u32;
        Self {
            travel: value("Travel"),
            compress: value("CompressFrames"),
            hold: value("HoldFrames"),
            recover: value("RecoverFrames"),
        }
    }

    fn duration(self) -> u32 {
        if self.travel == 0 {
            0
        } else {
            self.compress + self.hold + self.recover
        }
    }

    fn shift(self, age: u32) -> u32 {
        let scale = |elapsed: u32, length: u32| {
            ((u64::from(self.travel) * u64::from(elapsed) + u64::from(length / 2))
                / u64::from(length)) as u32
        };
        if age >= self.duration() {
            0
        } else if age < self.compress {
            scale(age + 1, self.compress)
        } else if age < self.compress + self.hold {
            self.travel
        } else {
            scale(self.duration() - age - 1, self.recover)
        }
    }
}

#[derive(Default)]
pub(super) struct RecoilTracks(HashMap<u32, (u32, u32)>);

#[derive(Clone, Copy)]
struct TurretPose {
    hva: usize,
    frame: usize,
    pitch: i8,
    travel: [u32; 2],
}

impl BuildingPlan {
    fn doors(&self, door: DoorPose) -> Option<&FactoryDoorLayers> {
        if door.roof { &self.roof } else { &self.door }.as_ref()
    }

    pub(super) fn turret_kit(&self) -> Option<&TurretKit> {
        match &self.turret.as_ref()?.art {
            TurretArt::Voxel { kit, .. } => Some(kit),
            TurretArt::Sheet { .. } => None,
        }
    }
}

/// The first available building palette group is shared only by types
/// requesting that group. Selection follows registry order, never draw order.
pub(super) struct Scheme {
    name: String,
    pub(super) colors: super::Palette,
}

impl Scheme {
    pub(super) fn load(
        lib: &Library,
        rules: &Ini,
        art: &Ini,
        theater: &TheaterInfo,
    ) -> Option<Box<Self>> {
        let registry = rules.section("BuildingTypes")?;
        let requests: HashMap<_, _> = art
            .sections()
            .filter_map(|(section, fields)| {
                let (_, prefix) = fields
                    .iter()
                    .rev()
                    .find(|(key, _)| key.eq_ignore_ascii_case("Palette"))?;
                let prefix = prefix.trim();
                (!prefix.is_empty()).then(|| (section.to_ascii_lowercase(), prefix))
            })
            .collect();
        if requests.is_empty() {
            return None;
        }
        let images: HashMap<_, _> = rules
            .sections()
            .filter_map(|(section, fields)| {
                let (_, image) = fields
                    .iter()
                    .rev()
                    .find(|(key, _)| key.eq_ignore_ascii_case("Image"))?;
                let image = image.trim();
                (!image.is_empty()).then(|| (section.to_ascii_lowercase(), image))
            })
            .collect();
        registry.iter().find_map(|(_, id)| {
            let id = id.trim().to_ascii_lowercase();
            let image = images
                .get(&id)
                .map(|name| name.to_ascii_lowercase())
                .unwrap_or(id);
            let prefix = *requests.get(&image)?;
            let file = super::building_palette_file(prefix, &theater.ext);
            let colors = super::Palette::parse(&lib.read(&file).ok()?).ok()?;
            Some(Box::new(Self {
                name: prefix.to_owned(),
                colors,
            }))
        })
    }

    pub(super) fn matches(&self, art: &Ini, image: &str) -> bool {
        !flag_yes(art.get(image, "TerrainPalette"))
            && art
                .get(image, "Palette")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(&self.name))
    }
}

#[derive(Clone, Copy)]
pub(super) enum LayerPaint {
    Owner(super::Paint),
    Custom,
}

impl From<super::Paint> for LayerPaint {
    fn from(team: super::Paint) -> Self {
        Self::Owner(team)
    }
}

impl LayerPaint {
    pub(super) fn body(team: super::Paint, custom: bool) -> Self {
        if custom {
            Self::Custom
        } else {
            Self::Owner(team)
        }
    }
}

#[derive(Debug)]
pub(super) struct BuildingPlan {
    custom: bool,
    depth: depth::Profile,
    body_shp: String,
    body_shadow: usize,
    body_frames: usize,
    /// Optional BibShape apron; drawn by `building_bib`, not the body composite.
    bib: Option<BibLayer>,
    /// Buildup name from art; default Shadow=yes even without a subsection.
    buildup: Option<AnimVariant>,
    /// Construction-yard delivery crane; absent when art omits ProductionAnim.
    production: Option<OverlayLayer>,
    special: Option<OverlayLayer>,
    working: Option<OverlayLayer>,
    retract: Option<OverlayLayer>,
    retract_rear: Option<OverlayLayer>,
    /// Ground DeployingAnim + UnderDoorAnim; both must resolve or `None`.
    door: Option<FactoryDoorLayers>,
    roof: Option<FactoryDoorLayers>,
    turret: Option<TurretLayer>,
    overlays: Vec<OverlayLayer>,
    supply: Supply,
    /// `PoweredSpecial` of the type: a generator that shows a blackout.
    blackout: bool,
    /// Loaded and empty states use different Active layers.
    absorbs: bool,
}

pub(super) type BuildingPlanCache = HashMap<String, Option<Rc<BuildingPlan>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AnimTiming {
    start: usize,
    count: usize,
    rate: u32,
    reverse: bool,
    loop_count: i32,
}

/// The head has its own lifetime. Other layers keep the building clock.
#[derive(Clone, Copy)]
struct OverlayClock {
    tick: u32,
    speed: u32,
    /// Position of every looping slot. Previews without a unit run from tick zero.
    steps: Option<Steps>,
    servicing: bool,
    absorber: Option<(bool, Option<u32>)>,
    /// Position of a superweapon housing without a unit clock.
    housing: Option<&'static str>,
    head: Option<PrismHead>,
}

impl OverlayClock {
    fn frame(self, layer: &OverlayLayer, v: &AnimVariant) -> Option<usize> {
        if self.steps.is_none() {
            if standby_of(layer).is_some() {
                return None;
            }
            if layer.key.starts_with("SuperAnim") {
                return (self.housing == Some(layer.key)).then(|| v.cel(0));
            }
        }
        let mut age = self.tick;
        match (layer.key, self.absorber, self.head) {
            ("IdleAnim", ..) if self.servicing => return None,
            ("ActiveAnim" | "ActiveAnimTwo", Some((loaded, elapsed)), _) => {
                if loaded != (layer.key == "ActiveAnimTwo") {
                    return None;
                }
                age = elapsed.unwrap_or(age);
            }
            ("ActiveAnim", _, Some(PrismHead::Charging(_))) => return None,
            ("ActiveAnim", _, Some(PrismHead::Rotating(elapsed))) => age = elapsed,
            _ => {}
        }
        attachment_cel(layer, v, self.steps, age, self.speed)
    }
}

/// `None` when the layer is currently removed from its structure.
fn attachment_cel(
    layer: &OverlayLayer,
    v: &AnimVariant,
    steps: Option<Steps>,
    age: u32,
    speed: u32,
) -> Option<usize> {
    let step = match steps.and_then(|steps| steps.of(layer)) {
        Some(step) => step?,
        None => v.step_at(age, speed),
    };
    Some(v.cel(step))
}

impl Art {
    /// Bind the same theater-specific body control used by the compositor
    /// before creating the simulation. No pixel payload is needed here.
    pub(crate) fn construction_frames(
        lib: &Library,
        art: &Ini,
        theater: &str,
        art_name: &str,
        gate: bool,
    ) -> Option<u16> {
        let variant = resolve_buildup_variant(
            lib,
            art,
            &super::theater_info(theater),
            art.section(art_name),
            gate,
        )?;
        u16::try_from(variant.count).ok()
    }

    pub(crate) fn expire_recoil(&mut self, now: u32) {
        self.recoil
            .0
            .retain(|_, (start, end)| *start <= now && now < *end);
    }

    pub(crate) fn note_recoil(&mut self, lib: &Library, id: u32, tid: &str, tick: u32) {
        let Some(plan) = self.building_plan(lib, tid) else {
            return;
        };
        let Some(layer) = &plan.turret else { return };
        let duration = layer.recoil[0].duration().max(layer.recoil[1].duration());
        if duration != 0 {
            self.recoil
                .0
                .insert(id, (tick, tick.saturating_add(duration)));
        }
    }

    /// Multilayer building sprite (body + Idle/Active…, or Buildup-only).
    /// Finite ProductionAnim LoopCount completion restores Idle.
    /// `clock` names the structure whose attachments are drawn. A plain tick is a preview.
    /// Does not use the mobile walk-frame cap of 6.
    /// Cache keys use visible frame / damage / side / occupied / buildup / production — never raw tick.
    pub fn building_sprite(
        &mut self,
        lib: &Library,
        type_id: &str,
        owner: impl Into<super::Owner>,
        clock: impl Into<Playback>,
        pose: StructurePose<'_>,
    ) -> Option<(&Image, i32, i32)> {
        let tid = type_id.trim();
        if tid.is_empty() {
            return None;
        }
        let owner = owner.into();
        let team = owner.paint(self);
        let plan = self.building_plan(lib, tid)?;
        let at = clock.into();
        let tick = at.tick;
        let StructurePose {
            buildup, damaged, ..
        } = pose;

        let head = pose.head.filter(|phase| {
            buildup.is_none()
                && (!matches!(phase, PrismHead::Charging(_)) || plan.special.is_some())
        });
        let (facility, delta) = pose
            .facility
            .filter(|_| buildup.is_none())
            .map_or((None, (0, 0)), |(pose, delta)| (Some(pose), delta));
        let arm = match facility {
            Some(FacilityPose::Repair(active, age)) => service_layer(&plan, (active, age), damaged),
            _ => None,
        };
        let absorber = match facility {
            Some(FacilityPose::Absorber { loaded, elapsed }) => Some((loaded, elapsed)),
            _ => None,
        };
        let housing = match facility {
            Some(FacilityPose::SuperWeapon { open, .. }) => {
                Some(if open { "SuperAnimThree" } else { "SuperAnim" })
            }
            _ => None,
        };
        let clock = OverlayClock {
            tick,
            speed: self.animation_speed,
            steps: self.attachments.steps(at),
            head,
            servicing: arm.is_some(),
            absorber,
            housing,
        };
        let mut key = composite_key(tid, owner.side, clock, &pose, &plan);
        owner.tag_building(&mut key);
        if let Some(arm) = arm {
            use std::fmt::Write;
            let _ = write!(key, "|{}:{}", arm.layer.key, arm.frame);
        }
        let mut berth = None;
        let mut front = None;
        match facility {
            Some(FacilityPose::Berth {
                vehicle,
                hull,
                mount,
                elapsed,
                departing,
            }) => {
                let lowering = vehicle.is_none() || departing.is_some();
                use std::fmt::Write;
                // Two independent authored layers, one on each side of the hull.
                let choose = |layer| {
                    let variant = overlay_variant(layer, damaged);
                    let mut timing = timing_of(variant);
                    timing.loop_count = 1;
                    let frame = if lowering {
                        production_frame(timing, elapsed)?
                    } else {
                        anim_frame(timing, elapsed)
                    };
                    Some(layer.cel(variant, frame))
                };
                let (back, front_layer) = if lowering {
                    (&plan.retract_rear, &plan.retract)
                } else {
                    (&plan.working, &plan.special)
                };
                let rear = back.as_ref().and_then(choose);
                front = front_layer.as_ref().and_then(choose);
                let cels = [rear, front].map(|cel| cel.map(|cel| cel.frame));
                let _ = write!(
                    key,
                    "|berth:{lowering}:{delta:?}:{vehicle:?}:{hull}:{mount:?}:{cels:?}"
                );
                berth = Some(Berth {
                    vehicle,
                    offset: delta,
                    pose: super::SpritePose {
                        kind: super::KIND_VEHICLE,
                        owner,
                        facing: crate::motion::map_facing_from_yaw32(hull),
                        frame: 0,
                        turret_yaw32: mount.map(|p| p.0),
                        turret_model: mount.map_or(0, |p| p.1),
                        chassis_yaw32: Some(hull),
                        incline: Default::default(),
                        panicked: false,
                        stance: None,
                        idle: None,
                    },
                    rear,
                });
            }
            Some(FacilityPose::Recycle(elapsed)) => {
                if let Some(layer) = plan.special.as_ref() {
                    use std::fmt::Write;
                    let variant = overlay_variant(layer, damaged);
                    if let Some(frame) = production_frame(timing_of(variant), elapsed) {
                        let _ = write!(key, "|recycle:{frame}");
                        front = Some(layer.cel(variant, frame));
                    }
                }
            }
            _ => {}
        }
        let special = arm.or(front).or_else(|| {
            head.and_then(|phase| {
                use std::fmt::Write;
                let PrismHead::Charging(elapsed) = phase else {
                    return None;
                };
                let layer = plan.special.as_ref()?;
                let variant = overlay_variant(layer, damaged);
                let mut timing = timing_of(variant);
                timing.loop_count = 1;
                let frame = head_frame(timing, elapsed);
                let _ = write!(key, "|s{frame}");
                Some(layer.cel(variant, frame))
            })
        });
        let turret = plan
            .turret
            .as_ref()
            .filter(|_| buildup.is_none())
            .map(|layer| {
                use std::fmt::Write;
                let (id, yaw, age) = pose.mount.unwrap_or_default();
                let mut travel = [0, 0];
                if let Some(&(start, _)) = self.recoil.0.get(&id)
                    && let Some(age) = tick.checked_sub(start)
                {
                    travel = layer.recoil.map(|stroke| stroke.shift(age));
                }
                let pose = layer.pose(yaw, age, travel);
                let _ = write!(
                    key,
                    "|t{}:{}:{}:{}:{}",
                    pose.frame, pose.pitch, travel[0], travel[1], pose.hva
                );
                (layer, pose)
            });
        if !self.cache.contains_key(&key) {
            let parts = MovingParts {
                turret,
                special,
                berth,
            };
            let mut rendered = render_building(self, lib, &plan, team, clock, &pose, parts)?;
            if !rendered.image.has_relief() {
                plan.depth.bake(
                    &mut rendered,
                    self.building_relief.as_ref(),
                    buildup.is_some(),
                );
            }
            self.insert_cache(key.clone(), rendered);
        }
        let entry = self.cache.get(&key)?;
        Some((&entry.image, entry.ox, entry.oy))
    }

    /// Independent BibShape apron underlay (own canvas, Building anchor).
    /// Scene draws this before vehicles and the building body; never merged into
    /// `building_sprite` or hit tests. Missing BibShape / SHP → `None`.
    /// Frame is static: normal 0, damaged 1 when the non-shadow half has it.
    pub fn building_bib(
        &mut self,
        lib: &Library,
        type_id: &str,
        owner: impl Into<super::Owner>,
        damaged: bool,
    ) -> Option<(&Image, i32, i32)> {
        let tid = type_id.trim();
        if tid.is_empty() {
            return None;
        }
        let plan = self.building_plan(lib, tid)?;
        let bib = plan.bib.as_ref()?;
        let frame = bib_frame(damaged, bib.body_frames);
        let owner = owner.into();
        let mut key = bib_cache_key(&bib.shp, owner.side, damaged, frame, bib.shadow_start);
        owner.tag_building(&mut key);
        if !self.cache.contains_key(&key) {
            let team = owner.paint(self);
            let rendered = self.raster_shp(
                lib,
                &bib.shp,
                frame,
                bib.shadow_start,
                team,
                ShpAnchor::Building,
            )?;
            self.insert_cache(key.clone(), rendered);
        }
        let entry = self.cache.get(&key)?;
        Some((&entry.image, entry.ox, entry.oy))
    }

    /// Damaged overlay substitution when hp/max ≤ AudioVisual ConditionYellow (default 0.5).
    pub fn building_damaged(&self, hp: i32, max_hp: i32) -> bool {
        is_damaged(&self.rules, hp, max_hp)
    }

    /// The active exit selects a single rear/front layer pair for the entire delivery.
    /// Door sheets advance with the delivery, Active overlays on the front layer
    /// keep the clock of the structure. `front == false` returns
    /// UnderDoorAnim alone; `front == true` returns DeployingAnim composited with
    /// ActiveAnim…Four. Body and Idle are not drawn here — caller sandwiches the
    /// vehicle between the two layers and keeps Bib via `building_bib`.
    /// Missing either door art, or failure to rasterize either layer → `None` for
    /// both `front` values (caller falls back to the regular building sprite).
    pub fn factory_door(
        &mut self,
        lib: &Library,
        type_id: &str,
        owner: impl Into<super::Owner>,
        clock: impl Into<Playback>,
        door: DoorPose,
        front: bool,
    ) -> Option<(&Image, i32, i32)> {
        let tid = type_id.trim();
        if tid.is_empty() {
            return None;
        }
        let at = clock.into();
        let owner = owner.into();
        let side = owner.side;
        let team = owner.paint(self);
        let plan = self.building_plan(lib, tid)?;
        let doors = plan.doors(door)?;

        let clock = DoorClock {
            tick: at.tick,
            speed: self.animation_speed,
            steps: self.attachments.steps(at),
        };
        let mut under_key = factory_door_cache_key(tid, side, door, false, clock, &plan)?;
        let mut front_key = factory_door_cache_key(tid, side, door, true, clock, &plan)?;
        owner.tag_building(&mut under_key);
        owner.tag_building(&mut front_key);

        let need_under = !self.cache.contains_key(&under_key);
        let need_front = !self.cache.contains_key(&front_key);
        if need_under || need_front {
            let under = door_cel(&doors.under, door)
                .blit(self, lib, team)
                .map(layer_to_cached);
            let face = render_factory_door_front(self, lib, &plan, team, door, clock);
            match (under, face) {
                (Some(mut u), Some(mut f)) => {
                    if need_under {
                        plan.depth
                            .bake(&mut u, self.building_relief.as_ref(), false);
                        self.insert_cache(under_key.clone(), u);
                    }
                    if need_front {
                        if !f.image.has_relief() {
                            plan.depth
                                .bake(&mut f, self.building_relief.as_ref(), false);
                        }
                        self.insert_cache(front_key.clone(), f);
                    }
                }
                _ => {
                    // Either layer unusable → neither front nor under may be served.
                    self.cache.remove(&under_key);
                    self.cache.remove(&front_key);
                    return None;
                }
            }
        }

        let key = if front { &front_key } else { &under_key };
        let entry = self.cache.get(key)?;
        Some((&entry.image, entry.ox, entry.oy))
    }

    pub(crate) fn super_layer_key(
        &mut self,
        lib: &Library,
        unit: &rera21_match::battle::UnitDto,
        session: &rera21_match::battle::BattleSession,
    ) -> Option<(&'static str, bool)> {
        if session.buildup(unit.id).is_some() {
            return None;
        }
        let key = self.attachments.housing_layer(unit.id)?;
        let plan = self.building_plan(lib, unit.type_id.as_deref()?)?;
        let damaged = self.building_damaged(unit.hp, unit.max_hp.unwrap_or(unit.hp));
        let layer = plan.overlays.iter().find(|l| l.key == key)?;
        Some((key, damaged && layer.damaged.is_some()))
    }

    pub(crate) fn super_layer_name(&self, id: &str, key: &str, damaged: bool) -> Option<&str> {
        let name = resolve_art_section(&self.art_ini, &resolve_rules_image(&self.rules, id), id);
        if damaged {
            self.art_ini.get(&name, &format!("{key}Damaged"))
        } else {
            self.art_ini.get(&name, key)
        }
    }

    fn building_plan(&mut self, lib: &Library, type_id: &str) -> Option<Rc<BuildingPlan>> {
        let key = normalize_id(type_id);
        if let Some(hit) = self.building_plans.borrow().get(&key) {
            return hit.clone();
        }
        let plan = load_building_plan(
            lib,
            &self.rules,
            &self.art_ini,
            &self.theater,
            type_id,
            self.building_scheme.as_deref(),
        )
        .map(Rc::new);
        {
            let mut plans = self.building_plans.borrow_mut();
            if plans.len() >= META_CACHE_LIMIT {
                let victim = plans.keys().next().cloned();
                if let Some(v) = victim {
                    plans.remove(&v);
                }
            }
            plans.insert(key, plan.clone());
        }
        plan
    }
}

/// Composite cache key: side, damage, occupied, buildup/overlay/production visible frames — not absolute tick.
fn composite_key(
    type_id: &str,
    side: u8,
    clock: OverlayClock,
    pose: &StructurePose<'_>,
    plan: &BuildingPlan,
) -> String {
    let &StructurePose {
        damaged, occupied, ..
    } = pose;
    let mut key = format!(
        "b|{}|{}|{}|{}",
        normalize_id(type_id),
        side,
        damaged as u8,
        occupied as u8
    );
    if let Some((elapsed, total)) = pose.buildup {
        let frames = plan.buildup.as_ref().map(|b| b.count.max(1)).unwrap_or(1);
        let frame = buildup_frame(frames, elapsed, total);
        // Progress frame only — not raw elapsed/tick (avoids per-tick cache misses).
        key.push_str(&format!("|u{frame}"));
    } else {
        let prod_frame = playing_production_frame(plan, damaged, pose.delivery, clock.speed);
        for layer in &plan.overlays {
            if layer.key == "IdleAnim" && prod_frame.is_some() {
                // Production replaces Idle for this composite — omit idle frame from key.
                continue;
            }
            let v = overlay_draw_variant(layer, damaged, occupied);
            let Some(frame) = clock.frame(layer, v) else {
                continue;
            };
            key.push_str(&format!("|{}:{frame}", layer.key));
        }
        if let Some(frame) = prod_frame {
            key.push_str(&format!("|ProductionAnim:{frame}"));
        }
        let body_frame = building_body_frame(plan, damaged, occupied);
        key.push_str(&format!("|body:{body_frame}"));
    }
    key
}

/// Independent layer raster key (shared body across overlay frame changes).
fn layer_raster_key(shp: &str, frame: usize, shadow_start: usize, paint: usize) -> String {
    format!("L|{shp}|{frame}|{shadow_start}|{paint}")
}

fn timing_of(v: &AnimVariant) -> AnimTiming {
    AnimTiming {
        start: v.start,
        count: v.count.max(1),
        rate: v.rate,
        reverse: v.reverse,
        loop_count: v.loop_count,
    }
}

fn render_building(
    art: &mut Art,
    lib: &Library,
    plan: &BuildingPlan,
    team: super::Paint,
    clock: OverlayClock,
    pose: &StructurePose<'_>,
    moving: MovingParts<'_>,
) -> Option<CachedSprite> {
    let &StructurePose {
        damaged, occupied, ..
    } = pose;
    let body_paint = LayerPaint::body(team, plan.custom);
    // Buildup in progress: only buildup layer; missing art falls back to ready body.
    if let Some((elapsed, total)) = pose.buildup {
        if let Some(b) = plan.buildup.as_ref() {
            let frame = buildup_frame(b.count.max(1), elapsed, total);
            let mut layer = cached_layer_blit(art, lib, &b.shp, frame, b.shadow_start, body_paint)?;
            layer.normal_light = b.normal_light;
            return Some(layer_to_cached(layer));
        }
        // Missing buildup resource → ready body only (no overlays while "building").
        let body = cached_layer_blit(art, lib, &plan.body_shp, 0, plan.body_shadow, body_paint)?;
        return Some(layer_to_cached(body));
    }

    // Ready: body + IdleAnim (or ProductionAnim while delivering) + ActiveAnim…Four.
    // BibShape is drawn separately via `building_bib` (not composited here).
    // Ground factory doors are drawn via `factory_door`, not this composite.
    // Roof factory doors are not drawn here.
    let mut parts: Vec<LayerBlit> = Vec::new();
    let frame = building_body_frame(plan, damaged, occupied);
    let body = cached_layer_blit(
        art,
        lib,
        &plan.body_shp,
        frame,
        plan.body_shadow,
        body_paint,
    )?;
    parts.push(body);

    let prod_frame = playing_production_frame(plan, damaged, pose.delivery, clock.speed);
    let mut prod_pending = prod_frame.and_then(|frame| {
        let layer = plan.production.as_ref()?;
        let variant = overlay_draw_variant(layer, damaged, occupied);
        layer.cel(variant, frame).attach(art, lib, team)
    });

    for layer in &plan.overlays {
        if layer.key == "IdleAnim"
            && let Some(blit) = prod_pending.take()
        {
            // Delivery replaces Idle; Active layers stay.
            parts.push(blit);
            continue;
        }
        let variant = overlay_draw_variant(layer, damaged, occupied);
        let Some(frame) = clock.frame(layer, variant) else {
            continue;
        };
        // Missing optional overlay: skip (keep body / other layers).
        parts.extend(layer.cel(variant, frame).attach(art, lib, team));
    }
    // No IdleAnim slot: still draw production above body when delivering.
    if let Some(blit) = prod_pending {
        parts.insert(1.min(parts.len()), blit);
    }
    if let Some(berth) = moving.berth {
        parts.extend(berth.rear.and_then(|cel| cel.attach(art, lib, team)));
        if let Some(vehicle) = berth.vehicle
            && let Some((image, ox, oy)) = art.sprite_pose(lib, vehicle, berth.pose)
        {
            let (dx, dy) = berth.offset;
            parts.push(LayerBlit {
                animation: None,
                image: image.clone(),
                ox: ox + dx,
                oy: oy + BUILDING_TOP_DY + dy,
                normal_light: false,
            });
        }
    }
    parts.extend(moving.special.and_then(|cel| cel.attach(art, lib, team)));
    parts.extend(
        moving
            .turret
            .and_then(|(layer, pose)| layer.blit(art, lib, team, pose)),
    );

    Some(composite_structure(parts, art, plan))
}

fn service_layer(
    plan: &BuildingPlan,
    (active, age): (bool, u32),
    damaged: bool,
) -> Option<LayerCel<'_>> {
    let start = if active { &plan.special } else { &plan.retract };
    let mut age = age;
    if let Some(layer) = start {
        let variant = overlay_variant(layer, damaged);
        let timing = timing_of(variant);
        let hold = DEFAULT_RATE.div_ceil(timing.rate.max(1));
        let span = hold.saturating_mul(timing.count as u32);
        if timing.rate == 0 || age < span {
            return Some(layer.cel(variant, head_frame(timing, age)));
        }
        age -= span;
    }
    if !active {
        return None;
    }
    let layer = plan.working.as_ref()?;
    let variant = overlay_variant(layer, damaged);
    Some(layer.cel(variant, head_frame(timing_of(variant), age)))
}

/// Occupied shelters use body frame 2 when the sheet has it; else NORMAL (0).
fn building_body_frame(plan: &BuildingPlan, damaged: bool, occupied: bool) -> usize {
    if occupied {
        if plan.body_frames > 2 { 2 } else { 0 }
    } else if damaged && plan.body_frames > 1 {
        1
    } else {
        0
    }
}

/// Damaged art wins over garrisoned; missing art falls back to normal.
fn overlay_draw_variant(layer: &OverlayLayer, damaged: bool, occupied: bool) -> &AnimVariant {
    match layer.garrisoned.as_ref() {
        Some(garrisoned) if occupied && !damaged => garrisoned,
        _ => overlay_variant(layer, damaged),
    }
}

struct LayerBlit {
    image: Image,
    ox: i32,
    oy: i32,
    animation: Option<Attachment>,
    /// Propagate art `UseNormalLight` into the composite material plane.
    normal_light: bool,
}

#[derive(Clone, Copy)]
struct Attachment {
    z_adjust: i32,
    ground: Option<GroundOrder>,
}

#[derive(Clone, Copy)]
struct GroundOrder {
    inserted: i32,
    retained: i32,
}

impl LayerBlit {
    fn moved(mut self, x: i32, y: i32) -> Self {
        self.ox = self.ox.saturating_add(x);
        self.oy = self.oy.saturating_add(y);
        self
    }

    fn animation(mut self, layer: &OverlayLayer, variant: &AnimVariant) -> Self {
        let ground = variant.ground_sort.map(|initial| {
            // Inverse ground projection. Each axis is truncated separately.
            let (x, y) = (layer.x, layer.y * 2);
            let diagonal = (y + x) * 256 / 60 + (y - x) * 256 / 60;
            GroundOrder {
                inserted: diagonal + initial,
                retained: diagonal + layer.y_sort,
            }
        });
        self.animation = Some(Attachment {
            z_adjust: layer.z_adjust,
            ground,
        });
        self
    }

    fn ground_order(&self) -> Option<GroundOrder> {
        self.animation?.ground
    }
}

/// A ground animation enters the display list with its type adjustment.
/// The slot then supplies the retained sort value. Equal retained keys keep
/// their insertion order. Detached units and mounts are separate passes.
fn order_attachments(parts: &mut [LayerBlit]) {
    for i in 1..parts.len() {
        let Some(key) = parts[i].ground_order() else {
            continue;
        };
        let mut j = i;
        while j != 0
            && parts[j - 1].ground_order().is_some_and(|old| {
                old.retained > key.retained
                    || (old.retained == key.retained && old.retained > key.inserted)
            })
        {
            j -= 1;
        }
        if j < i {
            parts[j..=i].rotate_right(1);
        }
    }
}

/// Raster one SHP sheet frame; reuse Art sprite cache so static bodies are not re-parsed.
fn cached_layer_blit(
    art: &mut Art,
    lib: &Library,
    shp_name: &str,
    body: usize,
    shadow_start: usize,
    paint: impl Into<LayerPaint>,
) -> Option<LayerBlit> {
    let paint = paint.into();
    let key = match paint {
        LayerPaint::Owner(team) => layer_raster_key(shp_name, body, shadow_start, team.0),
        LayerPaint::Custom => format!("L|{shp_name}|{body}|{shadow_start}|custom"),
    };
    let blit = |sprite: &CachedSprite| LayerBlit {
        animation: None,
        image: sprite.image.clone(),
        ox: sprite.ox,
        oy: sprite.oy,
        normal_light: false,
    };
    if let Some(hit) = art.cache.get(&key) {
        return Some(blit(hit));
    }
    let sprite = art.raster_shp(
        lib,
        shp_name,
        body,
        shadow_start,
        paint,
        ShpAnchor::Building,
    )?;
    let layer = blit(&sprite);
    // The sheet is stored without the place of a layer, so every layer that
    // shows it shares one entry.
    art.insert_cache(key, sprite);
    Some(layer)
}

fn layer_to_cached(mut layer: LayerBlit) -> CachedSprite {
    if layer.normal_light {
        mark_body_unlit(&mut layer.image, true);
    }
    let bytes = layer.image.storage_bytes();
    CachedSprite {
        image: layer.image,
        ox: layer.ox,
        oy: layer.oy,
        bytes,
    }
}

/// During the final deployment cel, the unit underneath is already visible.
pub(super) fn overlay_unit((image, ox, oy): (&Image, i32, i32), top: CachedSprite) -> CachedSprite {
    composite_layers(vec![
        LayerBlit {
            animation: None,
            image: image.clone(),
            ox,
            oy,
            normal_light: false,
        },
        LayerBlit {
            animation: None,
            image: top.image,
            ox: top.ox,
            oy: top.oy,
            normal_light: false,
        },
    ])
}

fn composite_layers(parts: Vec<LayerBlit>) -> CachedSprite {
    if parts.is_empty() {
        let image = Image::new(1, 1, vec![0, 0, 0, 0]);
        let bytes = image.storage_bytes();
        return CachedSprite {
            image,
            ox: 0,
            oy: -BUILDING_TOP_DY,
            bytes,
        };
    }
    if parts.len() == 1 {
        return layer_to_cached(parts.into_iter().next().unwrap());
    }

    merge_layers(&parts)
}

fn composite_structure(mut parts: Vec<LayerBlit>, art: &Art, plan: &BuildingPlan) -> CachedSprite {
    if parts.len() < 2 {
        return composite_layers(parts);
    }
    order_attachments(&mut parts[1..]);
    let (ox, oy) = (parts[0].ox, parts[0].oy);
    let mut body = parts[0].image.clone();
    plan.depth
        .bake_image(&mut body, (ox, oy), art.building_relief.as_ref(), false);
    for layer in &mut parts[1..] {
        if let Some(place) = layer.animation {
            let offset = (layer.ox - ox, layer.oy - oy);
            layer.image.hide_behind(&body, offset, place.z_adjust);
        }
    }
    let mut sprite = merge_layers(&parts);
    plan.depth
        .bake(&mut sprite, art.building_relief.as_ref(), false);
    let offset = |p: &LayerBlit| (p.ox - sprite.ox, p.oy - sprite.oy);
    for layer in &parts[1..] {
        sprite.image.cache_layer_depth(
            &layer.image,
            offset(layer),
            layer.animation.map(|a| a.z_adjust),
            layer.ground_order().is_some(),
        );
    }
    sprite
        .image
        .restrict_wall(&parts[0].image, offset(&parts[0]));
    sprite
        .image
        .cache_casts(Some((&parts[0].image, offset(&parts[0]))));
    sprite.bytes = sprite.image.storage_bytes();
    sprite
}

fn merge_layers(parts: &[LayerBlit]) -> CachedSprite {
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for p in parts {
        min_x = min_x.min(p.ox);
        min_y = min_y.min(p.oy);
        max_x = max_x.max(p.ox.saturating_add(p.image.w as i32));
        max_y = max_y.max(p.oy.saturating_add(p.image.h as i32));
    }
    let width = (max_x.saturating_sub(min_x)).max(1) as usize;
    let height = (max_y.saturating_sub(min_y)).max(1) as usize;
    // Cap runaway composites.
    let width = width.min(MAX_CANVAS);
    let height = height.min(MAX_CANVAS);
    let mut image = Image::new(
        width,
        height,
        vec![0u8; width.saturating_mul(height).saturating_mul(4)],
    );

    // The first part is the body. An animation can grow the canvas without
    // moving the bottom of the crop used for depth.
    image.shp_bottom = parts[0].image.shp_bottom.map(|b| b + parts[0].oy - min_y);
    for p in parts {
        blit_image(
            &mut image,
            &p.image,
            p.ox.saturating_sub(min_x),
            p.oy.saturating_sub(min_y),
            p.normal_light,
        );
    }

    let bytes = image.storage_bytes();
    CachedSprite {
        image,
        ox: min_x,
        oy: min_y,
        bytes,
    }
}

/// Mark every opaque body pixel (skip soft shadows) as lit or unlit.
fn mark_body_unlit(image: &mut Image, unlit: bool) {
    for y in 0..image.h {
        for x in 0..image.w {
            let i = (y * image.w + x) * 4;
            let px = &image.pixels[i..i + 4];
            if px[3] == 0 || is_soft_shadow(px) {
                continue;
            }
            image.mark_unlit(x, y, unlit);
        }
    }
}

fn is_soft_shadow(px: &[u8]) -> bool {
    px.len() >= 4 && px[0] == 0 && px[1] == 0 && px[2] == 0 && px[3] > 0 && px[3] <= SHADOW_A
}

fn blit_image(out: &mut Image, src: &Image, dx: i32, dy: i32, normal_light: bool) {
    for y in 0..src.h {
        let oy = dy.saturating_add(y as i32);
        if oy < 0 || oy as usize >= out.h {
            continue;
        }
        for x in 0..src.w {
            let ox = dx.saturating_add(x as i32);
            if ox < 0 || ox as usize >= out.w {
                continue;
            }
            let si = (y * src.w + x) * 4;
            let a = src.pixels[si + 3];
            if a == 0 {
                continue;
            }
            let di = (oy as usize * out.w + ox as usize) * 4;
            // Later layers overwrite; soft shadows only fill empty.
            if a <= SHADOW_A && out.pixels[di + 3] != 0 {
                continue;
            }
            out.pixels[di] = src.pixels[si];
            out.pixels[di + 1] = src.pixels[si + 1];
            out.pixels[di + 2] = src.pixels[si + 2];
            out.pixels[di + 3] = a;
            // Covering lit body restores; unlit body opts out of ambient gain.
            if !is_soft_shadow(&src.pixels[si..si + 4]) {
                out.copy_material(di / 4, src, si / 4, normal_light);
            }
        }
    }
}

fn load_building_plan(
    lib: &Library,
    rules: &Ini,
    art_ini: &Ini,
    theater: &TheaterInfo,
    type_id: &str,
    scheme: Option<&Scheme>,
) -> Option<BuildingPlan> {
    let raw = type_id.trim();
    if raw.is_empty() {
        return None;
    }
    let rules_name = resolve_rules_image(rules, raw);
    let art_name = resolve_art_section(art_ini, &rules_name, raw);
    let image_stem = resolve_image_stem(art_ini, rules, &art_name, raw);
    if image_stem.is_empty() || eq_ignore(&image_stem, "none") || eq_ignore(&image_stem, "null") {
        return None;
    }
    let use_theater =
        flag_yes(art_ini.get(&art_name, "Theater")) || flag_yes(art_ini.get(&art_name, "theater"));
    let body_shp = resolve_shp(lib, &image_stem, use_theater, theater)?;
    let body_bytes = lib.read(&body_shp).ok()?;
    let body_parsed = rera21_assets::shp::Shp::parse(&body_bytes).ok()?;
    let frame_count = body_parsed.frame_count();
    let has_shadow =
        !flag_no(art_ini.get(&art_name, "Shadow")) && !flag_no(art_ini.get(&art_name, "HasShadow"));
    let body_shadow = if has_shadow && frame_count >= 2 && frame_count % 2 == 0 {
        frame_count / 2
    } else {
        0
    };
    let body_frames = if body_shadow > 0 {
        body_shadow
    } else {
        frame_count.max(1)
    };

    let section = art_ini.section(&art_name);
    let bib = resolve_bib_layer(lib, art_ini, theater, section, use_theater, has_shadow);
    let gate = flag_yes(rules.get(raw, "Gate"));
    let buildup = resolve_buildup_variant(lib, art_ini, theater, section, gate);
    let production = load_named_overlay_layer(lib, art_ini, theater, section, "ProductionAnim");
    let door = load_factory_door_layers(lib, art_ini, theater, section);
    let roof = load_factory_layers(
        lib,
        art_ini,
        theater,
        section,
        "UnderRoofDoorAnim",
        "RoofDeployingAnim",
    );

    let specs = layer_specs(section);
    let mut overlays = Vec::new();
    for spec in specs {
        let Some(normal) = load_anim_variant(lib, art_ini, theater, &spec.name, false) else {
            continue;
        };
        let damaged = if spec.damaged.is_empty() {
            None
        } else {
            load_anim_variant(lib, art_ini, theater, &spec.damaged, false)
        };
        let garrisoned = if spec.garrisoned.is_empty() {
            None
        } else {
            load_anim_variant(lib, art_ini, theater, &spec.garrisoned, false)
        };
        overlays.push(OverlayLayer {
            key: spec.key,
            x: spec.x,
            y: spec.y,
            z_adjust: spec.z_adjust,
            y_sort: spec.y_sort,
            normal,
            damaged,
            garrisoned,
            outage: spec.outage,
            blackout: spec.blackout,
        });
    }

    let (w, h, _) = super::resolve_building_shape(rules, art_ini, raw);
    Some(BuildingPlan {
        custom: scheme.is_some_and(|s| s.matches(art_ini, &rules_name)),
        depth: depth::Profile::read(section, (w, h)),
        body_shp,
        body_shadow,
        body_frames,
        bib,
        buildup,
        production,
        special: load_named_overlay_layer(lib, art_ini, theater, section, "SpecialAnim"),
        working: load_named_overlay_layer(lib, art_ini, theater, section, "SpecialAnimTwo"),
        retract: load_named_overlay_layer(lib, art_ini, theater, section, "SpecialAnimThree"),
        retract_rear: load_named_overlay_layer(lib, art_ini, theater, section, "SpecialAnimFour"),
        door,
        roof,
        turret: load_turret(lib, rules, art_ini, theater, raw, &art_name),
        overlays,
        supply: power_supply(rules, raw),
        blackout: flag_yes(rules.get(raw, "PoweredSpecial")),
        absorbs: flag_yes(rules.get(raw, "InfantryAbsorb")),
    })
}

/// Only a type that depends on power and draws some follows the grid.
fn power_supply(rules: &Ini, id: &str) -> Supply {
    let powered = flag_yes(rules.get(id, "Powered"));
    let draws = bounded_i32(rules.get(id, "Power"), 0) < 0;
    if powered && draws {
        Supply::Grid
    } else if flag_yes(rules.get(id, "NeedsEngineer")) {
        Supply::Commissioned
    } else if powered || draws {
        Supply::Switched
    } else {
        Supply::Constant
    }
}

fn load_turret(
    lib: &Library,
    rules: &Ini,
    art: &Ini,
    theater: &TheaterInfo,
    type_id: &str,
    art_id: &str,
) -> Option<TurretLayer> {
    if !flag_yes(rules.get(type_id, "Turret")) {
        return None;
    }
    let name = strip_shape_ext(&clean_name(rules.get(type_id, "TurretAnim"))?);
    let source = if flag_yes(rules.get(type_id, "TurretAnimIsVoxel")) {
        TurretArt::Voxel {
            gun: Box::new(mount::Gun::load(lib, rules, art, type_id, art_id, &name)?),
            no_hva: flag_yes(art.get(art_id, "NoHVA")),
            kit: Rc::default(),
        }
    } else {
        let config = resolve_anim_art_config(art, &name, false);
        let use_theater = config.use_theater || flag_yes(art.get(art_id, "Theater"));
        let shp = resolve_shp(lib, &config.image_stem, use_theater, theater)?;
        let bytes = lib.read(&shp).ok()?;
        let count = rera21_assets::shp::Shp::parse(&bytes).ok()?.frame_count();
        if count == 0 {
            return None;
        }
        let shadow = if config.has_shadow && count % 2 == 0 {
            count / 2
        } else {
            0
        };
        TurretArt::Sheet {
            shp,
            frames: count - shadow,
            shadow,
            normal_light: config.use_normal_light,
        }
    };
    let recoil = if flag_yes(rules.get(type_id, "TurretRecoil")) {
        [
            Stroke::read(rules, type_id, "Turret"),
            Stroke::read(rules, type_id, "Barrel"),
        ]
    } else {
        [Stroke::default(); 2]
    };
    Some(TurretLayer {
        rotary: flag_yes(rules.get(type_id, "IsGattling")),
        recoil,
        x: bounded_i32(rules.get(type_id, "TurretAnimX"), 0),
        y: bounded_i32(rules.get(type_id, "TurretAnimY"), 0),
        art: source,
    })
}

fn load_turret_kit(lib: &Library, gun: &mount::Gun, no_hva: bool) -> Option<super::VxlVehicleKit> {
    let part = |name: &str| {
        let hva = if no_hva {
            String::new()
        } else {
            format!("{name}.hva")
        };
        super::load_vxl_part(lib, &format!("{name}.vxl"), &hva)
    };
    let parts = gun
        .turret
        .iter()
        .chain(&gun.barrel)
        .map(|stem| part(stem))
        .collect::<Option<Vec<_>>>()?;
    let bytes = super::vxl_storage_bytes(&parts);
    Some(super::VxlVehicleKit { parts, bytes })
}

impl TurretLayer {
    fn pose(&self, yaw: u16, age: u32, travel: [u32; 2]) -> TurretPose {
        let frame = match &self.art {
            TurretArt::Voxel { .. } => usize::from(super::voxel_display_yaw(yaw)),
            TurretArt::Sheet { frames, .. } => {
                let turn = usize::from(super::YAW32_CIRCLE);
                ((usize::from(yaw) % turn * frames + turn / 2) / turn) % frames
            }
        };
        let pitch = match &self.art {
            TurretArt::Voxel { gun, .. } => gun.sample(frame, age, travel != [0, 0]),
            TurretArt::Sheet { .. } => 0,
        };
        let hva = match &self.art {
            TurretArt::Voxel { kit, .. } if self.rotary => kit
                .borrow()
                .as_ref()
                .map_or(age as usize, |kit| kit.animation_frame(age as usize)),
            _ => 0,
        };
        TurretPose {
            frame,
            pitch,
            travel,
            hva,
        }
    }

    fn blit(
        &self,
        art: &mut Art,
        lib: &Library,
        team: super::Paint,
        pose: TurretPose,
    ) -> Option<LayerBlit> {
        let TurretPose {
            frame,
            pitch,
            travel,
            hva,
        } = pose;
        match &self.art {
            TurretArt::Sheet {
                shp,
                shadow,
                normal_light,
                ..
            } => cached_layer_blit(art, lib, shp, frame, *shadow, team).map(|blit| LayerBlit {
                normal_light: *normal_light,
                ..blit.moved(self.x, self.y)
            }),
            TurretArt::Voxel { gun, no_hva, kit } => {
                let transform = gun.transform(pitch, travel);
                let key = format!(
                    "bt|{:?}|{:?}|{no_hva}|{}|{frame}|{hva}|{transform:?}",
                    gun.turret, gun.barrel, team.0,
                );
                if !art.cache.contains_key(&key) {
                    let temporary = if kit.borrow().is_none() {
                        let loaded = load_turret_kit(lib, gun, *no_hva)?;
                        art.install_vxl_kit(kit, loaded)
                    } else {
                        None
                    };
                    let resident = kit.borrow();
                    let model = temporary.as_ref().or(resident.as_ref())?;
                    // Both parts share one pivot and depth buffer. The building
                    // sheet already contains the shadow on the ground.
                    let plane = super::rasterize_voxel_parts(
                        &model.parts,
                        super::VoxelPalette {
                            colors: art.house_palettes.get(team.0)?,
                            pages: art.voxel_pages.as_ref(),
                        },
                        super::yaw32_to_rad(frame as u16),
                        Default::default(),
                        hva,
                        super::VoxelPass::Mount(transform),
                    )?;
                    art.insert_cache(key.clone(), plane.sprite());
                }
                let sprite = art.cache.get(&key)?;
                Some(LayerBlit {
                    animation: None,
                    image: sprite.image.clone(),
                    ox: sprite.ox.saturating_add(self.x),
                    // A voxel has its own pivot, unlike the centered SHP canvas.
                    // Both mounts are relative to the top vertex of the first tile.
                    oy: sprite
                        .oy
                        .saturating_add(self.y)
                        .saturating_sub(BUILDING_TOP_DY),
                    normal_light: false,
                })
            }
        }
    }
}

/// BibShape underlay metadata: parent Theater / Shadow, optional Image redirect stem.
fn resolve_bib_layer(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    section: Option<&[(String, String)]>,
    parent_use_theater: bool,
    parent_has_shadow: bool,
) -> Option<BibLayer> {
    let raw = clean_name(section_get(section, "BibShape"))?;
    let authored = strip_shape_ext(&raw);
    if authored.is_empty() || eq_ignore(&authored, "none") || eq_ignore(&authored, "null") {
        return None;
    }
    let image_stem = resolve_bib_image_stem(art_ini, &authored);
    let shp = resolve_shp(lib, &image_stem, parent_use_theater, theater)?;
    let bytes = lib.read(&shp).ok()?;
    let parsed = rera21_assets::shp::Shp::parse(&bytes).ok()?;
    let frame_count = parsed.frame_count();
    let shadow_start = if parent_has_shadow && frame_count >= 2 && frame_count % 2 == 0 {
        frame_count / 2
    } else {
        0
    };
    let body_frames = if shadow_start > 0 {
        shadow_start
    } else {
        frame_count.max(1)
    };
    Some(BibLayer {
        shp,
        shadow_start,
        body_frames,
    })
}

/// Follow BibShape art subsection `Image=` redirects; missing subsection keeps the stem.
fn resolve_bib_image_stem(art_ini: &Ini, authored: &str) -> String {
    let mut stem = strip_shape_ext(authored);
    if stem.is_empty() {
        return stem;
    }
    let mut visited = HashSet::new();

    loop {
        let key = stem.to_ascii_lowercase();
        if !visited.insert(key) {
            break;
        }

        let Some(section) = art_ini.section(&stem) else {
            break;
        };

        // section_get already matches Image keys case-insensitively.
        let image = section_get(Some(section), "Image")
            .map(str::trim)
            .unwrap_or("");
        if image.is_empty() || eq_ignore(image, "none") || eq_ignore(image, "null") {
            break;
        }
        let next = strip_shape_ext(image);
        if next.is_empty() || next.eq_ignore_ascii_case(&stem) {
            if !next.is_empty() {
                stem = next;
            }
            break;
        }
        stem = next;
    }
    stem
}

fn strip_shape_ext(name: &str) -> String {
    let name = name.trim();
    if let Some((stem, ext)) = name.rsplit_once('.')
        && (ext.eq_ignore_ascii_case("shp") || ext.eq_ignore_ascii_case("vxl"))
    {
        return stem.to_string();
    }
    name.to_string()
}

/// Static bib body frame: damaged uses 1 only when the non-shadow half has it.
fn bib_frame(damaged: bool, body_frames: usize) -> usize {
    if damaged && body_frames > 1 { 1 } else { 0 }
}

/// Cache key: side + damage + asset + frame (+ shadow half for raster identity).
fn bib_cache_key(shp: &str, side: u8, damaged: bool, frame: usize, shadow_start: usize) -> String {
    format!(
        "bib|{}|{}|{}|{}|{}",
        shp, side, damaged as u8, frame, shadow_start
    )
}

/// Optional named overlay (+ Damaged / X / Y) from the building art section.
fn load_named_overlay_layer(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    section: Option<&[(String, String)]>,
    key: &'static str,
) -> Option<OverlayLayer> {
    let name = clean_name(section_get(section, key))?;
    let intro = matches!(key, "SpecialAnim" | "SpecialAnimTwo");
    let normal = load_anim_variant(lib, art_ini, theater, &name, intro)?;
    let damaged_name =
        clean_name(section_get(section, &format!("{key}Damaged"))).unwrap_or_default();
    let damaged = if damaged_name.is_empty() {
        None
    } else {
        load_anim_variant(lib, art_ini, theater, &damaged_name, intro)
    };
    Some(OverlayLayer {
        key,
        x: bounded_i32(section_get(section, &format!("{key}X")), 0),
        y: bounded_i32(section_get(section, &format!("{key}Y")), 0),
        z_adjust: bounded_i32(section_get(section, &format!("{key}ZAdjust")), 0),
        y_sort: bounded_i32(section_get(section, &format!("{key}YSort")), 0),
        normal,
        damaged,
        garrisoned: None,
        outage: Outage::Hold,
        blackout: false,
    })
}

/// Ground factory doors require both DeployingAnim and UnderDoorAnim with resolvable SHP.
fn load_factory_door_layers(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    section: Option<&[(String, String)]>,
) -> Option<FactoryDoorLayers> {
    load_factory_layers(
        lib,
        art_ini,
        theater,
        section,
        "UnderDoorAnim",
        "DeployingAnim",
    )
}

fn load_factory_layers(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    section: Option<&[(String, String)]>,
    rear: &'static str,
    front: &'static str,
) -> Option<FactoryDoorLayers> {
    let under = load_named_overlay_layer(lib, art_ini, theater, section, rear)?;
    let deploying = load_named_overlay_layer(lib, art_ini, theater, section, front)?;
    Some(FactoryDoorLayers { under, deploying })
}

/// Visible door-sheet frame of a delivery (holds last on finite LoopCount).
fn door_cel(layer: &OverlayLayer, door: DoorPose) -> LayerCel<'_> {
    let variant = overlay_variant(layer, door.damaged);
    layer.cel(variant, anim_frame(timing_of(variant), door.elapsed))
}

fn overlay_variant(layer: &OverlayLayer, damaged: bool) -> &AnimVariant {
    if damaged {
        layer.damaged.as_ref().unwrap_or(&layer.normal)
    } else {
        &layer.normal
    }
}

/// Active attachments keep their regular clock when drawn over the door.
#[derive(Clone, Copy)]
struct DoorClock {
    tick: u32,
    speed: u32,
    steps: Option<Steps>,
}

impl DoorClock {
    fn cel(self, layer: &OverlayLayer, damaged: bool) -> Option<LayerCel<'_>> {
        let variant = overlay_variant(layer, damaged);
        let frame = attachment_cel(layer, variant, self.steps, self.tick, self.speed)?;
        Some(layer.cel(variant, frame))
    }
}

/// Cache key for one factory-door canvas: visible frames only — never raw tick/elapsed.
fn factory_door_cache_key(
    type_id: &str,
    side: u8,
    door: DoorPose,
    front: bool,
    clock: DoorClock,
    plan: &BuildingPlan,
) -> Option<String> {
    let doors = plan.doors(door)?;
    let mut key = format!(
        "fd|{}|{}|{}|{}",
        normalize_id(type_id),
        side,
        door.damaged as u8,
        front as u8
    );
    if front {
        let deploy = door_cel(&doors.deploying, door).frame;
        key.push_str(&format!("|{}:{deploy}", doors.deploying.key));
        for layer in &plan.overlays {
            if !ACTIVE_LAYER_KEYS.contains(&layer.key) {
                continue;
            }
            if let Some(cel) = clock.cel(layer, door.damaged) {
                key.push_str(&format!("|{}:{}", layer.key, cel.frame));
            }
        }
    } else {
        let under = door_cel(&doors.under, door).frame;
        key.push_str(&format!("|{}:{under}", doors.under.key));
    }
    Some(key)
}

fn render_factory_door_front(
    art: &mut Art,
    lib: &Library,
    plan: &BuildingPlan,
    team: super::Paint,
    door: DoorPose,
    clock: DoorClock,
) -> Option<CachedSprite> {
    let doors = plan.doors(door)?;
    let mut parts = vec![door_cel(&doors.deploying, door).blit(art, lib, team)?];
    for layer in &plan.overlays {
        if !ACTIVE_LAYER_KEYS.contains(&layer.key) {
            continue;
        }
        let cel = clock.cel(layer, door.damaged);
        parts.extend(cel.and_then(|cel| cel.attach(art, lib, team)));
    }

    Some(composite_structure(parts, art, plan))
}

/// Visible production frame while delivering, or `None` when idle / finished / missing art.
fn playing_production_frame(
    plan: &BuildingPlan,
    damaged: bool,
    delivery: Option<u32>,
    speed: u32,
) -> Option<usize> {
    let elapsed = delivery?;
    let layer = plan.production.as_ref()?;
    let v = overlay_variant(layer, damaged);
    if v.normalized {
        production_step(timing_of(v), v.normalized_step(elapsed, speed))
    } else {
        production_frame(timing_of(v), elapsed)
    }
}

fn normalized_interval(rate: u32, speed: u32) -> u32 {
    super::normalized_delay(900u32.checked_div(rate).unwrap_or(0), speed)
}

fn resolve_buildup_variant(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    section: Option<&[(String, String)]>,
    gate: bool,
) -> Option<AnimVariant> {
    let name = clean_name(section_get(section, "Buildup"))?;
    let cfg = resolve_anim_art_config(art_ini, &name, true);
    let shp = resolve_shp(lib, &cfg.image_stem, cfg.use_theater, theater)?;
    let (header, len) = lib.sprite_header(&shp)?;
    let (_, _, frames) = rera21_assets::shp::Shp::sheet_info(&header, len).ok()?;
    // A gate's opening stages occupy only the first part of its body.
    // The shadow half still starts after the entire body sheet.
    let shadow_start = if cfg.has_shadow && frames >= 2 && frames % 2 == 0 {
        frames / 2
    } else {
        0
    };
    let body = if shadow_start == 0 {
        frames
    } else {
        shadow_start
    };
    let count = if gate {
        section_get(section, "GateStages")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(9)
            .saturating_add(1)
            .min(body)
    } else {
        body
    };
    Some(AnimVariant {
        ground_sort: None,
        shp,
        shadow_start,
        lead: 0,
        start: 0,
        count,
        rate: cfg.rate,
        reverse: false,
        loop_count: 1,
        normalized: flag_yes(art_ini.get(&name, "Normalized")),
        normal_light: cfg.use_normal_light,
    })
}

fn load_anim_variant(
    lib: &Library,
    art_ini: &Ini,
    theater: &TheaterInfo,
    active_name: &str,
    include_intro: bool,
) -> Option<AnimVariant> {
    let cfg = resolve_anim_art_config(art_ini, active_name, false);
    let shp = resolve_shp(lib, &cfg.image_stem, cfg.use_theater, theater)?;
    let bytes = lib.read(&shp).ok()?;
    let parsed = rera21_assets::shp::Shp::parse(&bytes).ok()?;
    let frame_count = parsed.frame_count();
    let shadow_start = if cfg.has_shadow && frame_count >= 2 && frame_count % 2 == 0 {
        frame_count / 2
    } else {
        0
    };
    let body_count = if shadow_start > 0 {
        shadow_start
    } else {
        frame_count
    };
    let mut range = resolve_anim_frame_range(&cfg, body_count.max(1));
    // A deployment with a single-frame hold enters at Start, not LoopStart.
    if include_intro
        && range.count == 1
        && let Some(first) = cfg.start
    {
        let start = (first.max(0) as usize).min(range.start);
        range.count += range.start - start;
        range.start = start;
    }
    Some(AnimVariant {
        ground_sort: art_ini
            .get(active_name, "Layer")
            .filter(|v| v.trim().eq_ignore_ascii_case("ground"))
            .map(|_| bounded_i32(art_ini.get(active_name, "YSortAdjust"), 0)),
        shp,
        shadow_start,
        // The unset first cel is zero, also for a sheet repeated from a later one.
        lead: if cfg.reverse || include_intro || cfg.loop_start.is_none() {
            0
        } else {
            range
                .start
                .saturating_sub(cfg.start.unwrap_or(0).max(0) as usize)
        },
        start: range.start,
        count: range.count,
        rate: cfg.rate,
        reverse: cfg.reverse,
        loop_count: cfg.loop_count,
        normalized: flag_yes(art_ini.get(active_name, "Normalized")),
        normal_light: cfg.use_normal_light,
    })
}

#[derive(Clone, Debug)]
struct AnimArtConfig {
    image_stem: String,
    use_theater: bool,
    has_shadow: bool,
    start: Option<i32>,
    end: Option<i32>,
    loop_start: Option<i32>,
    loop_end: Option<i32>,
    rate: u32,
    reverse: bool,
    loop_count: i32,
    /// UseNormalLight=yes → layer body pixels skip building ambient gain.
    use_normal_light: bool,
}

fn resolve_anim_art_config(
    art_ini: &Ini,
    active_name: &str,
    default_shadow: bool,
) -> AnimArtConfig {
    let original = active_name.trim();
    let mut visited = HashSet::new();
    let mut name = original.to_string();
    let mut image_stem = original.to_string();
    let mut use_theater = false;
    let mut has_shadow = default_shadow;
    let mut start = None;
    let mut end = None;
    let mut loop_start = None;
    let mut loop_end = None;
    let mut rate = DEFAULT_RATE;
    let mut reverse = false;
    let mut loop_count: i32 = -1; // building overlays typically loop; art may override
    // Image redirects select artwork. The animation owns the lighting flag.
    let use_normal_light = flag_yes(art_ini.get(original, "UseNormalLight"));
    let mut sections = Vec::new();

    while !name.is_empty() && visited.insert(name.to_ascii_lowercase()) {
        let Some(section) = art_ini.section(&name) else {
            break;
        };
        sections.push(section);
        let image = section_get(Some(section), "Image")
            .or_else(|| section_get(Some(section), "image"))
            .map(str::trim)
            .unwrap_or("");
        if image.is_empty() || eq_ignore(image, "none") || eq_ignore(image, "null") {
            break;
        }
        image_stem = image
            .trim_end_matches(".shp")
            .trim_end_matches(".SHP")
            .to_string();
        if image_stem.eq_ignore_ascii_case(&name) {
            break;
        }
        if art_ini.section(&image_stem).is_none() {
            break;
        }
        name = image_stem.clone();
    }

    // Shared sheets supply defaults. The selected overlay owns its frame
    // range and can override the animation that names the underlying image.
    for section in sections.into_iter().rev() {
        if flag_yes(section_get(Some(section), "Theater"))
            || flag_yes(section_get(Some(section), "theater"))
        {
            use_theater = true;
        } else if flag_no(section_get(Some(section), "Theater"))
            || flag_no(section_get(Some(section), "theater"))
        {
            use_theater = false;
        }

        if flag_yes(section_get(Some(section), "Shadow"))
            || flag_yes(section_get(Some(section), "HasShadow"))
            || flag_yes(section_get(Some(section), "shadow"))
        {
            has_shadow = true;
        } else if flag_no(section_get(Some(section), "Shadow"))
            || flag_no(section_get(Some(section), "HasShadow"))
            || flag_no(section_get(Some(section), "shadow"))
        {
            has_shadow = false;
        }

        if flag_yes(section_get(Some(section), "Reverse"))
            || flag_yes(section_get(Some(section), "reverse"))
        {
            reverse = true;
        } else if flag_no(section_get(Some(section), "Reverse"))
            || flag_no(section_get(Some(section), "reverse"))
        {
            reverse = false;
        }

        if let Some(v) = parse_optional_i32(section_get(Some(section), "Start")) {
            start = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_get(Some(section), "End")) {
            end = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_get(Some(section), "LoopStart")) {
            loop_start = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_get(Some(section), "LoopEnd")) {
            loop_end = Some(v);
        }
        if let Some(v) = parse_optional_i32(section_get(Some(section), "LoopCount")) {
            loop_count = v;
        }
        if let Some(r) = parse_optional_i32(section_get(Some(section), "Rate")) {
            rate = r.max(0) as u32;
        }
    }

    AnimArtConfig {
        image_stem,
        use_theater,
        has_shadow,
        start,
        end,
        loop_start,
        loop_end,
        rate,
        reverse,
        loop_count,
        use_normal_light,
    }
}

fn resolve_anim_frame_range(cfg: &AnimArtConfig, body_count: usize) -> AnimTiming {
    let limit = body_count.max(1);
    let mut start = 0usize;
    let mut last = limit - 1;

    if cfg.reverse
        && let (Some(first), Some(end)) = (cfg.start, cfg.loop_end)
    {
        // A reversed sequence counts back from a relative final frame. The
        // shared sheet's forward hold frame is not a new loop start.
        start = first.max(0) as usize;
        last = start.saturating_add(end.max(0) as usize);
    } else if cfg.loop_start.is_some() || cfg.loop_end.is_some() {
        start = cfg.loop_start.or(cfg.start).unwrap_or(0).max(0) as usize;
        if let Some(le) = cfg.loop_end {
            last = (le - 1).max(0) as usize;
        } else if let Some(e) = cfg.end {
            last = e.max(0) as usize;
        }
    } else if cfg.start.is_some() || cfg.end.is_some() {
        start = cfg.start.unwrap_or(0).max(0) as usize;
        if let Some(cels) = cfg.end {
            // `End` counts the cels played from `Start`. The damaged half of
            // a sheet often names a larger number and stops with the sheet.
            last = start.saturating_add(cels.max(1) as usize - 1);
        }
    }

    start = start.min(limit - 1);
    last = last.clamp(start, limit - 1);
    AnimTiming {
        start,
        count: (last - start + 1).max(1),
        rate: cfg.rate,
        reverse: cfg.reverse,
        loop_count: cfg.loop_count,
    }
}

/// Collect Idle/Active overlay specs from a building art section.
fn layer_specs(section: Option<&[(String, String)]>) -> Vec<LayerSpec> {
    let mut out = Vec::new();
    for key in LAYER_KEYS {
        let name = match clean_name(section_get(section, key)) {
            Some(n) => n,
            None => continue,
        };
        let damaged =
            clean_name(section_get(section, &format!("{key}Damaged"))).unwrap_or_default();
        let garrisoned =
            clean_name(section_get(section, &format!("{key}Garrisoned"))).unwrap_or_default();
        let x = bounded_i32(section_get(section, &format!("{key}X")), 0);
        let y = bounded_i32(section_get(section, &format!("{key}Y")), 0);
        out.push(LayerSpec {
            key,
            name,
            damaged,
            garrisoned,
            x,
            y,
            z_adjust: bounded_i32(section_get(section, &format!("{key}ZAdjust")), 0),
            y_sort: bounded_i32(section_get(section, &format!("{key}YSort")), 0),
            outage: Outage::read(section, key),
            blackout: read_bool_flag(section_get(section, &format!("{key}PoweredSpecial")), false),
        });
    }
    out
}

fn read_bool_flag(raw: Option<&str>, fallback: bool) -> bool {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    if eq_ignore(s, "yes") || eq_ignore(s, "true") || s == "1" || eq_ignore(s, "on") {
        true
    } else if eq_ignore(s, "no") || eq_ignore(s, "false") || s == "0" || eq_ignore(s, "off") {
        false
    } else {
        fallback
    }
}

/// Each head frame holds for a whole number of simulation visits. Fractional
/// visits do not carry over into the next frame or a replacement animation.
fn head_frame(timing: AnimTiming, age: u32) -> usize {
    let steps = if timing.rate == 0 {
        0
    } else {
        age / DEFAULT_RATE.div_ceil(timing.rate)
    };
    frame_at_step(timing, steps)
}

/// Absolute SHP frame for a looping / finite layer from battle `tick` (not wall clock).
fn anim_frame(timing: AnimTiming, tick: u32) -> usize {
    let steps = (u64::from(tick) * u64::from(timing.rate) / u64::from(DEFAULT_RATE)) as u32;
    frame_at_step(timing, steps)
}

fn frame_at_step(timing: AnimTiming, steps: u32) -> usize {
    let start = timing.start;
    let count = timing.count.max(1);
    let reverse = timing.reverse;
    let loop_count = timing.loop_count;
    let rel = if loop_count < 0 {
        (steps as usize) % count
    } else if loop_count == 0 {
        0
    } else {
        let total = (loop_count as u32).saturating_mul(count as u32);
        if total == 0 {
            0
        } else if steps >= total {
            count - 1
        } else {
            (steps as usize) % count
        }
    };

    let frame = if reverse {
        start + count - 1 - rel
    } else {
        start + rel
    };
    frame.clamp(start, start + count - 1)
}

/// Production delivery frame from sim `elapsed` ticks (`Rate*elapsed/900`).
/// Finite `LoopCount` completion returns `None` so Idle resumes (no last-frame hold).
fn production_frame(timing: AnimTiming, elapsed: u32) -> Option<usize> {
    let steps = (u64::from(elapsed) * u64::from(timing.rate) / 900).min(u64::from(u32::MAX));
    production_step(timing, steps as u32)
}

fn production_step(timing: AnimTiming, steps: u32) -> Option<usize> {
    let start = timing.start;
    let count = timing.count.max(1);
    let reverse = timing.reverse;
    let loop_count = timing.loop_count;
    let rel = if loop_count < 0 {
        (steps as usize) % count
    } else if loop_count == 0 {
        0
    } else {
        let total = (loop_count as u32).saturating_mul(count as u32);
        if total == 0 || steps >= total {
            return None;
        }
        (steps as usize) % count
    };

    let frame = if reverse {
        start + count - 1 - rel
    } else {
        start + rel
    };
    Some(frame.clamp(start, start + count - 1))
}

/// The match supplies the body clock after its first mission visit. Clamp
/// for rules-only sessions that supply a nominal duration without a sheet.
fn buildup_frame(frame_count: usize, elapsed: u32, total: u32) -> usize {
    let frames = frame_count.max(1);
    if elapsed >= total {
        return frames - 1;
    }
    let ticks_per_frame = (total as usize / frames).max(1);
    (elapsed as usize / ticks_per_frame).min(frames - 1)
}

fn is_damaged(rules: &Ini, hp: i32, max_hp: i32) -> bool {
    is_damaged_at(condition_yellow(rules), hp, max_hp)
}

fn condition_yellow(rules: &Ini) -> f64 {
    parse_ratio(
        rules
            .get("AudioVisual", "ConditionYellow")
            .or_else(|| rules.get("AudioVisual", "conditionYellow")),
        0.5,
    )
}

fn is_damaged_at(yellow: f64, hp: i32, max_hp: i32) -> bool {
    hp > 0 && max_hp > 0 && f64::from(hp) / f64::from(max_hp) <= yellow
}

/// Neutral side-3 tint from rules `[Colors] LightGrey` HSV (0..255). Falls back to 0,0,240.
pub(super) fn light_grey_rgb(rules: &Ini) -> [u8; 3] {
    let raw = rules
        .get("Colors", "LightGrey")
        .or_else(|| rules.get("Colors", "LightGray"))
        .unwrap_or("0,0,240");
    hsv_to_rgb(raw).unwrap_or(DEFAULT_NEUTRAL)
}

pub(super) fn hsv_to_rgb(text: &str) -> Option<[u8; 3]> {
    let mut parts = text.split(',').map(|s| s.trim());
    let h = parts.next()?.parse::<f64>().ok()?;
    let s = parts.next()?.parse::<f64>().ok()?;
    let v = parts.next()?.parse::<f64>().ok()?;
    Some(hsv255_to_rgb(h, s, v))
}

fn hsv255_to_rgb(hue: f64, saturation: f64, value: f64) -> [u8; 3] {
    let mut hue = ((hue / 255.0) * 360.0) % 360.0;
    if hue < 0.0 {
        hue += 360.0;
    }
    let value = value / 255.0;
    let saturation = saturation / 255.0;
    let (r, g, b) = if saturation == 0.0 {
        (value, value, value)
    } else {
        let sector = hue / 60.0;
        let sector_index = sector.floor() as i32;
        let sector_fraction = sector - sector_index as f64;
        let p = value * (1.0 - saturation);
        let q = value * (1.0 - saturation * sector_fraction);
        let t = value * (1.0 - saturation * (1.0 - sector_fraction));
        match sector_index {
            0 => (value, t, p),
            1 => (q, value, p),
            2 => (p, value, t),
            3 => (p, q, value),
            4 => (t, p, value),
            _ => (value, p, q),
        }
    };
    [
        (255.0 * r).floor().clamp(0.0, 255.0) as u8,
        (255.0 * g).floor().clamp(0.0, 255.0) as u8,
        (255.0 * b).floor().clamp(0.0, 255.0) as u8,
    ]
}

fn section_get<'a>(section: Option<&'a [(String, String)]>, key: &str) -> Option<&'a str> {
    let entries = section?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn clean_name(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || eq_ignore(s, "none") || eq_ignore(s, "null") || eq_ignore(s, "<none>") {
        return None;
    }
    Some(s.to_string())
}

fn bounded_i32(raw: Option<&str>, fallback: i32) -> i32 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    let Ok(n) = s.parse::<f64>() else {
        return fallback;
    };
    if !n.is_finite() {
        return fallback;
    }
    let n = n.trunc() as i64;
    n.clamp(-NUM_BOUND as i64, NUM_BOUND as i64) as i32
}

fn parse_optional_i32(raw: Option<&str>) -> Option<i32> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().map(|n| n.trunc() as i32)
}

fn parse_ratio(raw: Option<&str>, fallback: f64) -> f64 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback;
    };
    match s.parse::<f64>() {
        Ok(n) if n.is_finite() && (0.0..=1.0).contains(&n) => n,
        _ => fallback,
    }
}

/// Expose timing constructor for tests.
#[cfg(test)]
fn timing(start: usize, count: usize, rate: u32, reverse: bool, loop_count: i32) -> AnimTiming {
    AnimTiming {
        start,
        count,
        rate,
        reverse,
        loop_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::as_pixels;
    use rera21_assets::pal::Palette;
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};

    fn door_clock(tick: u32) -> DoorClock {
        DoorClock {
            tick,
            speed: 3,
            steps: None,
        }
    }

    fn building_cache_key(
        type_id: &str,
        side: u8,
        tick: u32,
        pose: &StructurePose<'_>,
        plan: &BuildingPlan,
    ) -> String {
        let clock = OverlayClock {
            tick,
            speed: 3,
            head: None,
            servicing: false,
            absorber: None,
            housing: None,
            steps: None,
        };
        composite_key(type_id, side, clock, pose, plan)
    }

    #[test]
    fn reverse_wall_plays_the_whole_sheet_interval_before_disappearing() {
        let ini = Ini::parse(b"[UP]\nStart=0\nLoopStart=9\nLoopEnd=10\n[DOWN]\nImage=UP\nReverse=yes\nStart=10\nLoopEnd=9\nRate=440\n").unwrap();
        let cfg = resolve_anim_art_config(&ini, "DOWN", false);
        let mut timing = resolve_anim_frame_range(&cfg, 20);
        timing.loop_count = 1;
        assert_eq!(production_frame(timing, 0), Some(19));
        assert_eq!(production_frame(timing, 12), Some(14));
        assert_eq!(production_frame(timing, 21), None);
    }

    #[test]
    fn anim_frame_default_rate_one_per_tick_and_stays_in_range() {
        assert_eq!(anim_frame(timing(2, 4, DEFAULT_RATE, false, -1), 0), 2);
        assert_eq!(anim_frame(timing(2, 4, DEFAULT_RATE, false, -1), 1), 3);
        assert_eq!(anim_frame(timing(2, 4, DEFAULT_RATE, false, -1), 3), 5);
        assert_eq!(anim_frame(timing(2, 4, DEFAULT_RATE, false, -1), 4), 2);
        assert_eq!(anim_frame(timing(0, 1, DEFAULT_RATE, false, -1), 5), 0);
    }

    #[test]
    fn anim_frame_rate_reverse_and_finite_loop() {
        // rate 450 → half speed
        assert_eq!(anim_frame(timing(0, 3, 450, false, -1), 0), 0);
        assert_eq!(anim_frame(timing(0, 3, 450, false, -1), 1), 0);
        assert_eq!(anim_frame(timing(0, 3, 450, false, -1), 2), 1);
        assert_eq!(anim_frame(timing(10, 4, DEFAULT_RATE, true, -1), 0), 13);
        assert_eq!(anim_frame(timing(10, 4, DEFAULT_RATE, true, -1), 1), 12);
        // LoopCount=1 plays once then holds last
        assert_eq!(anim_frame(timing(0, 3, DEFAULT_RATE, false, 1), 0), 0);
        assert_eq!(anim_frame(timing(0, 3, DEFAULT_RATE, false, 1), 2), 2);
        assert_eq!(anim_frame(timing(0, 3, DEFAULT_RATE, false, 1), 9), 2);
        // rate 0 freezes
        assert_eq!(anim_frame(timing(5, 8, 0, false, -1), 100), 5);
    }

    #[test]
    fn buildup_frame_progress_clamps_to_last() {
        assert_eq!(buildup_frame(10, 0, 100), 0);
        assert_eq!(buildup_frame(10, 50, 100), 5);
        assert_eq!(buildup_frame(10, 100, 100), 9);
        assert_eq!(buildup_frame(10, 999, 100), 9);
        assert_eq!(buildup_frame(1, 0, 5), 0);
        assert_eq!(buildup_frame(32, 0, 64), 0);
        assert_eq!(buildup_frame(32, 63, 64), 31);
    }

    #[test]
    fn buildup_frame_quantizes_the_interval_before_advancing() {
        // 58 SHP images include 29 shadow images. The 29 body frames
        // advance every tick even though the rules provide 54 ticks.
        for elapsed in [0, 1, 3, 6, 11, 16, 21, 26, 28, 29, 53] {
            assert_eq!(buildup_frame(29, elapsed, 54), elapsed.min(28) as usize);
        }
        assert_eq!(buildup_frame(20, 3, 54), 1);
        assert_eq!(buildup_frame(20, 4, 54), 2);
        assert_eq!(buildup_frame(20, 51, 54), 19);
        assert_eq!(buildup_frame(29, 0, 0), 28);
        assert_eq!(buildup_frame(0, 1, 4), 0);
    }

    #[test]
    fn buildup_default_shadow_flag_in_config_without_section() {
        let art = Ini::parse(b"").unwrap();
        let cfg = resolve_anim_art_config(&art, "GACNSTMK", true);
        assert!(
            cfg.has_shadow,
            "buildup defaults Shadow=yes without subsection"
        );
        assert_eq!(cfg.image_stem, "GACNSTMK");
        assert_eq!(cfg.rate, DEFAULT_RATE);
    }

    #[test]
    fn use_normal_light_reads_explicit_yes_no_and_redirect_override() {
        let art = Ini::parse(
            b"[GLOW]\nImage=GLOW\nUseNormalLight=yes\n\
[DIM]\nImage=DIM\nUseNormalLight=no\n\
[PLAIN]\nImage=PLAIN\n\
[VIA]\nImage=GLOW\nUseNormalLight=no\n",
        )
        .unwrap();
        assert!(
            resolve_anim_art_config(&art, "GLOW", false).use_normal_light,
            "yes opts the anim out of building ambient"
        );
        assert!(
            !resolve_anim_art_config(&art, "DIM", false).use_normal_light,
            "explicit no keeps building ambient"
        );
        assert!(
            !resolve_anim_art_config(&art, "PLAIN", false).use_normal_light,
            "unset stays lit"
        );
        // A redirect keeps the declared exception.
        assert!(
            !resolve_anim_art_config(&art, "VIA", false).use_normal_light,
            "the selected animation can share a bright image without inheriting its flag"
        );
        // An explicit yes also survives a redirect to a dim image.
        let chain =
            Ini::parse(b"[A]\nImage=B\nUseNormalLight=yes\n[B]\nImage=B\nUseNormalLight=no\n")
                .unwrap();
        assert!(resolve_anim_art_config(&chain, "A", false).use_normal_light);
    }

    #[test]
    fn composite_marks_unlit_body_pixels_and_later_lit_layer_restores() {
        use crate::canvas::Canvas;

        let body = Image::new(
            2,
            1,
            vec![
                40, 0, 0, 255, // left
                40, 0, 0, 255, // right
            ],
        );
        let unlit_overlay = Image::new(
            2,
            1,
            vec![
                0, 80, 0, 255, // covers left as unlit
                0, 0, 0, 0, // right untouched
            ],
        );
        let lit_cover = Image::new(
            2,
            1,
            vec![
                0, 0, 90, 255, // covers left again as lit → restore
                0, 0, 0, 0,
            ],
        );

        let marked = composite_layers(vec![
            LayerBlit {
                animation: None,
                image: body.clone(),
                ox: 0,
                oy: 0,
                normal_light: false,
            },
            LayerBlit {
                animation: None,
                image: unlit_overlay,
                ox: 0,
                oy: 0,
                normal_light: true,
            },
        ]);
        assert_eq!(&marked.image.pixels[..8], &[0, 80, 0, 255, 40, 0, 0, 255]);
        assert_eq!(
            marked.bytes,
            marked.image.storage_bytes(),
            "cache bytes include the material plane"
        );
        assert!(
            marked.bytes > marked.image.pixels.len(),
            "unlit marks allocate material storage"
        );

        // Half gain: lit pixels darken; unlit pixels keep authored RGB.
        let mut c = Canvas::new();
        c.clear([1, 2, 3, 255]);
        c.blit_gain(&marked.image, 0, 0, [2048u32; 3]);
        assert_eq!(&c.pixels[..4], &[0, 80, 0, 255], "unlit left stays green");
        assert_eq!(&c.pixels[4..8], &[20, 0, 0, 255], "lit right is halved");

        let restored = composite_layers(vec![
            LayerBlit {
                animation: None,
                image: body,
                ox: 0,
                oy: 0,
                normal_light: false,
            },
            LayerBlit {
                animation: None,
                image: Image::new(2, 1, vec![0, 80, 0, 255, 0, 0, 0, 0]),
                ox: 0,
                oy: 0,
                normal_light: true,
            },
            LayerBlit {
                animation: None,
                image: lit_cover,
                ox: 0,
                oy: 0,
                normal_light: false,
            },
        ]);
        let mut c2 = Canvas::new();
        c2.clear([1, 2, 3, 255]);
        c2.blit_gain(&restored.image, 0, 0, [2048u32; 3]);
        assert_eq!(
            &c2.pixels[..4],
            &[0, 0, 45, 255],
            "later lit cover restores ambient on the shared pixel"
        );
        assert_eq!(&c2.pixels[4..8], &[20, 0, 0, 255]);
    }

    #[test]
    fn head_frames_hold_for_whole_visits_and_use_the_selected_sheet_range() {
        let rotation = timing(0, 8, 200, false, -1);
        let damaged = timing(9, 8, 200, false, -1);
        for age in 0..=90 {
            let frame = (age / 5 % 8) as usize;
            assert_eq!(head_frame(rotation, age), frame);
            assert_eq!(head_frame(damaged, age), frame + 9);
        }
        let charge = timing(10, 10, 300, false, 1);
        for age in 0..=26 {
            assert_eq!(head_frame(charge, age), 10 + age as usize / 3);
        }
    }

    #[test]
    fn absorber_switches_active_sheet_and_keeps_idle_lights_on_their_own_clock() {
        let dots: Vec<_> = (0..7)
            .map(|i| {
                let mut frame = [0u8; 16];
                frame[i] = 1;
                frame
            })
            .collect();
        let (_root, lib) = bib_fixture_lib(&[
            ("plant.shp", &raw_shp(4, 4, &[&dots[6]])),
            ("empty.shp", &raw_shp(4, 4, &[&dots[0], &dots[1]])),
            ("full.shp", &raw_shp(4, 4, &[&dots[2], &dots[3]])),
            ("lamp.shp", &raw_shp(4, 4, &[&dots[4], &dots[5]])),
        ]);
        let art_ini = Ini::parse(
            b"[PLANT]\nShadow=no\nActiveAnim=EMPTY\nActiveAnimTwo=FULL\nIdleAnim=LAMP\n\
              [EMPTY]\nShadow=no\nLoopCount=-1\nRate=900\n\
              [FULL]\nShadow=no\nLoopCount=-1\nRate=900\n\
              [LAMP]\nShadow=no\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(Ini::parse(b"[PLANT]\n").unwrap(), art_ini);
        let mut draw = |tick, loaded, elapsed| {
            let pose = FacilityPose::Absorber { loaded, elapsed };
            let (image, _, _) = art
                .building_sprite(
                    &lib,
                    "PLANT",
                    0,
                    tick,
                    StructurePose {
                        facility: Some((pose, (0, 0))),
                        ..StructurePose::default()
                    },
                )
                .unwrap();
            as_pixels(&image.pixels)
                .iter()
                .enumerate()
                .filter_map(|(i, p)| (p[3] != 0).then_some(i))
                .collect::<Vec<_>>()
        };
        assert_eq!(draw(20, false, None), [0, 4, 6]);
        assert_eq!(draw(21, true, Some(0)), [2, 5, 6]);
        assert_eq!(draw(22, true, Some(1)), [3, 4, 6]);
        assert_eq!(draw(25, false, Some(0)), [0, 5, 6]);
    }

    #[test]
    fn normalized_slots_keep_separate_clocks_and_use_the_selected_variant() {
        let px = [1u8; 16];
        let sheet = raw_shp(4, 4, &[px.as_slice(); 16]);
        let (_root, lib) = bib_fixture_lib(&[
            ("plant.shp", &raw_shp(4, 4, &[&px])),
            ("empty.shp", &sheet),
            ("full.shp", &sheet),
            ("lamp.shp", &sheet),
        ]);
        let art_ini = Ini::parse(
            b"[PLANT]\nShadow=no\nIdleAnim=LAMP\nIdleAnimDamaged=DIM\n\
              ActiveAnim=EMPTY\nActiveAnimDamaged=EMPTYD\n\
              ActiveAnimTwo=FULL\nActiveAnimTwoDamaged=FULLD\nActiveAnimTwoGarrisoned=PAINT\n\
              [EMPTY]\nNormalized=yes\nRate=220\nStart=1\nLoopStart=1\nLoopEnd=8\n\
              [EMPTYD]\nImage=EMPTY\nNormalized=yes\nStart=9\nLoopStart=9\nLoopEnd=16\n\
              [FULL]\nNormalized=yes\nRate=220\nStart=1\nLoopStart=1\nLoopEnd=8\n\
              [FULLD]\nImage=FULL\nNormalized=yes\nStart=9\nLoopStart=9\nLoopEnd=16\n\
              [PAINT]\nImage=FULL\nNormalized=no\nStart=9\nLoopStart=9\nLoopEnd=16\n\
              [LAMP]\nNormalized=yes\nRate=175\nStart=0\nLoopStart=0\nLoopEnd=5\n\
              [DIM]\nImage=LAMP\nNormalized=yes\nStart=6\nLoopStart=6\nLoopEnd=10\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(Ini::parse(b"[PLANT]\n").unwrap(), art_ini);
        let plan = art.building_plan(&lib, "PLANT").unwrap();
        let frames = |tick, loaded, elapsed, damaged| {
            let clock = OverlayClock {
                tick,
                speed: 4,
                head: None,
                servicing: false,
                absorber: Some((loaded, elapsed)),
                housing: None,
                steps: None,
            };
            plan.overlays
                .iter()
                .filter_map(|layer| {
                    let variant = overlay_variant(layer, damaged);
                    clock.frame(layer, variant).map(|frame| (layer.key, frame))
                })
                .collect::<Vec<_>>()
        };
        // Seven fluid frames at five ticks each. The lamp advances every thirteen.
        assert_eq!(
            frames(4, false, None, false),
            [("IdleAnim", 0), ("ActiveAnim", 1)]
        );
        assert_eq!(
            frames(5, false, None, false),
            [("IdleAnim", 0), ("ActiveAnim", 2)]
        );
        assert_eq!(
            frames(75, false, None, false),
            [("IdleAnim", 0), ("ActiveAnim", 2)]
        );
        assert_eq!(
            frames(105, false, None, false),
            [("IdleAnim", 3), ("ActiveAnim", 1)]
        );
        assert_eq!(
            frames(140, true, Some(0), false),
            [("IdleAnim", 0), ("ActiveAnimTwo", 1)]
        );
        assert_eq!(
            frames(142, true, Some(4), false),
            [("IdleAnim", 0), ("ActiveAnimTwo", 1)]
        );
        assert_eq!(
            frames(143, true, Some(5), false),
            [("IdleAnim", 1), ("ActiveAnimTwo", 2)]
        );
        assert_eq!(
            frames(187, true, Some(47), false),
            [("IdleAnim", 4), ("ActiveAnimTwo", 3)]
        );
        // A damaged replacement has its own rate and cels. The independent
        // lamp keeps its original age.
        assert_eq!(
            frames(200, true, Some(60), true),
            [("IdleAnim", 9), ("ActiveAnimTwo", 14)]
        );
        assert_eq!(
            frames(309, false, Some(0), true),
            [("IdleAnim", 9), ("ActiveAnim", 9)]
        );
        // Only the selected animation decides whether its delay follows the speed.
        let full = plan
            .overlays
            .iter()
            .find(|layer| layer.key == "ActiveAnimTwo")
            .unwrap();
        assert_eq!(overlay_draw_variant(full, true, false).interval(4), 5);
        assert_eq!(overlay_draw_variant(full, false, true).interval(4), 4);
        assert_eq!(overlay_draw_variant(full, true, true).shp, "full.shp");
    }

    #[test]
    fn independent_heads_share_cached_frames_and_replace_only_the_active_layer() {
        use PrismHead::{Charging, Rotating};
        let dots: Vec<_> = (0..7)
            .map(|i| {
                let mut frame = [0u8; 16];
                frame[i] = 1;
                frame
            })
            .collect();
        let (_root, lib) = bib_fixture_lib(&[
            ("tower.shp", &raw_shp(4, 4, &[&dots[6]])),
            ("spin.shp", &raw_shp(4, 4, &[&dots[0], &dots[1]])),
            ("charge.shp", &raw_shp(4, 4, &[&dots[2], &dots[3]])),
            ("lamp.shp", &raw_shp(4, 4, &[&dots[4], &dots[5]])),
        ]);
        let art_ini = Ini::parse(
            b"[TOWER]\nShadow=no\nActiveAnim=SPIN\nSpecialAnim=CHARGE\nActiveAnimTwo=LAMP\n\
              [SPIN]\nShadow=no\nLoopCount=-1\nRate=200\n\
              [CHARGE]\nShadow=no\nRate=300\n\
              [LAMP]\nShadow=no\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(Ini::parse(b"[TOWER]\n").unwrap(), art_ini);
        let mut draw = |tick, phase| {
            let (image, _, _) = art
                .building_sprite(
                    &lib,
                    "TOWER",
                    0,
                    tick,
                    StructurePose {
                        head: Some(phase),
                        ..StructurePose::default()
                    },
                )
                .unwrap();
            let dots = as_pixels(&image.pixels)
                .iter()
                .enumerate()
                .filter_map(|(index, p)| (p[3] != 0).then_some(index))
                .collect::<Vec<_>>();
            (dots, art.cache.len())
        };
        let first = draw(94, Rotating(0));
        assert_eq!(first.0, [0, 4, 6]);
        assert_eq!(draw(94, Rotating(3)).0, [0, 4, 6]);
        assert_eq!(draw(94, Rotating(4)).0, [1, 4, 6]);
        assert_eq!(draw(94, Charging(0)).0, [2, 4, 6]);
        let charged = draw(94, Charging(3));
        assert_eq!(charged.0, [3, 4, 6]);
        assert_eq!(draw(96, Charging(4)), charged);
        assert_eq!(draw(96, Rotating(0)), (first.0, charged.1));
        assert_eq!(draw(95, Rotating(0)).0, [0, 5, 6]);
    }

    #[test]
    fn turret_sheet_uses_bearing_offsets_and_construction_visibility() {
        let mut north = [0u8; 16];
        let mut west = north;
        north[1] = 1;
        west[4] = 1;
        let (_root, lib) = bib_fixture_lib(&[
            ("tower.shp", &raw_shp(4, 4, &[&[1; 16]])),
            ("mount.shp", &raw_shp(4, 4, &[&north, &west, &north, &west])),
        ]);
        let rules =
            Ini::parse(b"[TOWER]\nTurret=yes\nTurretAnim=HEAD\nTurretAnimX=5\nTurretAnimY=-3\n")
                .unwrap();
        let ini = Ini::parse(b"[TOWER]\nShadow=no\n[HEAD]\nImage=MOUNT\nShadow=no\n").unwrap();
        let mut art = test_art_with_palette(rules, ini);
        let mut draw = |yaw, buildup| {
            let (img, x, y) = art
                .building_sprite(
                    &lib,
                    "TOWER",
                    0,
                    8,
                    StructurePose {
                        buildup,
                        mount: Some((1, yaw, 0)),
                        ..StructurePose::default()
                    },
                )
                .unwrap();
            (img.clone(), x, y)
        };
        let (n, x, y) = draw(0, None);
        assert_eq!((n.w, n.h, x, y), (9, 7, -2, -5 - BUILDING_TOP_DY));
        assert_eq!(n.pixels[6 * 4 + 3], 255);
        let (w, _, _) = draw(90 * 32, None);
        assert_eq!(w.pixels[6 * 4 + 3], 0);
        assert_eq!(w.pixels[(w.w + 5) * 4 + 3], 255);
        assert_eq!(draw(360 * 32, None).0, n);
        let (building, _, _) = draw(0, Some((1, 4)));
        assert_eq!((building.w, building.h), (4, 4));
    }

    #[test]
    fn turret_recoil_follows_each_part_and_recovers_without_a_residual_shift() {
        let rules = Ini::parse(
            b"[Tower]\nTurretTravel=0\nBarrelTravel=8\nBarrelCompressFrames=3\nBarrelHoldFrames=3\nBarrelRecoverFrames=40\n",
        ).unwrap();
        let barrel = Stroke::read(&rules, "Tower", "Barrel");
        let turret = Stroke::read(&rules, "Tower", "Turret");
        assert_eq!(barrel.duration(), 46);
        assert_eq!(turret.duration(), 0);
        assert_eq!(turret.shift(0), 0);
        assert_eq!(
            [0, 1, 2, 5, 25, 45, 46].map(|age| barrel.shift(age)),
            [3, 5, 8, 8, 4, 0, 0]
        );
        assert_eq!(
            Stroke {
                travel: 3,
                hold: 2,
                ..Default::default()
            }
            .shift(2),
            0
        );
    }

    #[test]
    fn turret_normal_codes_survive_compositing_and_clear_under_a_sheet() {
        let mut image = Image::new(2, 1, vec![0; 8]);
        let model = Image::new(2, 1, vec![255; 8]).with_normals(vec![81, 109]);
        blit_image(&mut image, &model, 0, 0, false);
        assert_eq!(image, model);
        blit_image(&mut image, &Image::new(1, 1, vec![255; 4]), 1, 0, false);
        assert_eq!(
            image,
            Image::new(2, 1, vec![255; 8]).with_normals(vec![81, 0])
        );
    }

    /// A single off-axis point in an otherwise empty model.
    fn point_model(x: f32) -> Vec<u8> {
        let body = [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1];
        let mut data = vec![0; 16];
        for field in [1, 1, 1, body.len() as u32] {
            push_u32(&mut data, field);
        }
        data.resize(data.len() + 2 + 768 + 28, 0);
        data.extend_from_slice(&body);
        for field in [0, 4, 8] {
            push_u32(&mut data, field);
        }
        for component in [
            1.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            x,
            0.0,
            12.0,
            x + 1.0,
            1.0,
            13.0,
        ] {
            data.extend_from_slice(&component.to_le_bytes());
        }
        data.extend_from_slice(&[1, 1, 1, 2]);
        data
    }

    #[test]
    fn turret_and_barrel_rotate_together_without_extra_shadow_or_geometry_loads() {
        let (_root, lib) = bib_fixture_lib(&[
            ("tower.shp", &raw_shp(4, 4, &[&[1; 16]])),
            ("top1Tur.vxl", &point_model(6.0)),
            ("top1Barl.vxl", &point_model(21.0)),
        ]);
        let rules = Ini::parse(
            b"[TOWER]\nTurret=yes\nTurretAnim=TOP1TUR\nTurretAnimIsVoxel=yes\nTurretAnimX=-4\nTurretAnimY=3\n",
        ).unwrap();
        let mut art = test_art_with_palette(rules, Ini::parse(b"[TOWER]\nShadow=no\n").unwrap());
        let plan = art.building_plan(&lib, "TOWER").unwrap();
        let turret = plan.turret.as_ref().unwrap();
        let paint = art.paint(0);
        let north = turret
            .blit(&mut art, &lib, paint, turret.pose(0, 0, [0; 2]))
            .unwrap();
        let bytes = art.resident_vxl_kit_bytes();
        assert!(bytes > 0);
        let kit = plan.turret_kit().unwrap();
        assert_eq!(kit.borrow().as_ref().unwrap().parts.len(), 2);
        assert!(
            as_pixels(&north.image.pixels)
                .iter()
                .all(|p| p[3] == 0 || p[3] == 255)
        );
        let south = turret
            .blit(&mut art, &lib, paint, turret.pose(180 * 32, 0, [0; 2]))
            .unwrap();
        assert_eq!(art.resident_vxl_kit_bytes(), bytes);
        assert!(north.ox > south.ox && north.oy < south.oy);
        assert!(north.oy < -BUILDING_TOP_DY);
        let (image, _, _) = art
            .building_sprite(
                &lib,
                "TOWER",
                0,
                0,
                StructurePose {
                    mount: Some((1, 0, 0)),
                    ..StructurePose::default()
                },
            )
            .unwrap();
        assert!(image.storage_bytes() > image.pixels.len());
        assert!(image.w > 4 && image.h > 4);
    }

    #[test]
    #[ignore = "requires a local game data directory in RERA21_ASSETS"]
    fn mounted_defense_turrets_change_the_composite_at_distinct_bearings() {
        let path = PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let lib = Library::open(&[path], "yuri").unwrap();
        let rules = super::super::load_ini_chain(&lib, lib.rules_ini_names());
        let mut art = Art::new(&lib, "yuri", "temperate", rules);
        for id in ["NASAM", "GTGCAN", "NAFLAK", "YAGGUN"] {
            let plan = art
                .building_plan(&lib, id)
                .unwrap_or_else(|| panic!("{id} body"));
            let kit = plan.turret_kit().unwrap_or_else(|| panic!("{id} mount"));
            let mut draw = |yaw| {
                let (image, x, y) = art
                    .building_sprite(
                        &lib,
                        id,
                        0,
                        0,
                        StructurePose {
                            mount: Some((1, yaw, 0)),
                            ..StructurePose::default()
                        },
                    )
                    .unwrap();
                (image.clone(), x, y)
            };
            let first = draw(0);
            let second = draw(90 * 32);
            assert!(first != second, "{id} did not turn");
            assert!(
                first.0.storage_bytes() > first.0.pixels.len(),
                "{id} material"
            );
            if id == "GTGCAN" {
                art.note_recoil(&lib, 1, id, 10);
                let mut draw_at = |unit, tick| {
                    let (img, x, y) = art
                        .building_sprite(
                            &lib,
                            id,
                            0,
                            tick,
                            StructurePose {
                                mount: Some((unit, 0, tick)),
                                ..StructurePose::default()
                            },
                        )
                        .unwrap();
                    (img.clone(), x, y)
                };
                assert_ne!(draw_at(1, 12), first);
                assert_eq!(draw_at(2, 12), first, "other emplacement");
                assert_eq!(draw_at(1, 56), first, "recovered");
                art.expire_recoil(56);
                assert!(art.recoil.0.is_empty());
            }
            let loaded = kit.borrow();
            let parts = &loaded.as_ref().unwrap().parts;
            assert!(!parts.is_empty(), "{id} geometry");
            eprintln!(
                "{id} parts {} HVA {}",
                parts.len(),
                parts.iter().filter(|p| p.hva.is_some()).count()
            );
        }
    }

    #[test]
    fn building_plan_propagates_use_normal_light_into_composite() {
        use crate::canvas::Canvas;

        let body = [1u8; 16];
        let mut glow = [0u8; 16];
        glow[0] = 1;
        glow[1] = 1;
        glow[2] = 1;
        glow[3] = 1;
        let (_root, lib) = bib_fixture_lib(&[
            ("hut.shp", &raw_shp(4, 4, &[&body])),
            ("glow.shp", &raw_shp(4, 4, &[&glow])),
        ]);
        let rules = Ini::parse(b"[HUT]\nImage=HUT\n").unwrap();
        let art_ini = Ini::parse(
            b"[HUT]\nImage=HUT\nFoundation=1x1\nShadow=no\n\
ActiveAnim=GLOW\n\
[GLOW]\nImage=GLOW\nLoopEnd=1\nRate=900\nShadow=no\nUseNormalLight=yes\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(rules, art_ini);
        let plan = art.building_plan(&lib, "HUT").expect("plan");
        assert_eq!(plan.overlays.len(), 1);
        assert!(
            plan.overlays[0].normal.normal_light,
            "ActiveAnim art yes must reach the overlay variant"
        );

        let (img, _, _) = art
            .building_sprite(&lib, "HUT", 0, 0, StructurePose::default())
            .expect("sprite");
        assert!(
            img.storage_bytes() > img.pixels.len(),
            "composited glow pixels must allocate an unlit material plane"
        );

        // Body+glow share opaque cells; after composite the glow RGB is the visible top.
        let authored = as_pixels(&img.pixels)
            .iter()
            .find(|p| p[3] == 255)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .expect("opaque composite pixel");
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        // Darken so unlit pixels keep authored RGB while lit body would shift.
        c.blit_gain(img, 0, 0, [2048u32; 3]);
        let kept = as_pixels(&c.pixels)
            .iter()
            .find(|p| p[0] == authored[0] && p[1] == authored[1] && p[2] == authored[2])
            .expect("unlit glow keeps authored palette RGB under gain");
        assert_eq!(kept, &authored);
    }

    #[test]
    fn ground_attachments_keep_insertion_order_when_retained_keys_tie() {
        let part = |marker, inserted, retained| LayerBlit {
            image: Image::new(1, 1, vec![255; 4]),
            ox: marker,
            oy: 0,
            animation: Some(Attachment {
                z_adjust: 0,
                ground: Some(GroundOrder { inserted, retained }),
            }),
            normal_light: false,
        };
        let mut layers = [
            part(1, 0, 40),
            part(2, 0, 40),
            part(3, 40, 40),
            part(4, 40, -1),
            part(5, 0, 80),
        ];
        order_attachments(&mut layers);
        assert_eq!(layers.map(|p| p.ox), [4, 2, 1, 3, 5]);
    }

    #[test]
    fn layer_specs_preset_idle_and_active_stack_with_offsets() {
        let art = Ini::parse(
            b"[DOCK]\nIdleAnim=mockidle\nActiveAnimThree=mockcrane\n\
              ActiveAnimThreeX=4\nActiveAnimThreeY=-8\nActiveAnimThreeZAdjust=-19\nActiveAnimThreeYSort=17\nActiveAnimFour=none\n\
              ActiveAnimThreeDamaged=mockcrane_d\n\
              ActiveAnimThreeGarrisoned=mockcrane_g\n\
              ActiveAnimThreePowered=yes\nActiveAnimThreePoweredLight=yes\n\
              IdleAnimPowered=no\n",
        )
        .unwrap();
        let specs = layer_specs(art.section("DOCK"));
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].key, "IdleAnim");
        assert_eq!(specs[0].name, "mockidle");
        assert_eq!(specs[0].outage, Outage::Ignore);
        assert_eq!(specs[1].key, "ActiveAnimThree");
        assert_eq!(specs[1].name, "mockcrane");
        assert_eq!(specs[1].damaged, "mockcrane_d");
        assert_eq!(specs[1].garrisoned, "mockcrane_g");
        assert_eq!(specs[1].x, 4);
        assert_eq!(specs[1].y, -8);
        assert_eq!(specs[0].z_adjust, 0);
        assert_eq!(specs[1].z_adjust, -19);
        assert_eq!(specs[0].y_sort, 0);
        assert_eq!(specs[1].y_sort, 17);
        // Both flags are set. The first one decides.
        assert_eq!(specs[1].outage, Outage::Hold);
    }

    #[test]
    fn shared_sheet_keeps_the_selected_damage_sequence() {
        let art = Ini::parse(
            b"[PLANT_D]\nImage=PLANT_A\nStart=19\nLoopStart=19\nLoopEnd=37\nRate=300\n\
              [PLANT_A]\nImage=PLANT_A\nStart=0\nLoopStart=0\nLoopEnd=18\nRate=150\nShadow=yes\n",
        )
        .unwrap();
        let damaged = resolve_anim_art_config(&art, "PLANT_D", false);
        let normal = resolve_anim_art_config(&art, "PLANT_A", false);
        assert_eq!(damaged.image_stem, normal.image_stem);
        assert!(damaged.has_shadow);
        assert_eq!((damaged.start, damaged.rate), (Some(19), 300));
        let healthy = resolve_anim_frame_range(&normal, 38);
        let hit = resolve_anim_frame_range(&damaged, 38);
        for tick in 0..120 {
            assert!((0..18).contains(&anim_frame(healthy, tick)));
            assert!((19..37).contains(&anim_frame(hit, tick)));
        }
    }

    #[test]
    fn oil_well_style_rates_from_anim_sections() {
        let art = Ini::parse(
            b"[CAOILD_A]\nLoopCount=-1\nRate=220\nShadow=yes\n\
              [CAOILD_F]\nLoopCount=-1\nRate=300\n",
        )
        .unwrap();
        let a = resolve_anim_art_config(&art, "CAOILD_A", false);
        let f = resolve_anim_art_config(&art, "CAOILD_F", false);
        assert_eq!(a.rate, 220);
        assert!(a.has_shadow);
        assert_eq!(a.loop_count, -1);
        assert_eq!(f.rate, 300);
        assert!(!f.has_shadow);
        // 32-frame / 16-frame loops stay in range under those rates
        assert_eq!(anim_frame(timing(0, 32, a.rate, false, -1), 0), 0);
        assert!(anim_frame(timing(0, 32, a.rate, false, -1), 900) < 32);
        assert!(anim_frame(timing(0, 16, f.rate, false, -1), 900) < 16);
    }

    #[test]
    fn loop_end_is_a_frame_and_end_counts_from_the_start() {
        let mut cfg = AnimArtConfig {
            image_stem: "x".into(),
            use_theater: false,
            has_shadow: false,
            start: Some(0),
            end: Some(9),
            loop_start: Some(0),
            loop_end: Some(58),
            rate: DEFAULT_RATE,
            reverse: false,
            loop_count: -1,
            use_normal_light: false,
        };
        let r = resolve_anim_frame_range(&cfg, 58);
        assert_eq!(r.start, 0);
        assert_eq!(r.count, 58); // LoopEnd 58 exclusive → last index 57 → 58 frames
        cfg.loop_start = None;
        cfg.loop_end = None;
        for (start, end, frames, count) in [
            (0, 10, 84, 10),
            (2, 4, 10, 4),
            (50, 22, 100, 22),
            (15, 29, 30, 15),
        ] {
            cfg.start = Some(start);
            cfg.end = Some(end);
            let once = resolve_anim_frame_range(&cfg, frames);
            assert_eq!(
                (once.start, once.count),
                (start as usize, count),
                "{start} {end}"
            );
        }
    }

    #[test]
    fn light_grey_hsv_not_purple_or_red() {
        let rules = Ini::parse(b"[Colors]\nLightGrey=0,0,240\n").unwrap();
        assert_eq!(light_grey_rgb(&rules), [240, 240, 240]);
        assert_eq!(hsv_to_rgb("0,0,240"), Some([240, 240, 240]));
        let missing = Ini::parse(b"").unwrap();
        assert_eq!(light_grey_rgb(&missing), DEFAULT_NEUTRAL);
        // Must not be the old purple / enemy red defaults
        assert_ne!(light_grey_rgb(&rules), [164, 68, 212]);
        assert_ne!(light_grey_rgb(&rules), [252, 0, 0]);
    }

    #[test]
    fn building_anchor_matches_shared_offset() {
        let (ox, oy) = super::super::building_sprite_offset(40, 48);
        assert_eq!(ox, -20);
        assert_eq!(oy, -24 - BUILDING_TOP_DY);
    }

    fn sample_plan(rate: u32, count: usize) -> BuildingPlan {
        BuildingPlan {
            turret: None,
            depth: depth::Profile::default(),
            custom: false,
            body_shp: "body.shp".into(),
            body_shadow: 0,
            body_frames: 2,
            bib: None,
            buildup: Some(AnimVariant {
                ground_sort: None,
                shp: "mk.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 10,
                rate: DEFAULT_RATE,
                reverse: false,
                loop_count: 1,
                normalized: false,
                normal_light: false,
            }),
            production: None,
            special: None,
            working: None,
            retract: None,
            retract_rear: None,
            door: None,
            roof: None,
            overlays: vec![OverlayLayer {
                z_adjust: 0,
                y_sort: 0,
                key: "IdleAnim",
                x: 0,
                y: 0,
                normal: AnimVariant {
                    ground_sort: None,
                    shp: "idle.shp".into(),
                    shadow_start: 0,
                    lead: 0,
                    start: 0,
                    count,
                    rate,
                    reverse: false,
                    loop_count: -1,
                    normalized: false,
                    normal_light: false,
                },
                damaged: None,
                garrisoned: None,
                outage: Outage::Hold,
                blackout: false,
            }],
            supply: Supply::Constant,
            blackout: false,
            absorbs: false,
        }
    }

    fn sample_door_layers(rate: u32, count: usize) -> FactoryDoorLayers {
        FactoryDoorLayers {
            under: OverlayLayer {
                z_adjust: 0,
                y_sort: 0,
                key: "UnderDoorAnim",
                x: -2,
                y: 1,
                normal: AnimVariant {
                    ground_sort: None,
                    shp: "under.shp".into(),
                    shadow_start: 0,
                    lead: 0,
                    start: 0,
                    count,
                    rate,
                    reverse: false,
                    loop_count: -1,
                    normalized: false,
                    normal_light: false,
                },
                damaged: Some(AnimVariant {
                    ground_sort: None,
                    shp: "under_d.shp".into(),
                    shadow_start: 0,
                    lead: 0,
                    start: 0,
                    count,
                    rate,
                    reverse: false,
                    loop_count: -1,
                    normalized: false,
                    normal_light: false,
                }),
                garrisoned: None,
                outage: Outage::Hold,
                blackout: false,
            },
            deploying: OverlayLayer {
                z_adjust: 0,
                y_sort: 0,
                key: "DeployingAnim",
                x: 3,
                y: -4,
                normal: AnimVariant {
                    ground_sort: None,
                    shp: "deploy.shp".into(),
                    shadow_start: 0,
                    lead: 0,
                    start: 0,
                    count,
                    rate,
                    reverse: false,
                    loop_count: -1,
                    normalized: false,
                    normal_light: false,
                },
                damaged: Some(AnimVariant {
                    ground_sort: None,
                    shp: "deploy_d.shp".into(),
                    shadow_start: 0,
                    lead: 0,
                    start: 0,
                    count,
                    rate,
                    reverse: false,
                    loop_count: -1,
                    normalized: false,
                    normal_light: false,
                }),
                garrisoned: None,
                outage: Outage::Hold,
                blackout: false,
            },
        }
    }

    fn sample_plan_with_production(rate: u32, count: usize, loop_count: i32) -> BuildingPlan {
        let mut plan = sample_plan(DEFAULT_RATE, 4);
        plan.production = Some(OverlayLayer {
            z_adjust: 0,
            y_sort: 0,
            key: "ProductionAnim",
            x: 0,
            y: 0,
            normal: AnimVariant {
                ground_sort: None,
                shp: "prod.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count,
                rate,
                reverse: false,
                loop_count,
                normalized: false,
                normal_light: false,
            },
            damaged: None,
            garrisoned: None,
            outage: Outage::Hold,
            blackout: false,
        });
        // Active stays while production replaces Idle.
        plan.overlays.push(OverlayLayer {
            z_adjust: 0,
            y_sort: 0,
            key: "ActiveAnim",
            x: 1,
            y: -2,
            normal: AnimVariant {
                ground_sort: None,
                shp: "active.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 2,
                rate: DEFAULT_RATE,
                reverse: false,
                loop_count: -1,
                normalized: false,
                normal_light: false,
            },
            damaged: None,
            garrisoned: None,
            outage: Outage::Hold,
            blackout: false,
        });
        plan
    }

    #[test]
    fn building_cache_key_reuses_when_tick_keeps_same_frame() {
        // rate 450 → half speed: ticks 0 and 1 share visible frame 0.
        let plan = sample_plan(450, 4);
        let a = building_cache_key("GAPOWR", 0, 0, &StructurePose::default(), &plan);
        let b = building_cache_key("GAPOWR", 0, 1, &StructurePose::default(), &plan);
        assert_eq!(a, b);
        assert!(a.contains("IdleAnim:0"));
        // Tick 2 advances the idle frame → new key.
        let c = building_cache_key("GAPOWR", 0, 2, &StructurePose::default(), &plan);
        assert_ne!(a, c);
        assert!(c.contains("IdleAnim:1"));
        // rate 0 freezes: distant ticks must still share one key (raw tick not keyed).
        let frozen = sample_plan(0, 4);
        let t0 = building_cache_key("GAPOWR", 0, 0, &StructurePose::default(), &frozen);
        let t_far = building_cache_key("GAPOWR", 0, 99_999, &StructurePose::default(), &frozen);
        assert_eq!(t0, t_far);
        assert!(!t0.contains("99999"));
        assert!(!t0.contains("99_999"));
    }

    #[test]
    fn building_cache_key_updates_for_damage_side_and_buildup() {
        let plan = sample_plan(DEFAULT_RATE, 4);
        let ready = building_cache_key("GACNST", 0, 5, &StructurePose::default(), &plan);
        let dmg = building_cache_key(
            "GACNST",
            0,
            5,
            &StructurePose {
                damaged: true,
                ..StructurePose::default()
            },
            &plan,
        );
        let other_side = building_cache_key("GACNST", 1, 5, &StructurePose::default(), &plan);
        assert_ne!(ready, dmg);
        assert_ne!(ready, other_side);
        assert!(dmg.contains("|body:1"));
        assert!(ready.contains("|body:0"));

        let u0 = building_cache_key(
            "GACNST",
            0,
            0,
            &StructurePose {
                buildup: Some((0, 100)),
                ..StructurePose::default()
            },
            &plan,
        );
        let u0_again = building_cache_key(
            "GACNST",
            0,
            99,
            &StructurePose {
                buildup: Some((5, 100)),
                ..StructurePose::default()
            },
            &plan,
        );
        // elapsed 0 and 5 with 10 frames / total 100 → both frame 0; tick ignored in buildup.
        assert_eq!(u0, u0_again);
        assert!(u0.contains("|u0"));
        let u5 = building_cache_key(
            "GACNST",
            0,
            0,
            &StructurePose {
                buildup: Some((50, 100)),
                ..StructurePose::default()
            },
            &plan,
        );
        assert_ne!(u0, u5);
        assert!(u5.contains("|u5"));
    }

    #[test]
    fn normalized_production_releases_idle_at_the_end_of_the_authored_clip() {
        let mut plan = sample_plan_with_production(200, 41, 1);
        plan.production.as_mut().unwrap().normal.normalized = true;
        let frame = |age, speed| playing_production_frame(&plan, false, Some(age), speed);
        assert_eq!(frame(0, 3), Some(0));
        assert_eq!(frame(15, 3), Some(3));
        assert_eq!(frame(165, 3), Some(40));
        assert_eq!(frame(166, 3), None);
        assert_eq!(frame(166, 4), Some(32));
        assert_eq!(frame(207, 4), None);
    }

    #[test]
    fn production_frame_starts_at_zero_and_advances_by_rate() {
        // Rate 200 → steps = elapsed*200/900; frame 0 until elapsed >= 5.
        let t = timing(0, 20, 200, false, 1);
        assert_eq!(production_frame(t, 0), Some(0));
        assert_eq!(production_frame(t, 4), Some(0));
        assert_eq!(production_frame(t, 5), Some(1));
        // LoopEnd-exclusive counts: 20 / 21 / 18 frames with LoopCount=1 Rate=200.
        assert_eq!(
            resolve_anim_frame_range(
                &AnimArtConfig {
                    image_stem: "p".into(),
                    use_theater: false,
                    has_shadow: true,
                    start: None,
                    end: None,
                    loop_start: Some(0),
                    loop_end: Some(20),
                    rate: 200,
                    reverse: false,
                    loop_count: 1,
                    use_normal_light: false,
                },
                40
            )
            .count,
            20
        );
        assert_eq!(
            resolve_anim_frame_range(
                &AnimArtConfig {
                    image_stem: "p".into(),
                    use_theater: false,
                    has_shadow: true,
                    start: None,
                    end: None,
                    loop_start: Some(0),
                    loop_end: Some(21),
                    rate: 200,
                    reverse: false,
                    loop_count: 1,
                    use_normal_light: false,
                },
                42
            )
            .count,
            21
        );
        assert_eq!(
            resolve_anim_frame_range(
                &AnimArtConfig {
                    image_stem: "p".into(),
                    use_theater: false,
                    has_shadow: true,
                    start: None,
                    end: None,
                    loop_start: Some(0),
                    loop_end: Some(18),
                    rate: 200,
                    reverse: false,
                    loop_count: 1,
                    use_normal_light: false,
                },
                36
            )
            .count,
            18
        );
    }

    #[test]
    fn production_frame_hides_after_finite_loop_not_last_frame() {
        // 20 frames × LoopCount=1 × Rate=200 → done when steps >= 20 (elapsed >= 90).
        let t = timing(0, 20, 200, false, 1);
        assert_eq!(production_frame(t, 89), Some(19));
        assert_eq!(production_frame(t, 90), None);
        assert_eq!(production_frame(t, 200), None);
        // Holding last frame would be wrong — Idle must resume.
        assert_ne!(production_frame(t, 90), Some(19));
    }

    #[test]
    fn building_cache_key_reuses_production_frame_and_restores_idle() {
        let plan = sample_plan_with_production(200, 20, 1);
        // elapsed 0 and 4 share production frame 0; raw elapsed not in key.
        let a = building_cache_key(
            "YARD",
            0,
            10,
            &StructurePose {
                delivery: Some(0),
                ..StructurePose::default()
            },
            &plan,
        );
        let b = building_cache_key(
            "YARD",
            0,
            10,
            &StructurePose {
                delivery: Some(4),
                ..StructurePose::default()
            },
            &plan,
        );
        assert_eq!(a, b);
        assert!(a.contains("ProductionAnim:0"));
        assert!(!a.contains("IdleAnim:"));
        assert!(a.contains("ActiveAnim:"));
        // Frame advance changes key once.
        let c = building_cache_key(
            "YARD",
            0,
            10,
            &StructurePose {
                delivery: Some(5),
                ..StructurePose::default()
            },
            &plan,
        );
        assert_ne!(a, c);
        assert!(c.contains("ProductionAnim:1"));
        // Finished delivery → Idle path (no ProductionAnim segment).
        let done = building_cache_key(
            "YARD",
            0,
            10,
            &StructurePose {
                delivery: Some(90),
                ..StructurePose::default()
            },
            &plan,
        );
        let idle = building_cache_key("YARD", 0, 10, &StructurePose::default(), &plan);
        assert_eq!(done, idle);
        assert!(done.contains("IdleAnim:"));
        assert!(!done.contains("ProductionAnim:"));
    }

    #[test]
    fn building_cache_key_no_delivery_falls_back_to_idle() {
        let plan = sample_plan_with_production(200, 20, 1);
        let none = building_cache_key("YARD", 0, 3, &StructurePose::default(), &plan);
        assert!(none.contains("IdleAnim:"));
        assert!(!none.contains("ProductionAnim:"));
        assert!(none.contains("ActiveAnim:"));
        // Missing production art also ignores delivery elapsed.
        let bare = sample_plan(DEFAULT_RATE, 4);
        let ignored = building_cache_key(
            "YARD",
            0,
            3,
            &StructurePose {
                delivery: Some(0),
                ..StructurePose::default()
            },
            &bare,
        );
        let ready = building_cache_key("YARD", 0, 3, &StructurePose::default(), &bare);
        assert_eq!(ignored, ready);
        assert!(ignored.contains("IdleAnim:"));
    }

    #[test]
    fn occupied_body_frame_uses_slot_two_when_present() {
        let mut plan = sample_plan(DEFAULT_RATE, 4);
        plan.body_frames = 4;
        assert_eq!(building_body_frame(&plan, false, false), 0);
        assert_eq!(building_body_frame(&plan, true, false), 1);
        assert_eq!(building_body_frame(&plan, true, true), 2);
        assert_eq!(building_body_frame(&plan, false, true), 2);
        // Too few body frames → occupied falls back to NORMAL (0).
        plan.body_frames = 2;
        assert_eq!(building_body_frame(&plan, false, true), 0);
        assert_eq!(building_body_frame(&plan, true, true), 0);
    }

    #[test]
    fn damaged_overlay_wins_over_garrisoned_in_variant_pick() {
        let layer = OverlayLayer {
            z_adjust: 0,
            y_sort: 0,
            key: "ActiveAnim",
            x: 0,
            y: 0,
            normal: AnimVariant {
                ground_sort: None,
                shp: "n.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 2,
                rate: DEFAULT_RATE,
                reverse: false,
                loop_count: -1,
                normalized: false,
                normal_light: false,
            },
            damaged: Some(AnimVariant {
                ground_sort: None,
                shp: "d.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 2,
                rate: DEFAULT_RATE,
                reverse: false,
                loop_count: -1,
                normalized: false,
                normal_light: false,
            }),
            garrisoned: Some(AnimVariant {
                ground_sort: None,
                shp: "g.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 2,
                rate: DEFAULT_RATE,
                reverse: false,
                loop_count: -1,
                normalized: false,
                normal_light: false,
            }),
            outage: Outage::Hold,
            blackout: false,
        };
        assert_eq!(overlay_draw_variant(&layer, true, true).shp, "d.shp");
        assert_eq!(overlay_draw_variant(&layer, false, true).shp, "g.shp");
        assert_eq!(overlay_draw_variant(&layer, true, false).shp, "d.shp");
        assert_eq!(overlay_draw_variant(&layer, false, false).shp, "n.shp");
        // Missing garrisoned art keeps the normal sheet.
        let mut bare = layer.clone();
        bare.garrisoned = None;
        assert_eq!(overlay_draw_variant(&bare, false, true).shp, "n.shp");
    }

    #[test]
    fn building_cache_key_tracks_occupied_and_garrisoned_frames() {
        let mut plan = sample_plan(DEFAULT_RATE, 4);
        plan.body_frames = 4;
        plan.overlays[0].garrisoned = Some(AnimVariant {
            ground_sort: None,
            shp: "idle_g.shp".into(),
            shadow_start: 0,
            lead: 0,
            start: 0,
            count: 4,
            rate: DEFAULT_RATE,
            reverse: false,
            loop_count: -1,
            normalized: false,
            normal_light: false,
        });
        let empty = building_cache_key("HUT", 0, 3, &StructurePose::default(), &plan);
        let occ = building_cache_key(
            "HUT",
            0,
            3,
            &StructurePose {
                occupied: true,
                ..StructurePose::default()
            },
            &plan,
        );
        assert_ne!(empty, occ);
        assert!(empty.contains("|body:0"));
        assert!(occ.contains("|body:2"));
        assert!(empty.contains("|0|0|")); // damaged|occupied flags
        assert!(occ.contains("|0|1|"));
    }

    #[test]
    fn unpowered_owner_does_not_stop_a_layer_without_a_supply() {
        let plan = sample_plan(DEFAULT_RATE, 8);
        for side in [0, 1, 3] {
            let key = building_cache_key("POLE", side, 5, &StructurePose::default(), &plan);
            assert!(key.contains("IdleAnim:5"), "side {side}");
        }
    }

    #[test]
    fn cel_delay_drops_its_remainder_and_zero_rate_never_advances() {
        let mut variant = sample_plan(250, 15).overlays.remove(0).normal;
        // 900 / 250 holds each cel for three whole ticks.
        let cels: Vec<_> = (0..=46)
            .step_by(3)
            .map(|age| variant.cel(variant.step_at(age, 3)))
            .collect();
        assert_eq!(cels, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 0]);
        assert_eq!(variant.cel(variant.step_at(2, 3)), 0);
        variant.rate = 0;
        assert_eq!(variant.cel(variant.step_at(9_999, 3)), 0);
    }

    #[test]
    fn a_sequence_plays_the_cels_before_its_loop_once() {
        let ini = Ini::parse(
            b"[RISE]\nStart=0\nLoopStart=3\nLoopEnd=5\nLoopCount=-1\n\
              [LATE]\nLoopStart=2\nLoopEnd=4\nLoopCount=-1\n\
              [PLAIN]\nStart=2\nLoopStart=2\nLoopEnd=4\nLoopCount=-1\n",
        )
        .unwrap();
        let px = [1u8; 16];
        let (_root, lib) = bib_fixture_lib(&[
            ("rise.shp", &raw_shp(4, 4, &[px.as_slice(); 6])),
            ("late.shp", &raw_shp(4, 4, &[px.as_slice(); 6])),
            ("plain.shp", &raw_shp(4, 4, &[px.as_slice(); 6])),
        ]);
        let theater = super::super::theater_info("temperate");
        let cels = |name: &str| {
            let v = load_anim_variant(&lib, &ini, &theater, name, false).unwrap();
            (0..7).map(|step| v.cel(v.settle(step))).collect::<Vec<_>>()
        };
        assert_eq!(cels("RISE"), [0, 1, 2, 3, 4, 3, 4]);
        assert_eq!(cels("LATE"), [0, 1, 2, 3, 2, 3, 2]);
        assert_eq!(cels("PLAIN"), [2, 3, 2, 3, 2, 3, 2]);
    }

    #[test]
    fn occupied_and_damaged_layers_survive_buildup_path_in_cache() {
        let plan = sample_plan(DEFAULT_RATE, 4);
        // Buildup keys ignore occupied / overlay pause — progress frame only.
        let u = building_cache_key(
            "HUT",
            3,
            9,
            &StructurePose {
                buildup: Some((20, 100)),
                damaged: true,
                occupied: true,
                ..StructurePose::default()
            },
            &plan,
        );
        assert!(
            u.contains("|u2"),
            "10 frames × elapsed 20 / total 100 → frame 2"
        );
        assert!(!u.contains("IdleAnim:"));
        assert!(!u.contains("|body:"));
    }

    #[test]
    fn building_sprite_occupied_and_neutral_draw_and_cache() {
        let body = [1u8; 4 * 4];
        let idle = [2u8; 4 * 4];
        let crane = [3u8; 4 * 4];
        let flag = [4u8; 4 * 4];
        let gar = [5u8; 4 * 4];
        // 4 body + 4 shadow so occupied body frame 2 is in range.
        let (_root, lib) = bib_fixture_lib(&[
            (
                "mockhut.shp",
                &raw_shp(
                    4,
                    4,
                    &[&body, &body, &body, &body, &body, &body, &body, &body],
                ),
            ),
            (
                "mockidle.shp",
                &raw_shp(4, 4, &[&idle, &idle, &idle, &idle]),
            ),
            (
                "mockcrane.shp",
                &raw_shp(4, 4, &[&crane, &crane, &crane, &crane]),
            ),
            (
                "mockflag.shp",
                &raw_shp(4, 4, &[&flag, &flag, &flag, &flag]),
            ),
            ("mockgar.shp", &raw_shp(4, 4, &[&gar, &gar, &gar, &gar])),
        ]);
        let rules = Ini::parse(b"[MOCKHUT]\nImage=MOCKHUT\n").unwrap();
        let art_ini = Ini::parse(
            b"[MOCKHUT]\nFoundation=1x1\nShadow=yes\n\
              IdleAnim=MOCKIDLE\nIdleAnimPowered=no\n\
              IdleAnimGarrisoned=MOCKGAR\n\
              ActiveAnim=MOCKCRANE\n\
              ActiveAnimTwo=MOCKFLAG\nActiveAnimTwoPowered=no\n\
              [MOCKIDLE]\nLoopCount=-1\nRate=900\n\
              [MOCKGAR]\nLoopCount=-1\nRate=900\n\
              [MOCKCRANE]\nLoopCount=-1\nRate=900\nShadow=yes\n\
              [MOCKFLAG]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(rules, art_ini);

        let (empty, _, _) = art
            .building_sprite(&lib, "MOCKHUT", 0, 0, StructurePose::default())
            .expect("empty hut");
        assert_eq!(empty.w, 4);
        let before = art.cache.len();
        let _ = art
            .building_sprite(&lib, "MOCKHUT", 0, 0, StructurePose::default())
            .expect("cache hit");
        assert_eq!(art.cache.len(), before);

        let (occ, _, _) = art
            .building_sprite(
                &lib,
                "MOCKHUT",
                0,
                0,
                StructurePose {
                    occupied: true,
                    ..StructurePose::default()
                },
            )
            .expect("occupied hut");
        assert_eq!(occ.w, 4);
        assert!(
            art.cache.len() > before,
            "occupied composite is a distinct cache entry"
        );

        // Ownership alone changes neither the clock nor the visible layers.
        let plan = art.building_plan(&lib, "MOCKHUT").unwrap();
        let neutral = building_cache_key("MOCKHUT", 3, 3, &StructurePose::default(), &plan);
        assert!(neutral.contains("ActiveAnimTwo:3"));
        assert!(neutral.contains("IdleAnim:3"));
        // Four frames with Shadow=yes contain two body frames and two shadows.
        assert!(neutral.contains("ActiveAnim:1"));
        let owned = building_cache_key("MOCKHUT", 0, 3, &StructurePose::default(), &plan);
        assert_eq!(neutral.replacen("|3|", "|0|", 1), owned);
    }

    #[test]
    fn custom_building_palette_follows_image_theater_and_layer_cache() {
        let body = [1u8; 16];
        let damage = [2u8; 16];
        let shadow = [0u8; 16];
        let shp = raw_shp(4, 4, &[&body, &damage, &shadow, &shadow]);
        let mut palette = [0u8; 768];
        palette[4] = 63;
        palette[8] = 63;
        let (_root, lib) = bib_fixture_lib(&[
            ("shared.shp", &shp),
            ("create.shp", &shp),
            ("bronzeurb.pal", &palette),
            ("silverurb.pal", &[0u8; 768]),
        ]);
        let rules = Ini::parse(
            b"[BuildingTypes]\n0=MISS\n1=TOWER\n2=HALL\n3=SECOND\n[TOWER]\nImage=HOUSE\n",
        )
        .unwrap();
        let ini = Ini::parse(
            b"[HOUSE]\nImage=shared\nPalette=Bronze\nBuildup=create\nFoundation=1x1\n\
              [MISS]\nImage=shared\nPalette=invalid\n[HALL]\nImage=shared\n\
              [SECOND]\nImage=shared\nPalette=Silver\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(rules, ini);
        let scheme = |name| {
            Scheme::load(
                &lib,
                &art.rules,
                &art.art_ini,
                &super::super::theater_info(name),
            )
        };
        assert!(scheme("snow").is_none());
        art.building_scheme = scheme("urban");
        let pixel = |art: &mut Art, id, damaged, buildup| {
            let (image, _, _) = art
                .building_sprite(
                    &lib,
                    id,
                    0,
                    0,
                    StructurePose {
                        buildup,
                        damaged,
                        ..StructurePose::default()
                    },
                )
                .unwrap();
            let p = as_pixels(&image.pixels).iter().find(|p| p[3] != 0).unwrap();
            [p[0], p[1], p[2]]
        };
        let ordinary = pixel(&mut art, "HALL", false, None);
        assert_eq!(pixel(&mut art, "TOWER", false, None), [0, 252, 0]);
        assert_eq!(pixel(&mut art, "TOWER", true, None), [0, 0, 252]);
        assert_eq!(pixel(&mut art, "TOWER", false, Some((0, 10))), [0, 252, 0]);
        assert_eq!(pixel(&mut art, "SECOND", false, None), ordinary);
        assert_eq!(pixel(&mut art, "MISS", false, None), ordinary);
        assert_eq!(pixel(&mut art, "HALL", false, None), ordinary);
    }

    #[test]
    fn shared_side_uses_distinct_campaign_palettes_in_layer_and_composite_caches() {
        let body = [16u8; 16];
        let shadow = [0u8; 16];
        let (_root, lib) = bib_fixture_lib(&[("mockhut.shp", &raw_shp(4, 4, &[&body, &shadow]))]);
        let rules = Ini::parse(
            b"[MOCKHUT]\nImage=MOCKHUT\n[Countries]\n0=First\n[First]\nColor=Green\n\
              [Colors]\nLightGrey=0,0,240\nGreen=104,241,195\nCoral=0,230,255\n",
        )
        .unwrap();
        let art_ini = Ini::parse(b"[MOCKHUT]\nFoundation=1x1\nShadow=yes\n").unwrap();
        let map = Ini::parse(
            b"[Houses]\n0=Neutral\n1=Special\n2=Player\n[Special]\nColor=Coral\n[Player]\nColor=Coral\n",
        ).unwrap();
        let mut art = test_art_with_palette(rules, art_ini);
        let pixels = |art: &mut Art, owner: super::super::Owner| {
            let (image, _, _) = art
                .building_sprite(&lib, "MOCKHUT", owner, 0, StructurePose::default())
                .unwrap();
            let p = as_pixels(&image.pixels).iter().find(|p| p[3] != 0).unwrap();
            [p[0], p[1], p[2]]
        };
        let grey = pixels(&mut art, 3.into());
        assert_eq!(grey[0], grey[1]);
        art.bind_house_palettes(&map, |name| match name {
            "Neutral" => Some(4),
            "Special" => Some(6),
            "Player" => Some(8),
            _ => None,
        });
        let neutral = art.owner_for_slot(3, Some(4));
        let special = art.owner_for_slot(3, Some(6));
        let captured = art.owner_for_slot(0, Some(8));
        assert_ne!(neutral.sprite_key(), special.sprite_key());
        let green = pixels(&mut art, neutral);
        let red = pixels(&mut art, special);
        assert!(green[1] > green[0] && red[0] > red[1]);
        assert_eq!(pixels(&mut art, neutral), green);
        assert_eq!(pixels(&mut art, captured), red);
        assert_eq!(pixels(&mut art, 3.into()), grey);
    }

    #[test]
    fn layer_raster_key_ignores_overlay_offset_for_body_reuse() {
        let a = layer_raster_key("gapowr.shp", 0, 4, 0);
        let b = layer_raster_key("gapowr.shp", 0, 4, 0);
        let c = layer_raster_key("gapowr.shp", 1, 4, 0);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("L|"));
    }

    #[test]
    fn building_plan_cache_shares_rc_without_deep_copy() {
        let mut plans: BuildingPlanCache = HashMap::new();
        let plan = Rc::new(sample_plan(DEFAULT_RATE, 2));
        plans.insert("GAPOWR".into(), Some(Rc::clone(&plan)));
        let hit = plans.get("GAPOWR").cloned().unwrap().unwrap();
        assert!(Rc::ptr_eq(&plan, &hit));
        // Local plan + map entry + hit clone share one allocation.
        assert_eq!(Rc::strong_count(&plan), 3);
        drop(hit);
        assert_eq!(Rc::strong_count(&plan), 2);
        assert!(Rc::ptr_eq(
            &plan,
            plans.get("GAPOWR").unwrap().as_ref().unwrap(),
        ));
    }

    #[test]
    fn damaged_threshold_uses_condition_yellow() {
        let rules = Ini::parse(b"[AudioVisual]\nConditionYellow=0.5\n").unwrap();
        assert!(!is_damaged(&rules, 800, 800));
        assert!(!is_damaged(&rules, 401, 800));
        assert!(is_damaged(&rules, 400, 800));
        assert!(is_damaged(&rules, 1, 800));
    }

    #[test]
    fn bib_frame_static_not_anim_loop() {
        assert_eq!(bib_frame(false, 4), 0);
        assert_eq!(bib_frame(true, 4), 1);
        assert_eq!(bib_frame(true, 1), 0);
        assert_eq!(bib_frame(true, 0), 0);
        // Damaged never walks past frame 1 even with many body frames.
        assert_eq!(bib_frame(true, 8), 1);
    }

    #[test]
    fn bib_cache_key_splits_side_damage_asset_frame() {
        let a = bib_cache_key("apron.shp", 0, false, 0, 2);
        let b = bib_cache_key("apron.shp", 0, true, 1, 2);
        let c = bib_cache_key("apron.shp", 1, false, 0, 2);
        let d = bib_cache_key("other.shp", 0, false, 0, 2);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert!(a.starts_with("bib|"));
        assert!(a.contains("|0|0|0|2"));
        assert!(b.contains("|0|1|1|2"));
        // Distinct from body layer / composite prefixes.
        assert!(!a.starts_with("L|"));
        assert!(!a.starts_with("b|"));
    }

    #[test]
    fn strip_shape_ext_multibyte_and_last_ext_only() {
        // Pure multibyte name without extension must not panic or mutate.
        assert_eq!(strip_shape_ext("建筑底座"), "建筑底座");
        // Only the last .shp/.vxl is stripped; prior segments stay (mixed case ok).
        assert_eq!(strip_shape_ext("底座.多段.SHp"), "底座.多段");
        assert_eq!(strip_shape_ext("底座.多段.VxL"), "底座.多段");
        // Non-shape last extension is left intact.
        assert_eq!(strip_shape_ext("底座.多段.ini"), "底座.多段.ini");
        // Existing ASCII / mixed-case shape ext behavior preserved.
        assert_eq!(strip_shape_ext("MOCKBIB.SHP"), "MOCKBIB");
        assert_eq!(strip_shape_ext("mockbib.sHp"), "mockbib");
        assert_eq!(strip_shape_ext("  mock.vxl  "), "mock");
    }

    #[test]
    fn bib_image_stem_with_and_without_subsection() {
        // No art subsection → authored stem kept.
        let bare = Ini::parse(b"").unwrap();
        assert_eq!(resolve_bib_image_stem(&bare, "MOCKBIB"), "MOCKBIB");

        // Subsection with Image redirect → follow stem (even if target has no section).
        let redirected = Ini::parse(b"[MOCKBIB]\nImage=REDIRBIB\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&redirected, "MOCKBIB"), "REDIRBIB");

        // Chain stops at leaf without further Image.
        let chain =
            Ini::parse(b"[MOCKBIB]\nImage=MIDBIB\n[MIDBIB]\nImage=LEAFBIB\n[LEAFBIB]\nShadow=no\n")
                .unwrap();
        assert_eq!(resolve_bib_image_stem(&chain, "MOCKBIB"), "LEAFBIB");

        // Extension stripped from authored / Image values.
        let ext = Ini::parse(b"[MOCKBIB]\nImage=REDIRBIB.shp\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&ext, "MOCKBIB.SHP"), "REDIRBIB");

        // Mixed-case extension on entry / Image still normalizes.
        let mixed = Ini::parse(b"[MOCKBIB]\nImage=REDIRBIB.sHp\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&mixed, "MOCKBIB.sHp"), "REDIRBIB");

        // Empty / none / null Image keeps the authored stem (missing redirect).
        let empty = Ini::parse(b"[MOCKBIB]\nImage=\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&empty, "MOCKBIB"), "MOCKBIB");
        let none_img = Ini::parse(b"[MOCKBIB]\nImage=none\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&none_img, "MOCKBIB"), "MOCKBIB");
        let null_img = Ini::parse(b"[MOCKBIB]\nImage=null\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&null_img, "MOCKBIB"), "MOCKBIB");

        // Cyclic Image redirects stop via visited; result is the cycle entry stem.
        let cycle = Ini::parse(b"[MOCKBIB]\nImage=MIDBIB\n[MIDBIB]\nImage=MOCKBIB\n").unwrap();
        assert_eq!(resolve_bib_image_stem(&cycle, "MOCKBIB"), "MOCKBIB");
    }

    #[test]
    fn construction_metadata_and_raster_share_theater_body_and_gate_stages() {
        let px: &[u8] = &[1; 16];
        let generic = raw_shp(4, 4, &[px; 6]);
        let urban = raw_shp(4, 4, &[px; 12]);
        let (_root, lib) = bib_fixture_lib(&[
            ("ggup.shp", &generic),
            ("guup.shp", &urban),
            ("broken.shp", &[0; 7]),
        ]);
        let art =
            Ini::parse(b"[YARD]\nBuildup=GAUP\nGateStages=3\n[BAD]\nBuildup=BROKEN\n").unwrap();
        assert_eq!(
            Art::construction_frames(&lib, &art, "urban", "YARD", false),
            Some(6)
        );
        assert_eq!(
            Art::construction_frames(&lib, &art, "snow", "YARD", false),
            Some(3)
        );
        assert_eq!(
            Art::construction_frames(&lib, &art, "urban", "YARD", true),
            Some(4)
        );
        assert_eq!(
            Art::construction_frames(&lib, &art, "urban", "BAD", false),
            None
        );
        let theater = super::super::theater_info("urban");
        let layer =
            resolve_buildup_variant(&lib, &art, &theater, art.section("YARD"), true).unwrap();
        assert_eq!((layer.count, layer.shadow_start), (4, 6));
    }

    #[test]
    fn bib_layer_missing_shape_or_file_is_none() {
        let (_root, lib) = bib_fixture_lib(&[("mockbody.shp", &raw_shp(4, 4, &[&[1u8; 16]]))]);
        let art = Ini::parse(b"[MOCKBLD]\nFoundation=1x1\n").unwrap();
        let theater = super::super::theater_info("temperate");
        assert!(
            resolve_bib_layer(&lib, &art, &theater, art.section("MOCKBLD"), false, true).is_none(),
            "no BibShape key"
        );
        let art_missing = Ini::parse(b"[MOCKBLD]\nBibShape=MISSINGBIB\n").unwrap();
        assert!(
            resolve_bib_layer(
                &lib,
                &art_missing,
                &theater,
                art_missing.section("MOCKBLD"),
                false,
                true
            )
            .is_none(),
            "missing SHP stays None"
        );
        let art_none = Ini::parse(b"[MOCKBLD]\nBibShape=none\n").unwrap();
        assert!(
            resolve_bib_layer(
                &lib,
                &art_none,
                &theater,
                art_none.section("MOCKBLD"),
                false,
                true
            )
            .is_none()
        );
    }

    #[test]
    fn bib_layer_single_frame_and_damage_shadow_split() {
        let px = [1u8; 16];
        // 1 body frame, no shadow half → damaged stays 0.
        let single = raw_shp(4, 4, &[&px]);
        // 2 body + 2 shadow with parent Shadow.
        let split = raw_shp(4, 4, &[&px, &px, &px, &px]);
        let (_root, lib) = bib_fixture_lib(&[
            ("mockbody.shp", &raw_shp(4, 4, &[&px, &px])),
            ("singlebib.shp", &single),
            ("splitbib.shp", &split),
        ]);
        let theater = super::super::theater_info("temperate");

        let art_single = Ini::parse(b"[MOCKBLD]\nBibShape=SINGLEBIB\nShadow=yes\n").unwrap();
        let one = resolve_bib_layer(
            &lib,
            &art_single,
            &theater,
            art_single.section("MOCKBLD"),
            false,
            true,
        )
        .expect("single bib");
        assert_eq!(one.shadow_start, 0);
        assert_eq!(one.body_frames, 1);
        assert_eq!(bib_frame(true, one.body_frames), 0);

        let art_split = Ini::parse(b"[MOCKBLD]\nBibShape=SPLITBIB\nShadow=yes\n").unwrap();
        let two = resolve_bib_layer(
            &lib,
            &art_split,
            &theater,
            art_split.section("MOCKBLD"),
            false,
            true,
        )
        .expect("split bib");
        assert_eq!(two.shadow_start, 2);
        assert_eq!(two.body_frames, 2);
        assert_eq!(bib_frame(false, two.body_frames), 0);
        assert_eq!(bib_frame(true, two.body_frames), 1);

        // Parent Shadow=no → no half-page even with even frame count.
        let art_noshadow = Ini::parse(b"[MOCKBLD]\nBibShape=SPLITBIB\nShadow=no\n").unwrap();
        let flat = resolve_bib_layer(
            &lib,
            &art_noshadow,
            &theater,
            art_noshadow.section("MOCKBLD"),
            false,
            false,
        )
        .expect("no parent shadow");
        assert_eq!(flat.shadow_start, 0);
        assert_eq!(flat.body_frames, 4);
    }

    #[test]
    fn bib_layer_theater_ext_and_image_redirect() {
        let px = [2u8; 16];
        let (_root, lib) = bib_fixture_lib(&[
            ("mockbody.shp", &raw_shp(4, 4, &[&px])),
            ("apronbib.tem", &raw_shp(6, 6, &[&[3u8; 36]])),
            ("leafbib.shp", &raw_shp(5, 5, &[&[4u8; 25]])),
        ]);
        let theater = super::super::theater_info("temperate");

        let art_tem = Ini::parse(b"[MOCKBLD]\nTheater=yes\nBibShape=APRONBIB\n").unwrap();
        let tem = resolve_bib_layer(
            &lib,
            &art_tem,
            &theater,
            art_tem.section("MOCKBLD"),
            true,
            true,
        )
        .expect("theater bib");
        assert_eq!(tem.shp, "apronbib.tem");

        let art_redir =
            Ini::parse(b"[MOCKBLD]\nBibShape=APRONBIB\n[APRONBIB]\nImage=LEAFBIB\n").unwrap();
        let redir = resolve_bib_layer(
            &lib,
            &art_redir,
            &theater,
            art_redir.section("MOCKBLD"),
            false,
            true,
        )
        .expect("redirect bib");
        assert_eq!(redir.shp, "leafbib.shp");
    }

    #[test]
    fn building_bib_independent_canvas_and_cache_hit() {
        let body_px = [1u8; 4 * 4];
        let bib_px = [5u8; 8 * 8];
        let (_root, lib) = bib_fixture_lib(&[
            ("mockbld.shp", &raw_shp(4, 4, &[&body_px, &body_px])),
            (
                "mockbib.shp",
                &raw_shp(8, 8, &[&bib_px, &bib_px, &bib_px, &bib_px]),
            ),
        ]);
        let rules = Ini::parse(b"[MOCKBLD]\nImage=MOCKBLD\n").unwrap();
        let art_ini =
            Ini::parse(b"[MOCKBLD]\nFoundation=1x1\nBibShape=MOCKBIB\nShadow=yes\n").unwrap();
        let mut art = test_art_with_palette(rules, art_ini);

        let (bib_img, ox, oy) = art
            .building_bib(&lib, "MOCKBLD", 0, false)
            .expect("bib draw");
        assert_eq!(bib_img.w, 8);
        assert_eq!(bib_img.h, 8);
        let (expect_ox, expect_oy) = super::super::building_sprite_offset(8, 8);
        assert_eq!((ox, oy), (expect_ox, expect_oy));

        // Cache hit returns borrowed same dimensions; no second key for same inputs.
        let before = art.cache.len();
        let (again, _, _) = art
            .building_bib(&lib, "MOCKBLD", 0, false)
            .expect("bib cache hit");
        assert_eq!(again.w, 8);
        assert_eq!(art.cache.len(), before);

        // Damaged selects frame 1 — distinct cache entry.
        let _ = art
            .building_bib(&lib, "MOCKBLD", 0, true)
            .expect("damaged bib");
        assert!(art.cache.len() > before);

        // Body composite stays independent (no bib pixels / size).
        let (body, _, _) = art
            .building_sprite(&lib, "MOCKBLD", 0, 0, StructurePose::default())
            .expect("body");
        assert_eq!(body.w, 4);
        assert_eq!(body.h, 4);

        // No BibShape → None; body still draws.
        let rules2 = Ini::parse(b"[NOBIB]\nImage=NOBIB\n").unwrap();
        let art2 = Ini::parse(b"[NOBIB]\nFoundation=1x1\nShadow=yes\n").unwrap();
        let (_root2, lib2) = bib_fixture_lib(&[("nobib.shp", &raw_shp(4, 4, &[&body_px]))]);
        let mut art_nobib = test_art_with_palette(rules2, art2);
        assert!(art_nobib.building_bib(&lib2, "NOBIB", 0, false).is_none());
        assert!(
            art_nobib
                .building_sprite(&lib2, "NOBIB", 0, 0, StructurePose::default())
                .is_some()
        );
    }

    #[test]
    fn factory_door_cache_key_uses_frames_not_raw_time() {
        let mut plan = sample_plan(450, 4);
        plan.door = Some(sample_door_layers(450, 4));
        plan.overlays.push(OverlayLayer {
            z_adjust: 0,
            y_sort: 0,
            key: "ActiveAnim",
            x: 0,
            y: 0,
            normal: AnimVariant {
                ground_sort: None,
                shp: "active.shp".into(),
                shadow_start: 0,
                lead: 0,
                start: 0,
                count: 4,
                rate: 450,
                reverse: false,
                loop_count: -1,
                normalized: false,
                normal_light: false,
            },
            damaged: None,
            garrisoned: None,
            outage: Outage::Hold,
            blackout: false,
        });

        // rate 450 → ticks/elapsed 0 and 1 share visible frame 0.
        let under_a = factory_door_cache_key(
            "GAWEAP",
            0,
            DoorPose::default(),
            false,
            door_clock(0),
            &plan,
        )
        .expect("under");
        let under_b = factory_door_cache_key(
            "GAWEAP",
            0,
            DoorPose {
                elapsed: 1,
                ..DoorPose::default()
            },
            false,
            door_clock(99),
            &plan,
        )
        .expect("under");
        assert_eq!(under_a, under_b);
        assert!(under_a.contains("UnderDoorAnim:0"));
        assert!(!under_a.contains("|99"));
        assert!(!under_a.contains("ActiveAnim:"));

        let front_a =
            factory_door_cache_key("GAWEAP", 0, DoorPose::default(), true, door_clock(0), &plan)
                .expect("front");
        let front_b = factory_door_cache_key(
            "GAWEAP",
            0,
            DoorPose {
                elapsed: 1,
                ..DoorPose::default()
            },
            true,
            door_clock(1),
            &plan,
        )
        .expect("front");
        assert_eq!(front_a, front_b);
        assert!(front_a.contains("DeployingAnim:0"));
        assert!(front_a.contains("ActiveAnim:0"));
        assert!(!front_a.contains("IdleAnim:"));

        // Frame advance on door elapsed changes under key; tick alone does not.
        let under_next = factory_door_cache_key(
            "GAWEAP",
            0,
            DoorPose {
                elapsed: 2,
                ..DoorPose::default()
            },
            false,
            door_clock(0),
            &plan,
        )
        .expect("under");
        assert_ne!(under_a, under_next);
        assert!(under_next.contains("UnderDoorAnim:1"));

        // Damaged selects damaged door sheets in the key identity via damaged flag.
        let dmg = factory_door_cache_key(
            "GAWEAP",
            0,
            DoorPose {
                damaged: true,
                ..DoorPose::default()
            },
            false,
            door_clock(0),
            &plan,
        )
        .expect("dmg");
        assert_ne!(under_a, dmg);
        assert!(dmg.contains("|1|0|"));

        // A factory reuses the body attachment's clock while drawing the
        // front sheet. Door elapsed and animation speed are independent.
        let active = &mut plan.overlays.last_mut().unwrap().normal;
        active.normalized = true;
        active.rate = 220;
        for (speed, expected) in [(3, "ActiveAnim:1"), (4, "ActiveAnim:0")] {
            let time = DoorClock {
                tick: 4,
                speed,
                steps: None,
            };
            let door = DoorPose {
                elapsed: 2,
                ..DoorPose::default()
            };
            let key = factory_door_cache_key("GAWEAP", 0, door, true, time, &plan).unwrap();
            assert!(key.contains(expected));
            assert!(key.contains("DeployingAnim:1"));
            let clock = OverlayClock {
                tick: time.tick,
                speed,
                head: None,
                servicing: false,
                absorber: None,
                housing: None,
                steps: None,
            };
            let body = composite_key("GAWEAP", 0, clock, &StructurePose::default(), &plan);
            assert!(body.contains(expected));
        }
    }

    #[test]
    fn factory_door_plan_requires_both_layers() {
        let px = [1u8; 16];
        let (_root, lib) = bib_fixture_lib(&[
            ("mockweap.shp", &raw_shp(4, 4, &[&px, &px])),
            ("underdoor.shp", &raw_shp(4, 4, &[&px, &px, &px, &px])),
            ("deploydoor.shp", &raw_shp(4, 4, &[&px, &px, &px, &px])),
        ]);
        let theater = super::super::theater_info("temperate");

        let both = Ini::parse(
            b"[MOCKWEAP]\nFoundation=1x1\nUnderDoorAnim=UNDERDOOR\nDeployingAnim=DEPLOYDOOR\n\
              [UNDERDOOR]\nLoopCount=-1\nRate=900\n\
              [DEPLOYDOOR]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        let doors = load_factory_door_layers(&lib, &both, &theater, both.section("MOCKWEAP"))
            .expect("both doors");
        assert_eq!(doors.under.key, "UnderDoorAnim");
        assert_eq!(doors.deploying.key, "DeployingAnim");
        let roof = Ini::parse(
            b"[MOCKWEAP]\nUnderRoofDoorAnim=UNDERDOOR\nRoofDeployingAnim=DEPLOYDOOR\n[UNDERDOOR]\nRate=900\n[DEPLOYDOOR]\nRate=900\n",
        ).unwrap();
        let mut plan = sample_plan(450, 4);
        plan.door = Some(doors);
        plan.roof = load_factory_layers(
            &lib,
            &roof,
            &theater,
            roof.section("MOCKWEAP"),
            "UnderRoofDoorAnim",
            "RoofDeployingAnim",
        );
        for front in [false, true] {
            let key = |roof| {
                factory_door_cache_key(
                    "MOCKWEAP",
                    0,
                    DoorPose {
                        roof,
                        ..DoorPose::default()
                    },
                    front,
                    door_clock(0),
                    &plan,
                )
                .unwrap()
            };
            assert_ne!(key(false), key(true));
        }

        let only_under = Ini::parse(
            b"[MOCKWEAP]\nFoundation=1x1\nUnderDoorAnim=UNDERDOOR\n\
              [UNDERDOOR]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        assert!(
            load_factory_door_layers(&lib, &only_under, &theater, only_under.section("MOCKWEAP"))
                .is_none()
        );

        let only_deploy = Ini::parse(
            b"[MOCKWEAP]\nFoundation=1x1\nDeployingAnim=DEPLOYDOOR\n\
              [DEPLOYDOOR]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        assert!(
            load_factory_door_layers(
                &lib,
                &only_deploy,
                &theater,
                only_deploy.section("MOCKWEAP")
            )
            .is_none()
        );

        let missing_shp = Ini::parse(
            b"[MOCKWEAP]\nFoundation=1x1\nUnderDoorAnim=UNDERDOOR\nDeployingAnim=NOSUCH\n\
              [UNDERDOOR]\nLoopCount=-1\nRate=900\n\
              [NOSUCH]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        assert!(
            load_factory_door_layers(
                &lib,
                &missing_shp,
                &theater,
                missing_shp.section("MOCKWEAP")
            )
            .is_none()
        );
    }

    #[test]
    fn factory_door_layers_damaged_anim_offsets_and_fallback() {
        let body = [1u8; 4 * 4];
        let under = [2u8; 6 * 6];
        let deploy = [3u8; 8 * 8];
        let under_d = [4u8; 6 * 6];
        let deploy_d = [5u8; 8 * 8];
        let active = [6u8; 5 * 5];
        let (_root, lib) = bib_fixture_lib(&[
            ("mockweap.shp", &raw_shp(4, 4, &[&body, &body])),
            (
                "underdoor.shp",
                &raw_shp(6, 6, &[&under, &under, &under, &under]),
            ),
            (
                "deploydoor.shp",
                &raw_shp(8, 8, &[&deploy, &deploy, &deploy, &deploy]),
            ),
            (
                "underdoord.shp",
                &raw_shp(6, 6, &[&under_d, &under_d, &under_d, &under_d]),
            ),
            (
                "deploydoord.shp",
                &raw_shp(8, 8, &[&deploy_d, &deploy_d, &deploy_d, &deploy_d]),
            ),
            (
                "mockactive.shp",
                &raw_shp(5, 5, &[&active, &active, &active, &active]),
            ),
        ]);
        let rules = Ini::parse(b"[MOCKWEAP]\nImage=MOCKWEAP\n").unwrap();
        let art_ini = Ini::parse(
            b"[MOCKWEAP]\nFoundation=1x1\nShadow=yes\n\
              UnderDoorAnim=UNDERDOOR\nUnderDoorAnimX=-2\nUnderDoorAnimY=1\n\
              UnderDoorAnimDamaged=UNDERDOORD\n\
              DeployingAnim=DEPLOYDOOR\nDeployingAnimX=3\nDeployingAnimY=-4\n\
              DeployingAnimDamaged=DEPLOYDOORD\n\
              ActiveAnim=MOCKACTIVE\nActiveAnimX=1\nActiveAnimY=-1\n\
              IdleAnim=MOCKACTIVE\n\
              [UNDERDOOR]\nLoopCount=-1\nRate=900\n\
              [UNDERDOORD]\nLoopCount=-1\nRate=900\n\
              [DEPLOYDOOR]\nLoopCount=-1\nRate=450\n\
              [DEPLOYDOORD]\nLoopCount=-1\nRate=450\n\
              [MOCKACTIVE]\nLoopCount=-1\nRate=900\n",
        )
        .unwrap();
        let mut art = test_art_with_palette(rules, art_ini);

        let (back, box_, boy) = art
            .factory_door(&lib, "MOCKWEAP", 0, 0, DoorPose::default(), false)
            .expect("under door");
        assert_eq!(back.w, 6);
        assert_eq!(back.h, 6);
        let (expect_ox, expect_oy) = super::super::building_sprite_offset(6, 6);
        assert_eq!(
            (box_, boy),
            (expect_ox.saturating_add(-2), expect_oy.saturating_add(1))
        );

        let (face, fox, foy) = art
            .factory_door(&lib, "MOCKWEAP", 0, 0, DoorPose::default(), true)
            .expect("front door");
        // Deploying 8x8 at (3,-4) plus Active 5x5 at (1,-1) → composite spans both.
        assert!(face.w >= 8);
        assert!(face.h >= 8);
        let (deploy_ox, deploy_oy) = super::super::building_sprite_offset(8, 8);
        let (active_ox, active_oy) = super::super::building_sprite_offset(5, 5);
        let expect_fox = deploy_ox.saturating_add(3).min(active_ox.saturating_add(1));
        let expect_foy = deploy_oy
            .saturating_add(-4)
            .min(active_oy.saturating_add(-1));
        assert_eq!((fox, foy), (expect_fox, expect_foy));

        // Damaged substitutes door sheets; still returns both layers.
        let before = art.cache.len();
        let (back_d, _, _) = art
            .factory_door(
                &lib,
                "MOCKWEAP",
                0,
                0,
                DoorPose {
                    damaged: true,
                    ..DoorPose::default()
                },
                false,
            )
            .expect("damaged under");
        assert_eq!(back_d.w, 6);
        let (face_d, _, _) = art
            .factory_door(
                &lib,
                "MOCKWEAP",
                0,
                0,
                DoorPose {
                    damaged: true,
                    ..DoorPose::default()
                },
                true,
            )
            .expect("damaged front");
        assert!(face_d.w >= 8);
        assert!(art.cache.len() > before);

        // Door frame advances with delivery elapsed (rate 900 → 1 frame/tick).
        let plan = art.building_plan(&lib, "MOCKWEAP").unwrap();
        let key0 = factory_door_cache_key(
            "MOCKWEAP",
            0,
            DoorPose::default(),
            false,
            door_clock(10),
            &plan,
        )
        .unwrap();
        let key1 = factory_door_cache_key(
            "MOCKWEAP",
            0,
            DoorPose {
                elapsed: 1,
                ..DoorPose::default()
            },
            false,
            door_clock(10),
            &plan,
        )
        .unwrap();
        assert_ne!(key0, key1);
        assert!(key0.contains("UnderDoorAnim:0"));
        assert!(key1.contains("UnderDoorAnim:1"));

        // Front Active advances with tick; Deploying stays on elapsed frame 0 (rate 450).
        let f0 = factory_door_cache_key(
            "MOCKWEAP",
            0,
            DoorPose::default(),
            true,
            door_clock(0),
            &plan,
        )
        .unwrap();
        let f1 = factory_door_cache_key(
            "MOCKWEAP",
            0,
            DoorPose::default(),
            true,
            door_clock(1),
            &plan,
        )
        .unwrap();
        assert_ne!(f0, f1);
        assert!(f0.contains("ActiveAnim:0"));
        assert!(f1.contains("ActiveAnim:1"));
        assert!(f0.contains("DeployingAnim:0"));
        assert!(f1.contains("DeployingAnim:0"));

        // Missing door art → None both sides; regular body still available.
        let rules2 = Ini::parse(b"[NODOOR]\nImage=NODOOR\n").unwrap();
        let art2 = Ini::parse(b"[NODOOR]\nFoundation=1x1\nShadow=yes\n").unwrap();
        let (_root2, lib2) = bib_fixture_lib(&[("nodoor.shp", &raw_shp(4, 4, &[&body]))]);
        let mut art_nodoor = test_art_with_palette(rules2, art2);
        assert!(
            art_nodoor
                .factory_door(&lib2, "NODOOR", 0, 0, DoorPose::default(), false)
                .is_none()
        );
        assert!(
            art_nodoor
                .factory_door(&lib2, "NODOOR", 0, 0, DoorPose::default(), true)
                .is_none()
        );
        assert!(
            art_nodoor
                .building_sprite(&lib2, "NODOOR", 0, 0, StructurePose::default())
                .is_some()
        );

        // Cache hit: same door inputs do not grow the cache.
        let cached_before = art.cache.len();
        let _ = art
            .factory_door(&lib, "MOCKWEAP", 0, 0, DoorPose::default(), false)
            .expect("under cache hit");
        let _ = art
            .factory_door(&lib, "MOCKWEAP", 0, 0, DoorPose::default(), true)
            .expect("front cache hit");
        assert_eq!(art.cache.len(), cached_before);
    }

    pub(super) fn test_art_with_palette(rules: Ini, art_ini: Ini) -> Art {
        let mut pal = [0u8; 768];
        pal[3] = 63;
        pal[4] = 56;
        pal[5] = 20;
        let neutral_rgb = light_grey_rgb(&rules);
        let palette = Some(Palette::parse(&pal).expect("pal"));
        Art {
            effects: Default::default(),
            infantry_fire: Default::default(),
            vehicle_fire: Default::default(),
            recoil: Default::default(),
            attachments: Default::default(),
            vehicle_layers: Default::default(),
            deployments: Default::default(),
            campaign_paints: Vec::new(),
            local_house: None,
            building_scheme: None,
            house_palettes: super::super::house_ramp::palettes(
                palette.as_ref(),
                &rules,
                neutral_rgb,
            ),
            voxel_pages: None,
            beams: Default::default(),
            theater: super::super::theater_info("temperate"),
            rules,
            art_ini,
            palette,
            player_color: 0,
            seat_colors: [None; 10],
            pips: crate::pips::Pips::default(),
            neutral_rgb,
            types: HashMap::new(),
            shapes: std::cell::RefCell::new(HashMap::new()),
            building_plans: std::cell::RefCell::new(HashMap::new()),
            animation_speed: 3,
            building_relief: None,
            cache: HashMap::new(),
            order: std::collections::VecDeque::new(),
            cache_bytes: 0,
            key_buf: String::new(),
            idle_action_ticks: 0,
            shovel: Default::default(),
        }
    }

    #[test]
    fn shared_relief_prefers_the_profile_and_skips_missing_or_corrupt_sheets() {
        use crate::library::ProfileId;
        let base = raw_shp(1, 1, &[&[64]]);
        let expansion = raw_shp(1, 1, &[&[66]]);
        let (_root, lib) =
            bib_fixture_lib(&[("buildngz.shp", &base), ("buildngz.sha", &expansion)]);
        assert_eq!(depth::load_relief(&lib).unwrap().pixels, [64]);
        let yuri = depth::read_relief(&lib, ProfileId::Yuri).unwrap();
        assert_eq!(yuri.pixels, [66]);
        let (_root, lib) = bib_fixture_lib(&[("buildngz.shp", &base), ("buildngz.sha", b"bad")]);
        assert_eq!(
            depth::read_relief(&lib, ProfileId::Yuri).unwrap().pixels,
            [64]
        );
        let (_root, lib) =
            bib_fixture_lib(&[("buildngz.shp", b"bad"), ("buildngz.sha", &expansion)]);
        assert_eq!(depth::load_relief(&lib).unwrap().pixels, [66]);
        let (_root, lib) = bib_fixture_lib(&[("buildngz.shp", &base)]);
        assert_eq!(
            depth::read_relief(&lib, ProfileId::Yuri).unwrap().pixels,
            [64]
        );
        let (_root, lib) = bib_fixture_lib(&[("buildngz.shp", b"bad")]);
        assert!(depth::load_relief(&lib).is_none());
        let (_root, lib) = bib_fixture_lib(&[]);
        assert!(depth::load_relief(&lib).is_none());
    }

    pub(super) fn raw_shp(w: i16, h: i16, frames: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0i16.to_le_bytes());
        bytes.extend_from_slice(&w.to_le_bytes());
        bytes.extend_from_slice(&h.to_le_bytes());
        bytes.extend_from_slice(&(frames.len() as i16).to_le_bytes());
        let header_end = 8 + frames.len() * 24;
        let mut payloads = Vec::new();
        for pixels in frames {
            let offset = (header_end + payloads.len()) as i32;
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&h.to_le_bytes());
            bytes.push(1);
            bytes.extend_from_slice(&[0, 0, 0]);
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&0i32.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            payloads.extend_from_slice(pixels);
        }
        bytes.extend_from_slice(&payloads);
        bytes
    }

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn td_mix(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        push_u16(&mut bytes, files.len() as u16);
        let data_size: u32 = files.iter().map(|(_, p)| p.len() as u32).sum();
        push_u32(&mut bytes, data_size);
        let mut rel = 0u32;
        for (name, payload) in files {
            push_u32(&mut bytes, rera21_assets::mix::hash_filename(name));
            push_u32(&mut bytes, rel);
            push_u32(&mut bytes, payload.len() as u32);
            rel = rel.saturating_add(payload.len() as u32);
        }
        for (_, payload) in files {
            bytes.extend_from_slice(payload);
        }
        bytes
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(path).unwrap();
        f.write_all(bytes).unwrap();
    }

    /// Owns one exclusively created fixture directory; Drop removes only that path.
    pub(super) struct BibFixtureRoot {
        path: PathBuf,
    }

    impl Drop for BibFixtureRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    pub(super) fn bib_fixture_lib(extra: &[(&str, &[u8])]) -> (BibFixtureRoot, Library) {
        use std::io::ErrorKind;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);

        let root = loop {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let mut candidate = std::env::temp_dir();
            candidate.push(format!("rera21-bib-{}-{}", std::process::id(), n));
            match fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create bib fixture dir: {err}"),
            }
        };

        let nested = td_mix(&[("c.ini", b"1")]);
        write_bytes(
            &root.join("language.mix"),
            &td_mix(&[("cache.mix", nested.as_slice())]),
        );
        write_bytes(
            &root.join("ra2.mix"),
            &td_mix(&[
                ("cache.mix", nested.as_slice()),
                ("load.mix", nested.as_slice()),
                ("local.mix", nested.as_slice()),
                ("neutral.mix", nested.as_slice()),
                ("conquer.mix", nested.as_slice()),
                ("generic.mix", nested.as_slice()),
                ("isogen.mix", nested.as_slice()),
                ("cameo.mix", nested.as_slice()),
            ]),
        );
        write_bytes(&root.join("multi.mix"), &td_mix(&[("m.ini", b"1")]));

        for (name, bytes) in extra {
            write_bytes(&root.join(name), bytes);
        }

        let lib = Library::open(std::slice::from_ref(&root), "ra2").expect("open bib fixture");
        (BibFixtureRoot { path: root }, lib)
    }
}
