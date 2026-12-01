//! Seeded property test of the selection shape over the public API: for a random grid, Linear or
//! Block range, hug setting, scale and radius, the instances cover the expected cells, no two of
//! their areas (fillets included) overlap, a fillet stays in its row band and within the row it
//! joins, and every corner radius obeys the clamps.
//!
//! `LUNE_TERMVIEW_SEL_SEEDS=<n>` runs seeds 1..=n (default 300),
//! `LUNE_TERMVIEW_SEL_SEED=<n>` replays one seed. The env knobs live here and not in `src` because
//! `scripts/check-lib-boundaries.sh` rule 3 keeps `src` free of `env::var`. The builder-level
//! twins with fixed cases are the `selection_*` tests in `build.rs`.

use cosmic_text::{FontSystem, fontdb};
use lune_termview::{
    AtlasCore, Builder, Cell, CellMetrics, Color, Cursor, Grid, OverlayInst, SelectionKind,
    SelectionRange, TermFonts, TermTheme, ViewState,
};
use lune_ui::text::TextRendering;
use std::sync::Arc;

const FACES: [&[u8]; 4] = [
    include_bytes!("fonts/RznMono-Regular.subset.ttf"),
    include_bytes!("fonts/RznMono-Bold.subset.ttf"),
    include_bytes!("fonts/NotoSansSymbols2.subset.ttf"),
    include_bytes!("fonts/TwemojiLunegit.subset.ttf"),
];

/// One xorshift64 stream per seed: the same seed always rebuilds the same case.
fn rng(seed: u64) -> impl FnMut(u64) -> u64 {
    // splitmix64 finaliser: a seed's low bits spread over the whole state; never zero
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let mut x = (z ^ (z >> 31)) | 1;
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    }
}

/// The seeds of a run, from the two env knobs.
fn seeds() -> Vec<u64> {
    let num = |name: &str| {
        std::env::var(name).ok().map(|v| {
            v.parse::<u64>()
                .unwrap_or_else(|_| panic!("{name} is a number"))
        })
    };
    match num("LUNE_TERMVIEW_SEL_SEED") {
        Some(seed) => vec![seed],
        None => (1..=num("LUNE_TERMVIEW_SEL_SEEDS").unwrap_or(300)).collect(),
    }
}

/// (row, first column, one past the last) of each instance, on a grid at the origin.
fn cells_of(s: &[OverlayInst], m: &CellMetrics) -> Vec<(usize, usize, usize)> {
    let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
    s.iter()
        .map(|i| {
            let [x, y, w, _] = i.rect;
            (
                (y / ch) as usize,
                (x / cw) as usize,
                ((x + w) / cw) as usize,
            )
        })
        .collect()
}

/// x0, y0, x1, y1
type Area = [f32; 4];

fn overlap(a: Area, b: Area) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn core(i: &OverlayInst) -> Area {
    let [x, y, w, h] = i.rect;
    [x, y, x + w, y + h]
}

/// The fillet boxes of an instance, as (corner index, area).
fn fillets(i: &OverlayInst) -> Vec<(usize, Area)> {
    let [x0, y0, x1, y1] = core(i);
    (0..4)
        .filter(|&c| i.radii[c] < 0.0)
        .map(|c| {
            let f = -i.radii[c];
            let (left, top) = (c == 0 || c == 3, c < 2);
            let (a, b) = if left { (x0 - f, x0) } else { (x1, x1 + f) };
            let (t, d) = if top { (y0, y0 + f) } else { (y1 - f, y1) };
            (c, [a, t, b, d])
        })
        .collect()
}

#[test]
fn selection_shape_property() {
    let mut db = fontdb::Database::new();
    let mut family = String::new();
    for (n, face) in FACES.into_iter().enumerate() {
        let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(face)));
        if n == 0 {
            family = db.face(ids[0]).expect("face").families[0].0.clone();
        }
    }
    let mut fs = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
    let fonts = TermFonts {
        family,
        size: 13.0,
        line_height: 17.0,
        emoji_family: None,
        icon_family: None,
        ligatures: false,
    };
    let mut builder = Builder::new(fonts, TermTheme::lunegit_one_dark());
    let mut atlas = AtlasCore::new(512, 8192);

    let scales = [1.0, 1.25, 1.5, 2.0];
    let metrics = scales.map(|s| builder.metrics(&mut fs, s));
    let (mut instances, mut concave) = (0usize, 0usize);
    let seeds = seeds();
    for &seed in &seeds {
        let mut next = rng(seed);
        let (cols, rows) = (1 + next(14) as usize, 1 + next(7) as usize);
        let mut grid = Grid::new(cols, rows);
        for row in 0..rows {
            let mut col = 0;
            let fill = next(cols as u64 + 1) as usize;
            while col < fill {
                let mut cell = Cell::default();
                match next(6) {
                    0 => {}
                    1 => cell.bg = Color::Rgb(1, 2, 3),
                    2 => cell.set_char(' '),
                    3 if col + 1 < cols => {
                        cell.set_text("\u{1F3A8}");
                        cell.width = 2;
                        let mut spacer = Cell::default();
                        spacer.width = 0;
                        grid.set(row, col + 1, spacer);
                    }
                    _ => cell.set_char('a'),
                }
                let width = usize::from(cell.width.max(1));
                grid.set(row, col, cell);
                col += width;
            }
        }
        let mut point = || {
            (
                next(rows as u64 + 1) as usize,
                next(cols as u64 + 1) as usize,
            )
        };
        let (start, end) = (point(), point());
        let kind = if next(2) == 0 {
            SelectionKind::Linear
        } else {
            SelectionKind::Block
        };
        let sel = SelectionRange {
            start,
            end,
            kind,
            continues_above: next(2) == 0,
            continues_below: next(2) == 0,
        };
        let hug = next(2) == 0;
        let which = next(4) as usize;
        let (scale, m) = (scales[which], metrics[which]);
        let radius = [0.0, 4.0, 9.0][next(3) as usize];
        let mut theme = TermTheme::lunegit_one_dark();
        theme.selection_radius = radius;
        builder.set_theme(theme);
        let sels = [sel];
        let view = ViewState {
            cursor: Cursor {
                visible: false,
                ..Cursor::default()
            },
            focused: true,
            blink_on: true,
            selection: &sels,
            hover_link: 0,
            hug_text: hug,
            bg_alpha: 255,
        };
        builder.update(
            &mut atlas,
            &mut fs,
            &mut grid,
            &view,
            (0.0, 0.0),
            scale,
            TextRendering::OFF,
        );
        let s = builder.overlay().selection.clone();
        let label = format!(
            "seed {seed}: {cols}x{rows} {sel:?} hug {hug} scale {scale} radius {radius}\n{s:#?}"
        );

        // the cells: the selected columns, cut at the last cell with text when hugging
        let want: Vec<(usize, usize, usize)> = (0..rows)
            .filter_map(|row| {
                let c = sel.cols_in_row(row, cols)?;
                let end = (0..cols)
                    .filter_map(|i| {
                        let cell = grid.get(row, i)?;
                        (!cell.text().is_empty())
                            .then(|| (i + usize::from(cell.width.max(1))).min(cols))
                    })
                    .max()
                    .unwrap_or(0);
                let hi = if hug { c.end.min(end) } else { c.end };
                (c.start < hi).then_some((row, c.start, hi))
            })
            .collect();
        assert_eq!(cells_of(&s, &m), want, "{label}");

        // I1: no two areas of the range cover the same pixels, fillets included
        let areas: Vec<Area> = s
            .iter()
            .flat_map(|i| std::iter::once(core(i)).chain(fillets(i).into_iter().map(|(_, a)| a)))
            .collect();
        for (n, &a) in areas.iter().enumerate() {
            for &b in &areas[n + 1..] {
                assert!(!overlap(a, b), "{a:?} and {b:?} overlap: {label}");
            }
        }

        let ch = m.cell_h as f32;
        let big = radius * scale;
        for (n, i) in s.iter().enumerate() {
            instances += 1;
            let [x0, y0, x1, y1] = core(i);
            let (row, _, _) = want[n];
            // the joined neighbours: next row over with overlapping columns
            let joined = |other: Option<&OverlayInst>, dy: f32| {
                other
                    .copied()
                    .filter(|o| o.rect[1] == y0 + dy && x0 < core(o)[2] && o.rect[0] < x1)
            };
            let above = joined(n.checked_sub(1).and_then(|j| s.get(j)), -ch);
            let below = joined(s.get(n + 1), ch);
            // I3: a fillet is in its own row band and within the row it joins
            for (c, a) in fillets(i) {
                concave += 1;
                let o = if c < 2 { above } else { below };
                let o = o.unwrap_or_else(|| panic!("fillet {c} joins no row: {label}"));
                assert!(a[1] >= y0 && a[3] <= y1, "{a:?} leaves the band: {label}");
                assert!(
                    a[0] >= core(&o)[0] && a[2] <= core(&o)[2],
                    "{a:?} leaves the joined row: {label}"
                );
            }
            // every magnitude obeys the clamps
            for c in 0..4 {
                let rad = i.radii[c];
                let (left, top) = (c == 0 || c == 3, c < 2);
                let cut = (top && sel.continues_above && row == 0)
                    || (!top && sel.continues_below && row + 1 == rows);
                let at = format!("corner {c} of instance {n}: {label}");
                if cut {
                    assert_eq!(rad, 0.0, "{at}");
                    continue;
                }
                assert!(rad.abs() <= big && rad.abs() <= ch / 2.0, "{at}");
                if rad > 0.0 {
                    assert!(rad <= (x1 - x0) / 2.0, "{at}");
                }
                match if top { above } else { below } {
                    None => {
                        let full = big.min((x1 - x0) / 2.0).min(ch / 2.0);
                        assert_eq!(rad, full, "{at}");
                    }
                    Some(o) => {
                        let [ox0, _, ox1, _] = core(&o);
                        let out_by = if left { ox0 - x0 } else { x1 - ox1 };
                        let want = big.min(out_by.abs() / 2.0).min(ch / 2.0);
                        let want = if out_by < 0.0 { -want } else { want };
                        assert_eq!(rad, want, "{at}");
                    }
                }
            }
        }
    }
    // a run of many seeds draws rows and both kinds of corner
    if seeds.len() >= 300 {
        assert!(instances > 300 && concave > 50, "{instances} {concave}");
    }
}
