//! Airborne artwork and ground projections.

use super::{
    Art, CachedSprite, Image, Ini, Library, Playback, Shp, ShpAnchor, SpritePose, TypeKind,
    VoxelPass, blit_frame_indices, facing8_to_rad, flag_no, flag_yes, load_vxl_vehicle_kit,
    rasterize_voxel_parts, sequence_frame, shp_sprite_offset, voxel_display_yaw, yaw32_to_rad,
};
use std::fmt::Write as _;
use std::rc::Rc;

/// Landing animation and stationary model are resolved once per vehicle type.
pub(super) struct Deployment {
    animation: Option<LandingClip>,
    stationary: Option<String>,
}

struct LandingClip {
    name: String,
    shadow: usize,
    start: usize,
    frames: u16,
    frame_ticks: u16,
}

impl LandingClip {
    fn load(lib: &Library, art: &Ini, name: &str) -> Option<Self> {
        let stem = art.get(name, "Image").unwrap_or(name).trim();
        let file = format!("{}.shp", stem.to_ascii_lowercase().trim_end_matches(".shp"));
        let data = lib.read(&file).ok()?;
        let count = Shp::parse(&data).ok()?.frame_count();
        Self::sequence(art, name, file, count)
    }

    fn sequence(art: &Ini, name: &str, file: String, count: usize) -> Option<Self> {
        let field = |key| art.get(name, key)?.trim().parse::<usize>().ok();
        let shadow = if flag_yes(art.get(name, "Shadow")) && count % 2 == 0 {
            count / 2
        } else {
            0
        };
        let body = count - shadow;
        let start = field("Start").unwrap_or(0);
        let end = field("End")
            .filter(|&v| v > start)
            .unwrap_or(body)
            .min(body);
        let rate = field("Rate").filter(|&v| v > 0).unwrap_or(900);
        if end <= start {
            return None;
        }
        Some(Self {
            name: file,
            shadow,
            start,
            frames: u16::try_from(end - start).ok()?,
            frame_ticks: (900 / rate).max(1) as u16,
        })
    }

    fn frame(&self, deployed: bool, elapsed: u32) -> Option<usize> {
        if !deployed && elapsed > self.handoff(false) {
            return None;
        }
        let stage = elapsed / u32::from(self.frame_ticks);
        if stage >= u32::from(self.frames) {
            return None;
        }
        let index = if deployed {
            stage
        } else {
            u32::from(self.frames) - 1 - stage
        };
        Some(self.start + index as usize)
    }

    fn handoff(&self, deployed: bool) -> u32 {
        let stage = self.frames.saturating_sub(if deployed { 1 } else { 2 });
        1 + u32::from(stage) * u32::from(self.frame_ticks)
    }
}

pub(super) fn shadow_index(art: &Ini, section: &str) -> Option<usize> {
    if flag_yes(art.get(section, "NoShadow")) || flag_no(art.get(section, "Shadow")) {
        return None;
    }
    match art.get(section, "ShadowIndex") {
        Some(value) => value.trim().parse().ok(),
        None => Some(0),
    }
}

/// Flying infantry sheets may leave the shadow row empty. A small contact
/// shadow follows the projected feet, independent of facing or animation.
pub(super) fn infantry_contact_shadow() -> CachedSprite {
    const HALF_WIDTH: i32 = 4;
    const HALF_HEIGHT: i32 = 2;
    let mut pixels = Vec::with_capacity(9 * 5 * 4);
    for y in -HALF_HEIGHT..=HALF_HEIGHT {
        for x in -HALF_WIDTH..=HALF_WIDTH {
            let inside = x.abs() + y.abs() <= HALF_WIDTH;
            pixels.extend_from_slice(&[0, 0, 0, if inside { 128 } else { 0 }]);
        }
    }
    CachedSprite {
        bytes: pixels.len(),
        image: Image::new(9, 5, pixels),
        ox: -HALF_WIDTH,
        oy: -HALF_HEIGHT,
    }
}

impl Art {
    pub(crate) fn deployment_timing(lib: &Library, art: &Ini, name: &str) -> Option<(u16, u16)> {
        let clip = LandingClip::load(lib, art, name)?;
        Some((clip.frames, clip.frame_ticks))
    }

    /// The deployment sheet replaces the whole hull, including its shadow.
    /// The subsequent stationary model uses its own body and turret sections.
    pub(crate) fn landed_sprite(
        &mut self,
        lib: &Library,
        tid: &str,
        pose: SpritePose,
        (deployed, elapsed): (bool, u32),
    ) -> Option<(&Image, i32, i32)> {
        let deployment = if let Some(cached) = self.deployments.get(tid) {
            Rc::clone(cached)
        } else {
            let animation = self
                .rules
                .get(tid, "DeployingAnim")
                .and_then(|name| LandingClip::load(lib, &self.art_ini, name.trim()));
            let deployment = Rc::new(Deployment {
                animation,
                stationary: self.unloading_class(lib, tid),
            });
            self.deployments.insert(tid.into(), Rc::clone(&deployment));
            deployment
        };
        let model = if deployed {
            deployment.stationary.as_deref().unwrap_or(tid)
        } else {
            tid
        };
        if let Some(clip) = &deployment.animation
            && let Some(frame) = clip.frame(deployed, elapsed)
        {
            self.key_buf.clear();
            let _ = write!(
                self.key_buf,
                "{tid}|landing|{}|{frame}",
                pose.owner.sprite_key()
            );
            let attached = elapsed >= clip.handoff(deployed);
            if attached {
                let _ = write!(
                    self.key_buf,
                    "|{model}|{}|{:?}|{:?}|{}",
                    pose.facing,
                    pose.chassis_yaw32,
                    pose.turret_yaw32,
                    if deployed { 0 } else { pose.frame }
                );
            }
            if !self.cache.contains_key(&self.key_buf) {
                let team = pose.owner.paint(self);
                // Deployment SHPs are centered on the map anchor like infantry.
                if let Some(mut sprite) = self.raster_shp(
                    lib,
                    &clip.name,
                    frame,
                    clip.shadow,
                    team,
                    ShpAnchor::Infantry,
                ) {
                    if attached {
                        let key = self.key_buf.clone();
                        if let Some(body) = self.sprite_pose(lib, model, pose) {
                            sprite = super::building::overlay_unit(body, sprite);
                        }
                        self.key_buf = key;
                    }
                    self.insert_cache(self.key_buf.clone(), sprite);
                }
            }
            if self.cache.contains_key(&self.key_buf) {
                let hit = self.cache.get(&self.key_buf)?;
                return Some((&hit.image, hit.ox, hit.oy));
            }
        }
        self.sprite_pose(lib, model, pose)
    }

    /// Both passes resolve the same pose. Elevation and unit id never enter the
    /// raster cache because only the projected screen position changes with altitude.
    pub(crate) fn flight_sprite(
        &mut self,
        lib: &Library,
        tid: &str,
        clock: impl Into<Playback>,
        pose: SpritePose,
        windup: Option<usize>,
        shadow: bool,
    ) -> Option<(&Image, i32, i32)> {
        let Playback { tick, id } = clock.into();
        self.key_buf.clear();
        self.key_buf.push_str(tid.trim());
        self.key_buf.make_ascii_uppercase();
        if !self.types.contains_key(&self.key_buf) {
            self.resolve_type(lib, tid, pose.kind)?;
        }
        let kind = &self.types.get(&self.key_buf)?.as_ref()?.kind;
        let team = pose.owner.paint(self);
        let side = if shadow { 0 } else { pose.owner.sprite_key() };
        let _ = write!(self.key_buf, "|air|{}|{side}", u8::from(shadow));
        let rendered = match kind {
            TypeKind::VehicleVxl {
                stem,
                kit,
                rig,
                shadow_index,
            } => {
                let pass = if shadow {
                    VoxelPass::GroundProjection((*shadow_index)?)
                } else {
                    VoxelPass::Airframe(pose.incline)
                };
                let temporary = if kit.borrow().is_none() {
                    let loaded = load_vxl_vehicle_kit(lib, stem, rig)?;
                    self.install_vxl_kit(kit, loaded)
                } else {
                    None
                };
                let resident = kit.borrow();
                let model = temporary.as_ref().or(resident.as_ref())?;
                // Rotors have their own HVA cadence, including while hovering.
                // The silhouette uses only the designated hull section at rest.
                let frame = if shadow {
                    0
                } else {
                    model.animation_frame(tick as usize)
                };
                // Preserve the flight controller's continuous heading. A slow
                // airframe can traverse several visits within one ground bin.
                let body = pose
                    .chassis_yaw32
                    .map(yaw32_to_rad)
                    .unwrap_or_else(|| facing8_to_rad(pose.facing));
                let turret = (!shadow && model.parts.len() > 1)
                    .then_some(pose.turret_yaw32)
                    .flatten()
                    .map(voxel_display_yaw)
                    .map(yaw32_to_rad);
                let _ = write!(
                    self.key_buf,
                    "|{}|{}|{frame}",
                    body.to_bits(),
                    turret.unwrap_or(body).to_bits()
                );
                if !shadow && pose.incline.rocking() {
                    let _ = write!(self.key_buf, "|pitch{}", pose.incline.key());
                }
                if !self.cache.contains_key(&self.key_buf) {
                    let plane = rasterize_voxel_parts(
                        &model.parts,
                        super::VoxelPalette {
                            colors: self.house_palettes.get(team.0)?,
                            pages: self.voxel_pages.as_ref(),
                        },
                        body,
                        rig.mount(turret, rig.settled()),
                        frame,
                        pass,
                    )?;
                    Some(plane.sprite())
                } else {
                    None
                }
            }
            TypeKind::Infantry {
                shp,
                shadow_start,
                fire,
                ready,
                ..
            } => {
                let frame = windup
                    .or_else(|| self.flying_fire_frame(id?, tick, tid))
                    .or_else(|| fire.flight_frame(pose.facing, pose.frame != 0, pose.frame))
                    .unwrap_or_else(|| {
                        sequence_frame(
                            ready.start,
                            ready.frames,
                            ready.facing_mult,
                            pose.facing,
                            0,
                            *shadow_start,
                        )
                    });
                let _ = write!(self.key_buf, "|{frame}");
                self.flight_sheet_part(
                    lib,
                    shp,
                    frame,
                    *shadow_start,
                    shadow,
                    team,
                    ShpAnchor::Infantry,
                )
            }
            TypeKind::VehicleShp {
                shp,
                shadow_start,
                sheet,
            } => {
                let frame = sheet.frame(pose.facing, true, tick, None);
                let _ = write!(self.key_buf, "|{frame}");
                self.flight_sheet_part(
                    lib,
                    shp,
                    frame,
                    *shadow_start,
                    shadow,
                    team,
                    ShpAnchor::Vehicle,
                )
            }
            TypeKind::Building { .. } => return None,
        };
        if let Some(sprite) = rendered {
            self.insert_cache(self.key_buf.clone(), sprite);
        }
        let hit = self.cache.get(&self.key_buf)?;
        Some((&hit.image, hit.ox, hit.oy))
    }

    #[allow(clippy::too_many_arguments)]
    fn flight_sheet_part(
        &self,
        lib: &Library,
        name: &str,
        frame: usize,
        shadow_start: usize,
        shadow: bool,
        team: super::Paint,
        anchor: ShpAnchor,
    ) -> Option<CachedSprite> {
        if self.cache.contains_key(&self.key_buf) || (shadow && shadow_start == 0) {
            return None;
        }
        if shadow {
            let data = lib.read(name).ok()?;
            let shp = Shp::parse(&data).ok()?;
            let fr = shp.frame(shadow_start.checked_add(frame)?).ok()?;
            if anchor == ShpAnchor::Infantry && fr.pixels.iter().all(|&p| p == 0) {
                return Some(infantry_contact_shadow());
            }
            let (w, h) = (shp.width.max(1), shp.height.max(1));
            let mut image = Image::new(w, h, Vec::new());
            blit_frame_indices(
                &mut image,
                &fr,
                self.palette.as_ref()?,
                super::FrameKind::Shadow,
            );
            image.shp_bottom = Some(fr.y + fr.height as i32);
            let (ox, oy) = shp_sprite_offset(anchor, w, h);
            Some(CachedSprite {
                bytes: image.storage_bytes(),
                image,
                ox,
                oy,
            })
        } else {
            self.raster_shp(lib, name, frame, 0, team, anchor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::{LandingClip, shadow_index};
    use crate::canvas::as_pixels;
    use std::path::PathBuf;

    #[test]
    fn deployment_excludes_the_shadow_row_and_releases_early_in_reverse() {
        let art =
            Ini::parse(b"[Fold]\nRate=100\nShadow=yes\n[Alt]\nRate=950\nStart=3\nEnd=5").unwrap();
        let clip = LandingClip::sequence(&art, "Fold", "fold.shp".into(), 22).unwrap();
        assert_eq!((clip.shadow, clip.frames, clip.frame_ticks), (11, 11, 9));
        for (age, frame) in [
            (0, Some(0)),
            (8, Some(0)),
            (9, Some(1)),
            (90, Some(10)),
            (98, Some(10)),
            (99, None),
        ] {
            assert_eq!(clip.frame(true, age), frame);
        }
        for (age, frame) in [
            (0, Some(10)),
            (9, Some(9)),
            (80, Some(2)),
            (81, Some(1)),
            (82, Some(1)),
            (83, None),
        ] {
            assert_eq!(clip.frame(false, age), frame);
        }
        let alt = LandingClip::sequence(&art, "Alt", "other.shp".into(), 7).unwrap();
        assert_eq!((alt.shadow, alt.frames, alt.frame_ticks), (0, 2, 1));
        assert_eq!(alt.frame(true, 0), Some(3));
        assert_eq!(alt.frame(true, 1), Some(4));
        assert_eq!(alt.frame(true, 2), None);
        assert!(LandingClip::sequence(&art, "Alt", "short.shp".into(), 2).is_none());
    }

    #[test]
    fn flight_empty_infantry_shadow_centres_the_widest_row_on_the_ground_point() {
        let shadow = super::infantry_contact_shadow();
        assert_eq!((shadow.ox, shadow.oy), (-4, -2));
        let rows: Vec<_> = as_pixels(&shadow.image.pixels)
            .chunks(9)
            .map(|row| row.iter().filter(|p| p[3] == 128).count())
            .collect();
        assert_eq!(rows, [5, 7, 9, 7, 5]);
    }

    #[test]
    fn flight_uses_a_zero_based_shadow_section_and_honors_suppression() {
        let art = Ini::parse(
            b"[Body]\nVoxel=yes\n[Lift]\nShadowIndex=2\n[Hidden]\nShadow=no\n[Disabled]\nShadowIndex=-1",
        ).unwrap();
        assert_eq!(shadow_index(&art, "Body"), Some(0));
        assert_eq!(shadow_index(&art, "Lift"), Some(2));
        assert_eq!(shadow_index(&art, "Hidden"), None);
        assert_eq!(shadow_index(&art, "Disabled"), None);
    }

    #[test]
    #[ignore = "requires a local game data directory in RERA21_ASSETS"]
    fn mounted_flight_sections() {
        let path = PathBuf::from(std::env::var_os("RERA21_ASSETS").unwrap());
        let lib = Library::open(&[path], "yuri").unwrap();
        let rules = load_ini_chain(&lib, lib.rules_ini_names());
        let mut art = Art::new(&lib, "yuri", "temperate", rules);
        for id in [
            "SHAD", "SCHP", "ORCA", "BEAG", "ZEP", "DISK", "HORNET", "JUMPJET",
        ] {
            let infantry = id == "JUMPJET";
            let pose = SpritePose {
                kind: if infantry {
                    KIND_INFANTRY
                } else {
                    KIND_VEHICLE
                },
                owner: 0.into(),
                facing: 2,
                frame: 0,
                turret_model: 0,
                turret_yaw32: None,
                chassis_yaw32: None,
                incline: Default::default(),
                panicked: false,
                stance: None,
                idle: None,
            };
            let mut draw = |tick, shadow| {
                let (img, x, y) = art
                    .flight_sprite(&lib, id, tick, pose, None, shadow)
                    .unwrap_or_else(|| panic!("{id} tick {tick} shadow {shadow}"));
                let alpha = match (shadow, infantry) {
                    (true, true) => 128,
                    (true, false) => SHADOW_A,
                    (false, _) => 255,
                };
                let pixels = as_pixels(&img.pixels);
                assert!(
                    pixels.iter().any(|p| p[3] == alpha),
                    "{id} empty layer at {tick}, shadow {shadow}"
                );
                assert!(
                    pixels.iter().all(|p| p[3] == 0 || p[3] == alpha),
                    "{id} layer overlap"
                );
                (img.clone(), x, y)
            };
            let body = draw(0, false);
            let shade = draw(0, true);
            if matches!(id, "SHAD" | "SCHP") {
                assert_ne!(body, draw(1, false), "{id} rotor");
                assert_eq!(body, draw(2, false), "{id} HVA wrap");
                assert_eq!(shade, draw(1, true), "{id} moving shadow");
            } else if infantry {
                // The simulation supplies a local SHP phase. Changing the
                // world tick alone must not advance a stationary pose.
                assert!(body == draw(3, false));
                let mut hover = |phase| {
                    let frame = art
                        .infantry_flight_frame(&lib, id, pose.facing, false, phase)
                        .expect("hover sequence");
                    let (img, x, y) = art
                        .flight_sprite(&lib, id, 3, pose, Some(frame), false)
                        .expect("hover image");
                    (img.clone(), x, y)
                };
                assert!(body == hover(0));
                assert!(body != hover(1));
                assert!(body == hover(6));
            } else {
                assert_eq!(body, draw(1, false), "{id} static body");
            }
            if id == "SCHP" {
                assert_eq!(
                    Art::deployment_timing(&lib, &art.art_ini, "SCHPDEPL"),
                    Some((11, 9))
                );
                let mut landing = |deployed, elapsed| {
                    let (img, x, y) = art
                        .landed_sprite(&lib, id, pose, (deployed, elapsed))
                        .unwrap();
                    (img.clone(), x, y)
                };
                let open = landing(true, 0);
                assert_eq!(open, landing(true, 8));
                assert_ne!(open, landing(true, 9));
                assert_eq!(landing(true, 90), landing(false, 0));
                assert_ne!(landing(true, 90), landing(true, 91));
                assert_eq!(landing(true, 9), landing(false, 81));
                assert_ne!(landing(false, 81), landing(false, 82));
                let placed = landing(true, 99);
                assert_ne!(placed, landing(false, 83));
                let (model, x, y) = art.sprite_pose(&lib, "SCHD", pose).unwrap();
                assert_eq!(placed, (model.clone(), x, y));
            }
        }
    }
}
