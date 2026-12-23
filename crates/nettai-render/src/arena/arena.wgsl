// Both lenses project exactly the same panels and camera-facing sprite cards.
// The two passes keep the winning panel and sprite separate for five-bit blending.
struct Params {
    camera: mat4x4f,
    viewport: vec4f, // logical extent and margins
    eye: vec4f, // homogeneous: a direction for the parallel camera
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var atlas: texture_2d<u32>;

struct Surface {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) material: f32,
    @location(2) ray: vec3f,
}

fn recess(at: vec2i) -> f32 {
    return f32(textureLoad(atlas, at + vec2i(240,0), 0).r) / 255.;
}

// The field's print sinks by up to a game pixel along the original line of
// sight (Y - Z stays fixed). Rather than a mesh, find the texel this ray
// meets below the flat board. The original camera looks along the recess,
// so its shift is none and its pixels are the print's own.
fn sunk(uv: vec2f, ray: vec3f) -> vec2f {
    let shift = vec2f(0.,1.) - ray.xy / ray.z;
    if all(abs(shift) < vec2f(0.0001)) { return uv; }
    var at = uv;
    for (var i = 0; i < 2; i++) {
        let p = clamp(at, vec2f(0.), vec2f(239.999,71.999));
        let c = vec2i(p);
        let f = fract(p);
        let top = mix(recess(c), recess(c + vec2i(1,0)), f.x);
        let foot = mix(recess(c + vec2i(0,1)), recess(c + vec2i(1,1)), f.x);
        at = uv + shift * mix(top, foot, f.y);
    }
    return clamp(at, vec2f(0.), vec2f(239.999,71.999));
}

@vertex fn vertex(@location(0) p: vec4f, @location(1) card: vec4f, @location(2) uv: vec2f) -> Surface {
    var world = p.xyz;
    if p.w == 3. {
        world = vec3f(world.xy + card.xy, 0.);
    }
    var pos = params.camera * vec4f(world,1.);
    if p.w == 4. {
        // Camera-facing quads keep a single depth even below the feet.
        pos = vec4f(pos.xy + card.xy * params.camera[0].x, pos.zw);
    }
    if p.w >= 3. {
        // The game sorts by priority then ground bucket and slot, even
        // when an airborne sprite visually overlaps a different row.
        pos.z = (card.z*256. + card.w) * (pos.w / 1024.);
    }
    let pixel = pos.xy + params.viewport.zw * pos.w;
    let clip = (pixel*2./params.viewport.xy - pos.w) * vec2f(1,-1);
    let ray = p.xyz * params.eye.w - params.eye.xyz;
    return Surface(vec4f(clip,pos.zw), uv, p.w, ray);
}

@fragment fn fragment(s: Surface) -> @location(0) u32 {
    var uv = s.uv;
    if s.material == 1. { uv = sunk(uv, s.ray); }
    let ink = textureLoad(atlas,vec2i(floor(uv + vec2f(0.00006))),0).r;
    if ink == 0u { discard; }
    return ink;
}
