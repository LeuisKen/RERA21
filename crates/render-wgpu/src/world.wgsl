@group(0) @binding(0) var<uniform> camera: mat4x4<f32>;

struct Vertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) world: vec3<f32>,
}

@vertex fn vs(@location(0) point: vec3<f32>, @location(1) tint: vec4<f32>) -> Vertex {
    return Vertex(camera * vec4<f32>(point, 1.0), tint.rgb, point);
}

@fragment fn fs(v: Vertex) -> @location(0) vec4<f32> {
    let n = normalize(cross(dpdy(v.world), dpdx(v.world)));
    let light = max(0.0, dot(n, normalize(vec3<f32>(-0.55, -0.45, 0.82))));
    let lit = v.color * (vec3<f32>(0.48, 0.53, 0.62) + light * vec3<f32>(0.78, 0.72, 0.62));
    return vec4<f32>(lit, 1.0);
}
