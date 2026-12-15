// The 3D scene is already resolved. This pass samples it one-to-one
// and puts the game's original HUD, moving parts and sharp text on top.
@group(0) @binding(0) var scene: texture_2d_array<u32>;
@group(0) @binding(1) var<storage, read> data: array<u32>;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var<storage, read> coverage: array<u32>;

struct Pixel {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) source: vec4u,
    @location(1) @interpolate(flat) origin: vec4f,
    @location(2) @interpolate(flat) transform: vec4f,
    @location(3) @interpolate(flat) mask: vec2i,
    @location(4) @interpolate(flat) fades: vec2i,
}

@vertex fn vertex(@builtin(vertex_index) i: u32, @location(0) bounds: vec4f,
    @location(1) source: vec4u, @location(2) origin: vec4f, @location(3) transform: vec4f,
    @location(4) mask: vec2i, @location(5) fades: vec2i) -> Pixel {
    let corner = array(vec2f(0,0),vec2f(1,0),vec2f(1,1),vec2f(0,0),vec2f(1,1),vec2f(0,1));
    let xy = mix(bounds.xy, bounds.zw, corner[i]) / vec2f(f32(data[5]), f32(data[6]));
    let clip = vec4f(xy * vec2f(2,-2) + vec2f(-1,1), 0, 1);
    return Pixel(clip, source, origin, transform, mask, fades);
}

fn rgb(c: u32) -> vec3i {
    return vec3i(vec3u(c >> 16u, c >> 8u, c) & vec3u(255u));
}

// Match the original five-bit channel arithmetic, including rounding.
fn fade(c: vec3i, amount: i32) -> vec3i {
    if amount == 0 { return c; }
    let v = c / 8;
    let delta = select(-v, vec3i(31) - v, amount > 0);
    let result = v + delta * abs(amount) / 16;
    return result * 8 + result / 4;
}

// Each entry carries a cropped box and the word offset of its samples.
// Read exactly the same integer weights as rasters::tint.
fn share(head: u32, pixel: vec2u) -> u32 {
    let d = pixel - vec2u(coverage[head], coverage[head+1u]);
    let size = vec2u(coverage[head+2u], coverage[head+3u]);
    if any(d >= size) { return 0u; }
    let i = d.y * size.x + d.x;
    let word = coverage[coverage[head+4u] + i / 4u];
    return (word >> (8u * (i % 4u))) & 255u;
}

fn tint(xy: vec2i, palette: vec2i, flip: vec2<bool>) -> vec4f {
    let size = vec2u(coverage[0], coverage[1]);
    if any(vec2u(xy) >= size) { return vec4f(0.); }
    let pixel = select(vec2u(xy), size - 1u - vec2u(xy), flip);
    let a = share(2u, pixel);
    if a == 0u { return vec4f(0.); }
    var color = vec3u(0);
    for (var i = 0u; i < u32(palette.y); i++) {
        let w = share(7u + 5u*i, pixel);
        color += w * vec3u(rgb(data[u32(palette.x)+i]));
    }
    let c = min((color + a/2u) / a, vec3u(255u));
    return vec4f(vec3f(c), f32(a));
}

fn weighted(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

// Scale a banner about its center. While the display is being resized
// the same sampling also stretches the previous raster in both axes.
fn drawing(uv: vec2f, palette: vec2i, transform: vec4f) -> vec4f {
    let flip = transform.zw != vec2f(0.);
    if all(transform.xy == vec2f(1.)) { return tint(vec2i(uv), palette, flip); }
    var sample = vec2f((uv.x + .5) / transform.x - .5, uv.y);
    if transform.y != 1. {
        sample.y = bitcast<f32>(data[u32(palette.x + palette.y) + u32(uv.y)]);
    }
    let xy = vec2i(floor(sample));
    let f = fract(sample);
    var c = weighted(tint(xy, palette, flip)) * ((1.-f.x) * (1.-f.y));
    if f.x != 0. {
        c += weighted(tint(xy + vec2i(1,0), palette, flip)) * (f.x * (1.-f.y));
    }
    c += weighted(tint(xy + vec2i(0,1), palette, flip)) * ((1.-f.x) * f.y);
    if f.x != 0. {
        c += weighted(tint(xy + vec2i(1,1), palette, flip)) * (f.x * f.y);
    }
    if c.a < .5 { return vec4f(0.); }
    return floor(vec4f(c.rgb / c.a, c.a) + .5);
}

// A camera-independent deferred blend. A translucent sprite sees the
// first tile behind it, never another sprite. Preserve the game's integer
// arithmetic until both palette fades and the screen fade are complete.
fn channels(c: u32) -> vec3u {
    return vec3u(c, c >> 5u, c >> 10u) & vec3u(31u);
}

fn resolve(xy: vec2u, at: u32, stack: u32, i: u32) -> vec2u {
    var color = data[at];
    var key = data[at + 1u];
    if stack == 0u { return vec2u(color,key); }
    if key > data[12] {
        let panel = textureLoad(scene,xy,0,0).r;
        if panel != 0u {
            color = panel;
            key = data[12];
        }
    }
    let obj = stack + 4u + 2u*i;
    var sprite = data[obj+1u];
    var ink = data[obj];
    var alpha = (ink >> 16u) & 255u;
    if data[12] != 0xffffffffu {
        let card = textureLoad(scene,xy,1,0).r;
        let k = ((card >> 15u) & 255u) | ((card >> 23u) & 3u) << 24u;
        if card != 0u && k < sprite {
            sprite = k;
            ink = card;
            alpha = card >> 25u;
            if alpha == 63u { alpha = 255u; }
        }
    }
    var c = channels(color);
    if sprite < key {
        key = sprite;
        let front = channels(ink);
        if alpha == 255u {
            c = front;
        } else {
            let a = min(alpha & 31u, 16u);
            let b = min((16u - alpha) & 31u, 16u);
            c = min((front*a + c*b) / 16u, vec3u(31u));
        }
    }
    let f = data[stack+1u];
    let n = f & 31u;
    if f >= 32u { c += (vec3u(31u)-c)*n/16u; }
    else { c -= c*n/16u; }
    let labels = data[stack+3u];
    if labels != 0u {
        let glyph = stack + labels + 2u*i;
        if data[glyph+1u] <= key {
            c = channels(data[glyph]);
            key = data[glyph+1u];
        }
    }
    let rgb8 = c * 8u + c / 4u;
    return vec2u((rgb8.x<<16u) | (rgb8.y<<8u) | rgb8.z,key);
}

@fragment fn fragment(p: Pixel) -> @location(0) vec4f {
    let xy = vec2u(p.pos.xy);
    let size = vec2u(data[5], data[6]);
    let grid = vec2u(data[0], data[1]);
    let base = xy * grid / size;
    let kind = p.source.x;
    let index = 2u * (base.y * grid.x + base.x);
    var at = 16u + index;
    var stack = data[13];
    // The sharp text uses the original frame depth. The gauge and
    // moving parts also observe the frame with the extra gauge column.
    let row = ((2u * xy.y + 1u) * grid.y) % (2u * size.y);
    if kind != 1u && kind != 5u && data[7] != 0u && row * 32768u / size.y + data[8] >= 65536u {
        at = data[7] + index;
        stack = select(data[14],data[15],data[2]!=0u);
    } else if kind != 1u && kind != 5u && data[2] != 0u && (xy.x * grid.x * 16u / size.x) % 16u < data[2] {
        at += 2u * grid.x * grid.y;
        stack = data[14];
    }
    let sample = resolve(xy,at,stack,index/2u);
    if kind == 0u {
        let depth = sample.y;
        if data[9] != 0u && (depth == data[10] || depth == (5u << 24u)) {
            let sub = vec2u(data[11] & 255u, data[11] >> 8u);
            let uv = (xy * grid * 16u / size + sub) / 16u;
            let bg = data[data[9] + uv.y * (grid.x + 1u) + uv.x];
            return vec4f(vec3f(rgb(bg)) / 255., 1.);
        }
        return vec4f(vec3f(rgb(sample.x)) / 255., 1.);
    }
    if sample.y < p.source.y { discard; }
    if kind == 1u || kind == 5u {
        if p.source.w != 0u {
            let local = base - vec2u(p.mask);
            if data[p.source.z + local.y * p.source.w + local.x] == 0u { discard; }
        }
        let uv = vec2f(xy) - p.origin.xy;
        let part = clamp(min(uv.x + 1., p.origin.w) - max(uv.x, p.origin.z), 0., 1.);
        if kind == 5u {
            let c = drawing(uv, p.fades, p.transform);
            return vec4f(c.rgb, floor(c.a * part + .5)) / 255.;
        }
        let texel = textureLoad(image, vec2i(uv), 0);
        let color = fade(fade(vec3i(round(texel.rgb * 255.)), p.fades.x), p.fades.y);
        return vec4f(vec3f(color), floor(texel.a * 255. * part + .5)) / 255.;
    }

    // As in smooth::Overlay, a turned or squashed axis reads the
    // pixel's top left. Plain axes use the pixel center.
    let scale = bitcast<f32>(data[4]);
    let center = p.pos.xy / scale - p.origin.xy;
    let delta = vec2f(xy) - (p.origin.xy + p.origin.zw * .5) * scale;
    var texel = vec2i(floor(center));
    if kind >= 3u {
        texel.y = i32(floor(dot(delta, p.transform.zw) / (256. * scale))) + p.mask.y / 2;
        if kind == 4u {
            texel.x = i32(floor(dot(delta, p.transform.xy) / (256. * scale))) + p.mask.x / 2;
        }
    }
    if any(texel < vec2i(0)) || any(texel >= p.mask) { discard; }
    let c = data[p.source.z + u32(texel.y) * p.source.w + u32(texel.x)];
    if c == 0u { discard; }
    return vec4f(vec3f(rgb(c)) / 255., 1.);
}
