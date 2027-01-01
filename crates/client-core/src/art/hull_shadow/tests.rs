use super::super::tests::tiny_vxl_kit;
use super::super::{
    Incline, ModelPose, Paint, Palette, Role, VoxelPalette, VoxelPass, rasterize_voxel_parts,
    rasterize_vxl, voxel_layers,
};
use super::*;
use rera21_assets::voxel::Hva;

const FULL: HullShadow = HullShadow {
    section: 0,
    half_size: false,
};
const HALF: HullShadow = HullShadow {
    half_size: true,
    ..FULL
};
const LEVEL: [f32; 12] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];

/// A deck of 48 by 24 voxels, so high that it does not cover its shadow.
fn deck() -> VxlPart {
    let mut part = tiny_vxl_kit(48 * 24).parts.pop().unwrap();
    part.hva = None;
    let section = &mut part.sections[0];
    (section.min, section.max) = ([-24., -12., 0.], [24., 12., 41.]);
    section.size = [48, 24, 41];
    for (i, v) in (0_usize..).zip(&mut section.voxels) {
        (v.x, v.y, v.z) = ((i % 48) as u8, (i / 48) as u8, 40);
    }
    part
}

fn pose(shadow: HullShadow, frame: usize) -> ModelPose {
    ModelPose {
        hull: 0.6,
        mount: Default::default(),
        frame,
        incline: Incline::default(),
        shadow: Some(shadow),
    }
}

fn with_colors<T>(draw: impl FnOnce(VoxelPalette<'_>) -> T) -> T {
    let colors = Palette::parse(&[63; 768]).unwrap();
    draw(VoxelPalette {
        colors: &colors,
        pages: None,
    })
}

/// Left, top, right and bottom of the shadow, relative to the footpoint.
fn shaded(rgba: &[u8], width: usize, (x, y): (i32, i32)) -> [i32; 4] {
    let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for (i, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        if p[3] == SHADOW_A {
            let (x, y) = (x + (i % width) as i32, y + (i / width) as i32);
            let [left, top, right, bottom] = bounds;
            bounds = [left.min(x), top.min(y), right.max(x), bottom.max(y)];
        }
    }
    bounds
}

fn shadow_of(plane: &voxel_layers::Plane) -> [i32; 4] {
    shaded(&plane.rgba, plane.w, (plane.x, plane.y))
}

#[test]
fn aircraft_types_halve_their_shadow_and_other_types_have_to_ask_for_it() {
    let rules = Ini::parse(
        b"[AircraftTypes]\n0=PLANE\n1=DRONE\n2=ROCKET\n[VehicleTypes]\n0=TANK\n1=BLIMP\n\
          [DRONE]\nConsideredAircraft=no\n[ROCKET]\nNoShadow=yes\n\
          [TANK]\nStrength=1\n[BLIMP]\nConsideredAircraft=yes\n",
    )
    .unwrap();
    let art = Ini::parse(b"[BLIMP]\nShadowIndex=2\n").unwrap();
    let read = |id| HullShadow::read(&rules, &art, id, id);
    assert_eq!(read("PLANE"), Some(HALF));
    assert_eq!(read("DRONE"), Some(FULL));
    assert_eq!(read("TANK"), Some(FULL));
    assert_eq!(read("BLIMP"), Some(HullShadow { section: 2, ..HALF }));
    assert_eq!(read("ROCKET"), None);
}

#[test]
fn a_half_size_shadow_keeps_its_centre_in_the_air_and_on_the_ground() {
    let parts = [deck()];
    with_colors(|colors| {
        let [full, half] = [FULL, HALF].map(|shadow| {
            let pass = VoxelPass::GroundProjection(shadow);
            let air = rasterize_voxel_parts(&parts, colors, 0.6, Default::default(), 0, pass);
            let landed = rasterize_vxl(&parts, colors, pose(shadow, 0));
            let bounds = shadow_of(&air.unwrap());
            assert_eq!(shadow_of(&landed.unwrap()), bounds);
            bounds
        });
        assert!(full[2] - full[0] > 12, "{full:?}");
        let shift = [3, 0, 3, 0];
        for ((small, large), shift) in half.into_iter().zip(full).zip(shift) {
            let (small, large) = (small - shift, large - shift);
            assert!((2 * small - large).abs() <= 2, "{half:?} {full:?}");
        }
    });
}

#[test]
fn the_shadow_lies_on_the_lower_face_of_the_hull_right_of_its_centre() {
    let mut sunken = deck();
    // The box reaches below the footpoint. Its upper face stays in place.
    let section = &mut sunken.sections[0];
    section.min[2] = -41.;
    section.size[2] = 82;
    for v in &mut section.voxels {
        v.z += 41;
    }
    with_colors(|colors| {
        let bounds = |part: &VxlPart, shadow| {
            let parts = std::slice::from_ref(part);
            shadow_of(&rasterize_vxl(parts, colors, pose(shadow, 0)).unwrap())
        };
        let [left, _, right, _] = bounds(&deck(), FULL);
        assert!((left + right - 6).abs() <= 2, "{left} {right}");
        for (shadow, drop) in [(FULL, 41.), (HALF, 20.5)] {
            let level = bounds(&deck(), shadow);
            let lower = bounds(&sunken, shadow);
            let drop = (drop * HEIGHT * UNIT_SCALE).round() as i32;
            for (side, moved) in [0, drop, 0, drop].into_iter().enumerate() {
                assert!((lower[side] - level[side] - moved).abs() <= 1, "{shadow:?}");
            }
        }
    });
}

#[test]
fn only_the_named_section_casts_a_shadow_and_it_does_not_follow_the_animation() {
    let alone = deck();
    let mut part = deck();
    part.sections[0].name = "hull".into();
    let mut rotor = part.sections[0].clone();
    rotor.name = "rotor".into();
    part.sections.insert(0, rotor);
    let shifted = |x| {
        let mut m = LEVEL;
        m[3] = x;
        m
    };
    part.hva = Some(Hva {
        names: vec!["rotor".into(), "hull".into()],
        frames: vec![
            vec![shifted(-30.), LEVEL],
            vec![shifted(-40.), shifted(-9.)],
        ],
    });
    let named = HullShadow { section: 1, ..FULL };
    with_colors(|colors| {
        let expected = shadow_of(&rasterize_vxl(&[alone], colors, pose(FULL, 0)).unwrap());
        let parts = [part];
        for frame in [0, 1] {
            let plane = rasterize_vxl(&parts, colors, pose(named, frame)).unwrap();
            assert_eq!(shadow_of(&plane), expected, "frame {frame}");
        }
    });
}

#[test]
fn types_that_share_a_model_keep_their_own_shadows() {
    let mut turret = tiny_vxl_kit(1).parts.pop().unwrap();
    turret.role = Role::Turret;
    let parts = [deck(), turret];
    with_colors(|colors| {
        let mut layers = voxel_layers::Layers::default();
        let [full, half] = [FULL, HALF].map(|shadow| {
            let sprite = layers
                .composite("shared", &parts, colors, Paint(0), pose(shadow, 0))
                .unwrap();
            shaded(&sprite.image.pixels, sprite.image.w, (sprite.ox, sprite.oy))
        });
        assert!(full[2] > half[2] && full[0] < half[0]);
    });
}
