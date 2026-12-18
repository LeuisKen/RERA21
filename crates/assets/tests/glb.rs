use rera21_assets::glb::{ImportError, load_glb};
use serde_json::{Value, json};

fn fixture() -> (Value, Vec<u8>) {
    let mut bin: Vec<u8> = [0.0_f32, 0., 0., 1., 0., 0., 0., 1., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    bin.extend([0, 1, 2, 0]);
    bin.extend([255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]);
    let json = json!({
        "asset": {"version":"2.0"},
        "buffers": [{"byteLength":bin.len()}],
        "bufferViews": [
            {"buffer":0, "byteLength":36},
            {"buffer":0, "byteOffset":36, "byteLength":3},
            {"buffer":0, "byteOffset":40, "byteLength":12}
        ],
        "accessors": [
            {"bufferView":0, "componentType":5126, "count":3, "type":"VEC3", "min":[0,0,0], "max":[1,1,0]},
            {"bufferView":1, "componentType":5121, "count":3, "type":"SCALAR"},
            {"bufferView":2, "componentType":5121, "count":3, "type":"VEC4", "normalized":true}
        ],
        "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[0.5,0.5,1,1]}}],
        "meshes":[
            {"primitives":[{"attributes":{"POSITION":0, "COLOR_0":2}, "material":0, "indices":1}]},
            {"primitives":[{"attributes":{"POSITION":0}}]}
        ],
        "nodes":[
            {"mesh":0, "translation":[10,2,3], "children":[1]},
            {"mesh":1, "scale":[-2,2,2], "translation":[1,0,0]},
            {"mesh":1}
        ],
        "scenes":[{"nodes":[2]},{"nodes":[0]}],
        "scene":1
    });
    (json, bin)
}

fn encode(json: Value, bin: Vec<u8>) -> Vec<u8> {
    gltf::Glb {
        header: gltf::binary::Header {
            magic: *b"glTF",
            version: 2,
            length: 0,
        },
        json: json.to_string().into_bytes().into(),
        bin: Some(bin.into()),
    }
    .to_vec()
    .unwrap()
}

#[test]
fn selected_scene_combines_nested_transforms_colors_and_rebased_winding() {
    let (json, bin) = fixture();
    let mesh = load_glb(&encode(json, bin)).unwrap();
    assert_eq!(
        mesh.positions,
        [
            [10., -3., 2.],
            [11., -3., 2.],
            [10., -3., 3.],
            [11., -3., 2.],
            [9., -3., 2.],
            [11., -3., 4.]
        ]
    );
    assert_eq!(mesh.colors[0], [0.5, 0., 0., 1.]);
    assert_eq!(mesh.colors[1], [0., 0.5, 0., 1.]);
    assert_eq!(mesh.colors[2], [0., 0., 1., 1.]);
    assert_eq!(&mesh.colors[3..], &[[1.; 4]; 3]);
    assert_eq!(mesh.indices, [0, 1, 2, 3, 5, 4]);
}

#[test]
fn fallback_scene_reuses_indexed_mesh_at_different_nodes() {
    let (mut json, bin) = fixture();
    json.as_object_mut().unwrap().remove("scene");
    json["scenes"][0]["nodes"] = json!([2, 3]);
    json["nodes"][2] = json!({"mesh":0});
    json["nodes"].as_array_mut().unwrap().push(json!({
        "mesh":0,
        "matrix":[1,0,0,0, 0,1,0,0, 0,0,1,0, 4,5,6,1]
    }));
    let mesh = load_glb(&encode(json, bin)).unwrap();
    assert_eq!(mesh.positions[0], [0., 0., 0.]);
    assert_eq!(mesh.positions[3], [4., -6., 5.]);
    assert_eq!(mesh.indices, [0, 1, 2, 3, 4, 5]);
}

#[test]
fn incomplete_or_corrupt_glb_returns_an_error() {
    let (json, bin) = fixture();
    let mut encoded = encode(json, bin);
    for end in 0..encoded.len() {
        assert!(load_glb(&encoded[..end]).is_err());
    }
    encoded[8..12].fill(0);
    assert!(load_glb(&encoded).is_err());
}

#[test]
fn rejects_external_and_unsupported_features() {
    for (pointer, value) in [
        ("/buffers/0", json!({"byteLength":52, "uri":"external.bin"})),
        ("/asset/version", json!("1.0")),
        (
            "/meshes/0/primitives/0",
            json!({"attributes":{"POSITION":0},"mode":1}),
        ),
    ] {
        let (mut json, bin) = fixture();
        *json.pointer_mut(pointer).unwrap() = value;
        assert!(
            matches!(
                load_glb(&encode(json, bin)),
                Err(ImportError::Unsupported(_))
            ),
            "{pointer}"
        );
    }
    for (key, extra) in [
        ("animations", json!({"channels":[],"samplers":[]})),
        ("images", json!({"uri":"external.png"})),
        ("skins", json!({"joints":[0]})),
    ] {
        let (mut json, bin) = fixture();
        json[key] = json!([extra]);
        assert!(
            matches!(
                load_glb(&encode(json, bin)),
                Err(ImportError::Unsupported(_))
            ),
            "{key}"
        );
    }
}

#[test]
fn malformed_accessors_nodes_and_values_do_not_panic() {
    for (pointer, value) in [
        ("/meshes/0/primitives/0/attributes/POSITION", json!(999)),
        ("/nodes/0/children", json!([0])),
        ("/nodes/0/children", json!([999])),
        ("/accessors/0/count", json!(0)),
        ("/accessors/1/count", json!(u64::MAX)),
        ("/bufferViews/0/byteLength", json!(35)),
        ("/bufferViews/1/byteOffset", json!(u64::MAX)),
        (
            "/bufferViews/0",
            json!({"buffer":0, "byteLength":36, "byteStride":4}),
        ),
        ("/accessors/2/type", json!("SCALAR")),
        ("/accessors/1/componentType", json!(5126)),
        ("/accessors/2/count", json!(1)),
    ] {
        let (mut json, bin) = fixture();
        *json.pointer_mut(pointer).unwrap() = value;
        assert!(load_glb(&encode(json, bin)).is_err(), "{pointer}");
    }
    let (json, mut bin) = fixture();
    bin[36] = 3;
    assert!(load_glb(&encode(json, bin)).is_err());
    let (json, mut bin) = fixture();
    bin[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(load_glb(&encode(json, bin)).is_err());
}
