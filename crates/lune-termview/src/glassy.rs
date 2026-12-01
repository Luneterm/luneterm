//! How see-through a painted colour is on the window glass: a colour close to the terminal
//! background stays at the floor opacity, one far from it is solid, with a smooth step between.
//! Pure: no GPU, no I/O.

use std::sync::LazyLock;

use lune_ui::color::Rgba;

/// Distance from the reference up to which a colour stays at the floor.
const NEAR: f64 = 0.18;
/// Distance from the reference from which a colour is solid.
const FAR: f64 = 0.32;

/// Every sRGB channel byte, linearised: a table, because the power is the dearest part of a colour.
static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
});

/// The OKLab `[L, a, b]` of an sRGB colour (Ottosson's matrices). Alpha is ignored.
fn oklab(c: Rgba) -> [f64; 3] {
    let table = &*LINEAR;
    let [r, g, b] = [c[0], c[1], c[2]].map(|v| table[usize::from(v)]);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// The OKLab distance of `color` from the OKLab `reference`, one-sided in lightness: only the part
/// by which `color` is lighter counts, so a colour darker than the glass (black) is not far from it.
fn distance_from(color: Rgba, reference: [f64; 3]) -> f64 {
    let c = oklab(color);
    let dl = (c[0] - reference[0]).max(0.0);
    let (da, db) = (c[1] - reference[1], c[2] - reference[2]);
    (dl * dl + da * da + db * db).sqrt()
}

/// The opacity of `color` on the glass: `floor` up to [`NEAR`] from the OKLab `reference`, 255 from
/// [`FAR`], a smoothstep between (rounded half up). A `floor` of 255 is solid for every colour.
fn alpha_from(color: Rgba, floor: u8, reference: [f64; 3]) -> u8 {
    if floor == 255 {
        return 255;
    }
    let t = ((distance_from(color, reference) - NEAR) / (FAR - NEAR)).clamp(0.0, 1.0);
    let floor = f64::from(floor);
    // in floor..=255, so the cast is exact
    (floor + (255.0 - floor) * t * t * (3.0 - 2.0 * t) + 0.5).floor() as u8
}

/// [`distance_from`] an sRGB reference.
#[cfg(test)]
fn distance(color: Rgba, reference: Rgba) -> f64 {
    distance_from(color, oklab(reference))
}

/// [`alpha_from`] an sRGB reference, nothing remembered: what [`AlphaMemo`] is tested against. The
/// alpha bytes of `color` and `reference` are ignored.
#[cfg(test)]
fn cell_alpha(color: Rgba, floor: u8, reference: Rgba) -> u8 {
    alpha_from(color, floor, oklab(reference))
}

/// Slots of [`AlphaMemo`]: a power of two.
const SLOTS: usize = 512;

/// [`alpha_from`] at one floor and reference, remembering recent colours, because a terminal paints
/// the same few colours in many runs and each value costs three cube roots. Made for one update of
/// the rows; direct-mapped, so it never grows.
pub(crate) struct AlphaMemo {
    floor: u8,
    /// The reference colour in OKLab.
    reference: [f64; 3],
    /// (colour, its alpha), at [`slot`] of the colour.
    seen: [Option<([u8; 3], u8)>; SLOTS],
}

/// The memo slot of a colour (a multiplicative hash).
fn slot([r, g, b]: [u8; 3]) -> usize {
    let mixed = u32::from_be_bytes([0, r, g, b]).wrapping_mul(0x9E37_79B1);
    (mixed >> (u32::BITS - SLOTS.trailing_zeros())) as usize
}

impl AlphaMemo {
    pub(crate) fn new(floor: u8, reference: Rgba) -> AlphaMemo {
        AlphaMemo {
            floor,
            reference: oklab(reference),
            seen: [None; SLOTS],
        }
    }

    /// The opacity of `color` ([`alpha_from`]).
    pub(crate) fn alpha(&mut self, color: Rgba) -> u8 {
        if self.floor == 255 {
            return 255;
        }
        let key = [color[0], color[1], color[2]];
        let i = slot(key);
        match self.seen[i] {
            Some((k, alpha)) if k == key => alpha,
            _ => {
                let alpha = alpha_from(color, self.floor, self.reference);
                self.seen[i] = Some((key, alpha));
                alpha
            }
        }
    }
}

/// Whether `c` is a glyph that is mostly a solid fill, so on the glass it takes the opacity of its
/// own colour: the filled powerline shapes (even code points of U+E0B0..=U+E0BE) and the block
/// elements without the shades (U+2580..=U+2590, U+2594..=U+259F).
pub(crate) fn is_fill_glyph(c: char) -> bool {
    match c {
        '\u{2580}'..='\u{2590}' | '\u{2594}'..='\u{259F}' => true,
        '\u{E0B0}'..='\u{E0BE}' => u32::from(c) % 2 == 0,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REF: Rgba = [0x1E, 0x1E, 0x1E, 0xFF];

    fn rgb(v: u32) -> Rgba {
        [(v >> 16) as u8, (v >> 8) as u8, v as u8, 0xFF]
    }

    #[test]
    fn the_probed_colours_at_floor_128() {
        for (c, want) in [
            (0x262626, 128),
            (0x3E4452, 128),
            (0x3F0001, 128),
            (0x002800, 128),
            (0x000000, 128),
            (0x901011, 183),
            (0x006000, 175),
            (0x5C6370, 211),
            (0x61AFEF, 255),
            (0x66B4F5, 255),
            (0xF68088, 255),
            (0xC9CFD9, 255),
            (0xFFFFFF, 255),
        ] {
            assert_eq!(cell_alpha(rgb(c), 128, REF), want, "#{c:06X}");
        }
    }

    #[test]
    fn a_floor_of_255_is_solid_and_the_reference_itself_is_the_floor() {
        for c in [0x000000, 0x1E1E1E, 0x262626, 0x901011, 0x61AFEF, 0xFFFFFF] {
            assert_eq!(cell_alpha(rgb(c), 255, REF), 255, "#{c:06X}");
        }
        for floor in 0..=255u8 {
            assert_eq!(cell_alpha(REF, floor, REF), floor);
        }
    }

    #[test]
    fn alpha_bytes_are_ignored() {
        let mut c = rgb(0x901011);
        c[3] = 3;
        let mut r = REF;
        r[3] = 9;
        assert_eq!(cell_alpha(c, 128, r), 183);
    }

    #[test]
    fn the_alpha_rises_with_the_distance_and_stays_between_floor_and_255() {
        // greys and ramps from the glass out to bright colours
        let colours = (0..=255u32).flat_map(|v| {
            [
                v * 0x01_01_01,
                v << 16,
                v << 8,
                v,
                (v << 16) | ((255 - v) << 8) | 0x40,
            ]
        });
        let mut by_distance: Vec<(f64, Rgba)> =
            colours.map(|v| (distance(rgb(v), REF), rgb(v))).collect();
        by_distance.sort_by(|a, b| a.0.total_cmp(&b.0));
        for floor in [0u8, 1, 128, 166, 223, 254] {
            let mut last = floor;
            for &(d, c) in &by_distance {
                let a = cell_alpha(c, floor, REF);
                assert!(
                    a >= last,
                    "floor {floor}: {c:?} at {d} gives {a} after {last}"
                );
                last = a;
            }
            assert_eq!(last, 255, "floor {floor}: the farthest colour is solid");
        }
    }

    #[test]
    fn the_memo_gives_what_cell_alpha_gives() {
        for floor in [128u8, 255] {
            let mut memo = AlphaMemo::new(floor, REF);
            // many more colours than slots, so entries are evicted; each twice in a row (a hit)
            // and the whole walk twice
            for _ in 0..2 {
                for i in 0..4000u32 {
                    let c = rgb(i.wrapping_mul(0x00_01_0F_35) & 0x00FF_FFFF);
                    for _ in 0..2 {
                        assert_eq!(
                            memo.alpha(c),
                            cell_alpha(c, floor, REF),
                            "floor {floor}: {c:?}"
                        );
                    }
                }
            }
        }
        assert!((0..=255u8).all(|v| slot([v, 255 - v, v / 3]) < SLOTS));
    }

    #[test]
    fn fill_glyphs_are_the_filled_powerline_shapes_and_the_blocks() {
        let fill: Vec<u32> = (0..=0x10_FFFF)
            .filter(|&u| char::from_u32(u).is_some_and(is_fill_glyph))
            .collect();
        let want: Vec<u32> = (0x2580..=0x2590)
            .chain(0x2594..=0x259F)
            .chain([
                0xE0B0, 0xE0B2, 0xE0B4, 0xE0B6, 0xE0B8, 0xE0BA, 0xE0BC, 0xE0BE,
            ])
            .collect();
        assert_eq!(fill, want);
    }
}
