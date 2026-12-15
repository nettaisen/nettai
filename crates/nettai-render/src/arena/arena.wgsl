// Both lenses project exactly the same mesh and camera-facing sprite cards.
// The two passes keep the winning panel and sprite separate for five-bit blending.
struct Params {
    camera: mat4x4f,
    viewport: vec4f, // logical extent and margins
}
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var atlas: texture_2d<u32>;

struct Surface {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) material: f32,
}

@vertex fn vertex(@builtin(instance_index) cell: u32, @location(0) p: vec4f, @location(1) card: vec4f, @location(2) uv: vec2f) -> Surface {
    var world = p.xyz;
    var texel = uv;
    if p.w == 1. {
        texel += vec2f(f32(cell%240u), f32(cell/240u));
        let height = f32(textureLoad(atlas,vec2i(texel)+vec2i(240,0),0).r) / 255.;
        // Recesses run along the original line of sight. Y - Z stays
        // fixed, so perspective reveals relief without warping the print.
        world = vec3f(texel.x-120., texel.y-36.-height, -height);
    } else if p.w == 3. {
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
    return Surface(vec4f(clip,pos.zw), texel, p.w);
}

@fragment fn fragment(s: Surface) -> @location(0) u32 {
    let ink = textureLoad(atlas,vec2i(floor(s.uv + vec2f(0.00006))),0).r;
    if ink == 0u { discard; }
    return ink;
}
