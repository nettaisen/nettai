// One invocation per original game pixel, including the optional alternative
// gauge and camera positions. Resolve the hardware layers only once, before
// sampling them at window resolution. See compose::planes and compose_sized.
@group(0) @binding(0) var<storage, read_write> data: array<u32>;

fn channels(c: u32) -> vec3u {
    return vec3u(c, c >> 5u, c >> 10u) & vec3u(31u);
}

fn faded(c: vec3u, f: u32) -> vec3u {
    let n = f & 31u;
    if f >= 32u { return c + (vec3u(31u) - c) * n / 16u; }
    return c - c * n / 16u;
}

@compute @workgroup_size(64)
fn compose(@builtin(global_invocation_id) id: vec3u) {
    let count = data[0] * data[1];
    let i = id.x;
    if i >= count { return; }
    let stack = data[13u + id.y];
    let obj = stack + 4u + 2u * i;
    var plane = stack + 4u + 2u * count;
    var key = 5u << 24u;
    var color = channels(data[stack]);
    for (var n = 0u; n < data[stack + 2u]; n++) {
        let ink = data[plane + 3u + i];
        let priority = data[plane];
        if priority < key && (ink & 0xffffu) != 0x8000u {
            key = priority;
            color = faded(channels(ink), data[plane + 1u + (ink >> 16u)]);
        }
        plane += count + 3u;
    }

    // Leave the two contenders separate until the projected field
    // and object cards are known at the display sample.
    if data[obj+1u] != 0xffffffffu {
        let ink = data[obj];
        let c = faded(channels(ink), ink >> 24u);
        data[obj] = (ink & 0xff0000u) | c.x | (c.y << 5u) | (c.z << 10u);
    }
    let dst = 16u + 2u * (i + id.y * count);
    data[dst] = color.x | (color.y << 5u) | (color.z << 10u);
    data[dst+1u] = key;
}
