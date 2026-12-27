//! How deep the print of each panel's art lies under the board's top: made
//! once for each piece of field art, before its palette moves. What a panel
//! shows (its kind, its owner and its row) picks its depths.
use nettai_assets::{Field, MapEntry};
use nettai_battle::Battle;

const RECESS: f32 = 0.9;
const SEAM: f32 = 0.42;
const W: usize = 40;
const H: usize = 24;

pub(crate) struct Relief([[u8; W + 1]; H + 1]);
pub(crate) type Panels<'a> = [[Option<&'a Relief>; 6]; 3];

/// The depths at the corners of the field's 240 by 72 pixels.
pub(crate) const CORNERS_ACROSS: usize = 6 * W + 1;
pub(crate) const CORNERS_DOWN: usize = 3 * H + 1;

impl Relief {
    pub(crate) fn all(field: &Field) -> Vec<Self> {
        field
            .panels
            .iter()
            .map(|block| Self::of(field, block))
            .collect()
    }

    fn of(field: &Field, block: &[MapEntry; 15]) -> Self {
        let mut indices = [[0u8; W]; H];
        let mut light = [[0.; W]; H];
        for (i, entry) in block.iter().enumerate() {
            let Some(tile) = entry
                .tile
                .checked_sub(field.first_tile)
                .and_then(|t| field.tiles.get(t as usize))
            else {
                continue;
            };
            let palette = entry
                .palette
                .checked_sub(field.first_palette)
                .and_then(|k| field.palettes.get(k as usize));
            for y in 0..8 {
                for x in 0..8 {
                    let u = if entry.hflip { 7 - x } else { x };
                    let v = if entry.vflip { 7 - y } else { y };
                    let index = tile[v * 8 + u];
                    let (px, py) = (i % 5 * 8 + x, i / 5 * 8 + y);
                    indices[py][px] = index;
                    if let Some(palette) = palette {
                        let c = palette[index as usize];
                        // Only a small fine-detail cue. Use the static
                        // game's palette, never the current flash or tint.
                        light[py][px] =
                            (3 * (c & 31) + 6 * ((c >> 5) & 31) + (c >> 10 & 31)) as f32 / 310.;
                    }
                }
            }
        }
        Self::infer(&indices, &light)
    }

    fn infer(indices: &[[u8; W]; H], light: &[[f32; W]; H]) -> Self {
        let mut distance = [0usize; 16];
        let mut count = [0usize; 16];
        let mut center = [0usize; 16];
        for (y, row) in indices.iter().enumerate() {
            for (x, &k) in row.iter().enumerate() {
                let k = k as usize;
                let d = x.min(W - 1 - x).min(y).min(H - 1 - y);
                distance[k] += d.min(4);
                count[k] += 1;
                if d >= 4 {
                    center[k] += 1;
                }
            }
        }
        // A broad, solid interior and distinct border indices indicate a
        // lip. A busy surface like grass gets local texture instead.
        let coverage = *center.iter().max().unwrap() as f32 / ((W - 8) * (H - 8)) as f32;
        let lip = ((coverage - 0.25) / 0.65).clamp(0., 1.);
        let rim: [f32; 16] = std::array::from_fn(|k| {
            let d = distance[k] as f32 / count[k].max(1) as f32;
            (1. - d / 3.5).clamp(0., 1.)
        });
        Self(std::array::from_fn(|y| {
            std::array::from_fn(|x| {
                let recess = if x == 0 || x == W || y == 0 || y == H {
                    SEAM
                } else {
                    // Average adjacent texels at the shared vertex. Keep the
                    // detail below the plane where feet and shadows meet.
                    let mut d = 0.;
                    for j in y - 1..=y {
                        for i in x - 1..=x {
                            let k = indices[j][i] as usize;
                            d += 0.25
                                * (lip * RECESS * rim[k]
                                    + (1. - 0.86 * lip) * 0.35 * (1. - light[j][i]));
                        }
                    }
                    d.min(RECESS)
                };
                (recess * 255.).round() as u8
            })
        }))
    }

    pub(crate) fn layout<'a>(maps: &'a [Self], field: &Field, b: &Battle) -> Panels<'a> {
        let rules = &b.game_rules().panels;
        let side = b.setup.local_side & 1;
        std::array::from_fn(|row| {
            std::array::from_fn(|col| {
                let x = if side == 0 { col + 1 } else { 6 - col };
                let panel = &b.field.panels[row + 1][x];
                let (kind, alliance) = panel
                    .blink
                    .unwrap_or((panel.display_kind, panel.display_alliance));
                let kind = if side == 0 {
                    kind
                } else {
                    rules.mirrored(kind)
                };
                let owner = (alliance ^ side) as usize & 1;
                let find = |kind| field.panel_types.iter().position(|s| s == rules.name(kind));
                let k = find(kind).or_else(|| find(rules.roles.normal))?;
                maps.get(k * 6 + owner * 3 + row)
            })
        })
    }
}

/// The panels' depths as one map of the field's corners, row by row (255: a
/// whole pixel down).
pub(crate) fn corners(panels: &Panels) -> Vec<u8> {
    let mut out = vec![0; CORNERS_ACROSS * CORNERS_DOWN];
    for (row, line) in panels.iter().enumerate() {
        for (col, map) in line.iter().enumerate() {
            let Some(map) = map else { continue };
            for (y, depths) in map.0.iter().enumerate() {
                let at = (row * H + y) * CORNERS_ACROSS + col * W;
                out[at..at + W + 1].copy_from_slice(depths);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_art_gets_distinct_relief_with_matching_seams() {
        let tile = std::array::from_fn(|y: usize| {
            std::array::from_fn(|x: usize| x.min(39 - x).min(y).min(23 - y).min(4) as u8 + 1)
        });
        let renumbered = tile.map(|row| row.map(|k| 15 - k));
        let pattern = std::array::from_fn(|y| std::array::from_fn(|x| ((x + y) % 5) as u8 + 1));
        let light = [[0.5; W]; H];
        let smooth = Relief::infer(&tile, &light);
        let busy = Relief::infer(&pattern, &light);
        assert_eq!(smooth.0, Relief::infer(&renumbered, &light).0);
        assert!(smooth.0[1][20] > busy.0[1][20]);
        assert!(smooth.0[12][20] < busy.0[12][20]);
        assert_eq!(smooth.0[H], busy.0[0]);
        for row in 0..=H {
            assert_eq!(smooth.0[row][0], busy.0[row][W]);
        }
    }
}
