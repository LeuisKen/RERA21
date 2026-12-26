//! Load one GLB and check a round trip through two projections of the same visible world.
use rera21_assets::glb::load_glb;
use rera21_client::camera::{CameraRig, Mode, RtsView};
use rera21_render_api::view::{EntityView, WorldView};
use rera21_render_wgpu::preview::{HEIGHT, Preview, WIDTH};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

fn save(path: &Path, pixels: &[u8]) -> Result<(), Box<dyn Error>> {
    let mut png = png::Encoder::new(fs::File::create(path)?, WIDTH, HEIGHT);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let mut writer = png.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let output = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("artifacts/world"), PathBuf::from);
    let bytes = include_bytes!("../../../examples/world/relay.glb");
    let mesh = load_glb(bytes)?;
    println!(
        "relay.glb: {} vertices, {} triangles",
        mesh.positions.len(),
        mesh.indices.len() / 3
    );
    let visible = [EntityView {
        id: 7,
        position: [0.0, -10.0, 0.1],
        yaw_radians: 0.0,
        eye_height: 1.85,
    }];
    let before = visible;
    let view = WorldView {
        tick: 41,
        entities: &visible,
    };
    let renderer = pollster::block_on(Preview::new(&mesh))?;
    let mut camera = CameraRig::new(RtsView {
        focus: [0.0, 0.0, 3.35],
        span: 26.0,
    })?;
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let rts = renderer.render(camera.view_projection(&view, aspect)?)?;
    camera.enter_first_person(&view, 7)?;
    let eye = renderer.render(camera.view_projection(&view, aspect)?)?;
    assert!(rts != eye, "observer image did not change");
    for image in [&rts, &eye] {
        let pixels = image.as_chunks::<4>().0;
        assert!(pixels.iter().any(|rgba| *rgba != pixels[0]), "empty frame");
    }
    camera.return_to_rts();
    let back = renderer.render(camera.view_projection(&view, aspect)?)?;
    assert_eq!(camera.mode(), Mode::Rts);
    assert!(rts == back, "RTS image changed after the round trip");
    assert_eq!(view.entities, &before);
    fs::create_dir_all(&output)?;
    save(&output.join("rts.png"), &rts)?;
    save(&output.join("observer.png"), &eye)?;
    fs::write(output.join("index.html"), include_str!("world.html"))?;
    println!(
        "PASS tick={} RTS -> observer -> identical RTS, saved to {}",
        view.tick,
        output.display()
    );
    Ok(())
}
