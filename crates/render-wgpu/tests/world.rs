//! Exercise the real GLB fixture and both cameras in CI, even without a GPU.
use glam::{Mat4, Vec3};
use rera21_assets::glb::load_glb;
use rera21_client::camera::{CameraRig, Mode, RtsView};
use rera21_render_api::view::{EntityView, WorldView};

fn in_frame(points: &[[f32; 3]], camera: Mat4) -> usize {
    points
        .iter()
        .filter(|p| {
            let clip = camera * Vec3::from(**p).extend(1.0);
            clip.w > 0.0
                && clip.x.abs() < clip.w
                && clip.y.abs() < clip.w
                && (0.0..=clip.w).contains(&clip.z)
        })
        .count()
}

#[test]
fn relay_import_and_camera_round_trip_without_a_device() {
    let mesh = load_glb(include_bytes!("../../../examples/world/relay.glb")).unwrap();
    assert_eq!(mesh.positions.len(), 32_017);
    assert_eq!(mesh.indices.len(), 15_291 * 3);
    assert_eq!(mesh.positions.len(), mesh.colors.len());
    let observer = EntityView {
        id: 7,
        position: [0.0, -10.0, 0.1],
        yaw_radians: 0.0,
        eye_height: 1.85,
    };
    let snapshot = WorldView {
        tick: 41,
        entities: &[observer],
    };
    let mut rig = CameraRig::new(RtsView {
        focus: [0., 0., 3.35],
        span: 26.,
    })
    .unwrap();
    let rts = rig.view_projection(&snapshot, 1.6).unwrap();
    rig.enter_first_person(&snapshot, observer.id).unwrap();
    let eye = rig.view_projection(&snapshot, 1.6).unwrap();
    let overhead = in_frame(&mesh.positions, rts);
    let attached = in_frame(&mesh.positions, eye);
    assert!(overhead > 0 && attached > 0 && overhead != attached);
    let hidden = WorldView {
        tick: 42,
        entities: &[],
    };
    assert_eq!(rig.view_projection(&hidden, 1.6).unwrap(), rts);
    assert_eq!(rig.mode(), Mode::Rts);
    assert_eq!(snapshot.entities, &[observer]);
}
