//! GPU smoke test for `TermView` (plan step 5): a small grid rendered offscreen. Prints
//! `SKIPPED` without an adapter unless `LUNE_REQUIRE_GPU=1`.

mod common;

use std::sync::Arc;

use cosmic_text::{FontSystem, fontdb};
use lune_termview::{
    Attrs, Cell, Color, Cursor, Grid, SelectionKind, SelectionRange, TermFonts, TermTheme,
    TermView, UnderlineStyle, ViewState,
};
use lune_ui::custom::{CustomDraw, CustomFrame};
use lune_ui::text::TextRendering;

const REGULAR: &[u8] = include_bytes!("fonts/RznMono-Regular.subset.ttf");
const BOLD: &[u8] = include_bytes!("fonts/RznMono-Bold.subset.ttf");
const TWEMOJI: &[u8] = include_bytes!("fonts/TwemojiLunegit.subset.ttf");

const CLEAR: [u8; 4] = [10, 20, 30, 255];
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

fn test_fonts() -> (FontSystem, TermFonts) {
    let mut db = fontdb::Database::new();
    let mono = db.load_font_source(fontdb::Source::Binary(Arc::new(REGULAR)));
    db.load_font_source(fontdb::Source::Binary(Arc::new(BOLD)));
    let family = db.face(mono[0]).expect("face").families[0].0.clone();
    (
        FontSystem::new_with_locale_and_db("en-US".to_owned(), db),
        TermFonts {
            family,
            size: 13.0,
            line_height: 17.0,
            emoji_family: None,
            icon_family: None,
            ligatures: false,
        },
    )
}

fn cell(f: impl FnOnce(&mut Cell)) -> Cell {
    let mut c = Cell::default();
    f(&mut c);
    c
}

fn view() -> ViewState<'static> {
    ViewState {
        cursor: Cursor {
            visible: false,
            ..Cursor::default()
        },
        focused: true,
        blink_on: true,
        selection: &[],
        hover_link: 0,
        hug_text: false,
        bg_alpha: 255,
    }
}

/// Renders `tv` into a fresh target of `size`; returns RGBA8 pixels.
fn draw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tv: &mut TermView,
    size: (u32, u32),
    scale: f32,
) -> Vec<u8> {
    draw_with(device, queue, tv, size, scale, TextRendering::OFF)
}

/// [`draw`] with the frame's text setting.
fn draw_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tv: &mut TermView,
    size: (u32, u32),
    scale: f32,
    text: TextRendering,
) -> Vec<u8> {
    let target = lune_ui::dump::target(device, FORMAT, size);
    let frame = CustomFrame {
        size,
        scale,
        format: FORMAT,
        text,
    };
    tv.prepare(device, queue, &frame);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("termview test"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: f64::from(CLEAR[0]) / 255.0,
                        g: f64::from(CLEAR[1]) / 255.0,
                        b: f64::from(CLEAR[2]) / 255.0,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        tv.render(&mut pass, &frame);
    }
    queue.submit(Some(enc.finish()));
    lune_ui::dump::read_rgba(device, queue, &target).expect("readback")
}

fn px(img: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [img[i], img[i + 1], img[i + 2], img[i + 3]]
}

fn close(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
}

#[test]
fn background_cell_and_clear_colour() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let mut tv = TermView::new(&device, FORMAT, fonts, TermTheme::lunegit_one_dark());
    let mut grid = Grid::new(4, 2);
    grid.set(0, 0, cell(|c| c.bg = Color::Rgb(200, 0, 0)));
    tv.update(
        &mut fs,
        &mut grid,
        &view(),
        (0.0, 0.0),
        2.0,
        TextRendering::OFF,
    );
    let m = tv.metrics(&mut fs, 2.0);
    assert_eq!((m.cell_w, m.cell_h), (16, 34));
    let (w, h) = (4 * m.cell_w, 2 * m.cell_h);
    let img = draw(&device, &queue, &mut tv, (w, h), 2.0);
    let centre = |col: u32, row: u32| {
        px(
            &img,
            w,
            col * m.cell_w + m.cell_w / 2,
            row * m.cell_h + m.cell_h / 2,
        )
    };
    assert!(close(centre(0, 0), [200, 0, 0, 255]), "{:?}", centre(0, 0));
    assert!(close(centre(1, 0), CLEAR), "{:?}", centre(1, 0));
    assert!(close(centre(0, 1), CLEAR), "{:?}", centre(0, 1));
}

#[test]
fn text_stays_in_its_cell_and_dirty_rows_update() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let mut tv = TermView::new(&device, FORMAT, fonts, TermTheme::lunegit_one_dark());
    let mut grid = Grid::new(3, 2);
    grid.set(0, 1, cell(|c| c.set_char('W')));
    tv.update(
        &mut fs,
        &mut grid,
        &view(),
        (0.0, 0.0),
        2.0,
        TextRendering::OFF,
    );
    let m = tv.metrics(&mut fs, 2.0);
    let (w, h) = (3 * m.cell_w, 2 * m.cell_h);
    let img = draw(&device, &queue, &mut tv, (w, h), 2.0);
    let ink = |img: &[u8], x0: u32, y0: u32, x1: u32, y1: u32| -> usize {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                if px(img, w, x, y) != CLEAR {
                    n += 1;
                }
            }
        }
        n
    };
    // W is inked in cell (0,1); the spill cell (0,2) and everything else stay clear
    assert!(ink(&img, m.cell_w, 0, 2 * m.cell_w, m.cell_h) > 20);
    assert_eq!(ink(&img, 0, 0, m.cell_w, h), 0, "left of the glyph");
    assert_eq!(ink(&img, 0, m.cell_h, w, h), 0, "row below");

    // change only row 1: the row-0 glyph survives, the new glyph shows up
    grid.set(1, 0, cell(|c| c.set_char('i')));
    tv.update(
        &mut fs,
        &mut grid,
        &view(),
        (0.0, 0.0),
        2.0,
        TextRendering::OFF,
    );
    let img2 = draw(&device, &queue, &mut tv, (w, h), 2.0);
    assert_eq!(
        ink(&img2, 0, 0, w, m.cell_h),
        ink(&img, 0, 0, w, m.cell_h),
        "row 0 unchanged"
    );
    assert!(ink(&img2, 0, m.cell_h, m.cell_w, h) > 0, "row 1 drawn");
}

#[test]
fn decorations_cursor_and_selection_draw() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let mut theme = TermTheme::lunegit_one_dark();
    theme.cursor = [255, 255, 255, 255];
    let mut tv = TermView::new(&device, FORMAT, fonts, theme);
    let mut grid = Grid::new(4, 1);
    grid.set(
        0,
        0,
        cell(|c| {
            c.underline = UnderlineStyle::Curly;
            c.underline_color = Color::Rgb(255, 0, 255);
        }),
    );
    grid.set(0, 1, cell(|c| c.attrs.insert(Attrs::STRIKETHROUGH)));
    let mut v = view();
    v.cursor.visible = true;
    v.cursor.col = 3;
    tv.update(&mut fs, &mut grid, &v, (0.0, 0.0), 2.0, TextRendering::OFF);
    let m = tv.metrics(&mut fs, 2.0);
    let (w, h) = (4 * m.cell_w, m.cell_h);
    let img = draw(&device, &queue, &mut tv, (w, h), 2.0);
    // opaque white block cursor in the last cell
    assert!(close(
        px(&img, w, 3 * m.cell_w + 8, 17),
        [255, 255, 255, 255]
    ));
    // the curly underline put magenta-ish ink at the bottom of cell 0
    let magenta = (0..m.cell_w)
        .flat_map(|x| (m.cell_h - 4..m.cell_h).map(move |y| (x, y)))
        .any(|(x, y)| {
            let p = px(&img, w, x, y);
            p[0] > 100 && p[2] > 100 && p[1] < 60
        });
    assert!(magenta, "curly underline");
    // strike: ink across the middle of cell 1 (foreground, grey-blue)
    let mid = px(&img, w, m.cell_w + 8, m.char_top as u32 + m.char_h / 2);
    assert_ne!(mid, CLEAR, "strikethrough");
}

fn fill(grid: &mut Grid, text: &str, row: usize) {
    for (c, ch) in text.chars().enumerate() {
        grid.set(row, c, cell(|x| x.set_char(ch)));
    }
}

/// Persistent buffers: after row edits, buffer growth, a resize and an atlas reset, the
/// incrementally updated view must draw exactly what a fresh view draws for the same grid.
#[test]
fn incremental_updates_match_a_fresh_view() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let theme = TermTheme::lunegit_one_dark();
    let mut tv = TermView::new(&device, FORMAT, fonts.clone(), theme.clone());
    let mut grid = Grid::new(24, 4);
    let metrics = tv.metrics(&mut fs, 2.0);
    let size = (30 * metrics.cell_w, 6 * metrics.cell_h);
    let fresh = |fs: &mut FontSystem, grid: &mut Grid, v: &ViewState<'_>| {
        let mut other = TermView::new(&device, FORMAT, fonts.clone(), theme.clone());
        other.update(fs, grid, v, (4.0, 2.0), 2.0, TextRendering::OFF);
        // `update` cleared the dirty flags; the caller's view must still see its own changes
        draw(&device, &queue, &mut other, size, 2.0)
    };
    let v = view();
    fill(&mut grid, "abc", 0);
    tv.update(&mut fs, &mut grid, &v, (4.0, 2.0), 2.0, TextRendering::OFF);
    draw(&device, &queue, &mut tv, size, 2.0);

    // a long row: more instances than the initial per-row slot
    fill(&mut grid, "The quick brown fox jumps", 1);
    grid.set(1, 3, cell(|c| c.bg = Color::Rgb(9, 90, 200)));
    tv.update(&mut fs, &mut grid, &v, (4.0, 2.0), 2.0, TextRendering::OFF);
    let a = draw(&device, &queue, &mut tv, size, 2.0);
    let mut copy = grid.clone();
    copy.mark_all_dirty();
    assert_eq!(a, fresh(&mut fs, &mut copy, &v), "after growth");

    // edit one row only
    fill(&mut grid, "xyz", 2);
    tv.update(&mut fs, &mut grid, &v, (4.0, 2.0), 2.0, TextRendering::OFF);
    let b = draw(&device, &queue, &mut tv, size, 2.0);
    let mut copy = grid.clone();
    copy.mark_all_dirty();
    assert_eq!(b, fresh(&mut fs, &mut copy, &v), "after one dirty row");

    // an atlas reset kills every UV: the next update must re-place all rows
    tv.atlas_mut()
        .core_mut()
        .reset_grow(lune_termview::Page::Mask);
    tv.update(&mut fs, &mut grid, &v, (4.0, 2.0), 2.0, TextRendering::OFF);
    let c = draw(&device, &queue, &mut tv, size, 2.0);
    assert_eq!(b, c, "after an atlas reset");

    // resize
    grid.resize(26, 5);
    fill(&mut grid, "0123456789012345678901234", 4);
    tv.update(&mut fs, &mut grid, &v, (4.0, 2.0), 2.0, TextRendering::OFF);
    let d = draw(&device, &queue, &mut tv, size, 2.0);
    let mut copy = grid.clone();
    copy.mark_all_dirty();
    assert_eq!(d, fresh(&mut fs, &mut copy, &v), "after resize");
}

/// A grid with a background, a glyph, an underline and a cursor, so every pipeline draws: the
/// rects, the mask glyphs, the decorations and the overlay.
fn busy_grid() -> (Grid, ViewState<'static>) {
    let mut grid = Grid::new(4, 2);
    grid.set(0, 0, cell(|c| c.bg = Color::Rgb(200, 0, 0)));
    grid.set(
        0,
        1,
        cell(|c| {
            c.set_char('W');
            c.underline = UnderlineStyle::Curly;
            c.underline_color = Color::Rgb(255, 0, 255);
        }),
    );
    let mut v = view();
    v.cursor = Cursor {
        visible: true,
        row: 1,
        col: 2,
        ..Cursor::default()
    };
    (grid, v)
}

/// The grid at `opacity`, drawn over the clear colour.
fn drawn_at(opacity: Option<f32>) -> (Vec<u8>, u32) {
    let (_gpu, device, queue, _) = common::device().expect("a device (checked by the caller)");
    let (mut fs, fonts) = test_fonts();
    let mut tv = TermView::new(&device, FORMAT, fonts, TermTheme::lunegit_one_dark());
    if let Some(o) = opacity {
        tv.set_opacity(o);
    }
    let (mut grid, v) = busy_grid();
    tv.update(&mut fs, &mut grid, &v, (0.0, 0.0), 2.0, TextRendering::OFF);
    let m = tv.metrics(&mut fs, 2.0);
    let (w, h) = (4 * m.cell_w, 2 * m.cell_h);
    (draw(&device, &queue, &mut tv, (w, h), 2.0), w)
}

#[test]
fn opacity_scales_every_pipeline_and_a_default_view_is_opaque() {
    if !common::has_device() {
        return;
    }
    let (full, w) = drawn_at(None);
    let (one, _) = drawn_at(Some(1.0));
    assert_eq!(full, one, "the default is opacity 1");
    // Something other than the clear colour is drawn, so the comparisons below mean something.
    let inked = full
        .chunks_exact(4)
        .filter(|p| p[..3] != CLEAR[..3])
        .count();
    assert!(inked > 200, "{inked} inked pixels");
    // Half: every pixel is the clear colour moved half way to the opaque one (premultiplied
    // colours scale with the opacity, so the blend is linear in it).
    let (half, _) = drawn_at(Some(0.5));
    let mut worst = 0u8;
    for (i, (h, f)) in half.chunks_exact(4).zip(full.chunks_exact(4)).enumerate() {
        for k in 0..3 {
            let want = CLEAR[k] as f32 + (f[k] as f32 - CLEAR[k] as f32) * 0.5;
            let d = (h[k] as f32 - want).abs().round() as u8;
            worst = worst.max(d);
            assert!(d <= 2, "pixel {i} channel {k}: {} vs {want}", h[k]);
        }
    }
    assert!(worst <= 2);
    // The red cell's centre, by hand: 200 * 0.5 + 10 * 0.5 = 105.
    let c = px(&half, w, 8, 17);
    assert!(
        c.iter()
            .zip([105u8, 10, 15, 255])
            .all(|(a, b)| a.abs_diff(b) <= 2),
        "{c:?}"
    );
    // Zero draws nothing at all; out of range and NaN are the clamp's.
    let (none, _) = drawn_at(Some(0.0));
    assert!(none.chunks_exact(4).all(|p| p == CLEAR), "opacity 0");
    let (over, _) = drawn_at(Some(3.0));
    assert_eq!(over, full, "above 1 is 1");
    let (nan, _) = drawn_at(Some(f32::NAN));
    assert_eq!(nan, full, "NaN is 1");
}

/// A rig of its own: the other cases' fallback stays the mono faces only.
fn colour_fonts() -> (FontSystem, TermFonts) {
    let (mut fs, mut fonts) = test_fonts();
    let id = fs
        .db_mut()
        .load_font_source(fontdb::Source::Binary(Arc::new(TWEMOJI)));
    let family = fs.db().face(id[0]).expect("face").families[0].0.clone();
    fonts.emoji_family = Some(family);
    (fs, fonts)
}

/// One colour glyph, alone in the grid, at `opacity`.
fn colour_glyph_at(opacity: f32) -> Vec<u8> {
    let (_gpu, device, queue, _) = common::device().expect("a device (checked by the caller)");
    let (mut fs, fonts) = colour_fonts();
    let mut tv = TermView::new(&device, FORMAT, fonts, TermTheme::lunegit_one_dark());
    tv.set_opacity(opacity);
    let mut grid = Grid::new(4, 1);
    grid.set(
        0,
        0,
        cell(|c| {
            c.set_char('\u{1F600}');
            c.width = 2;
        }),
    );
    grid.set(0, 1, cell(|c| c.width = 0));
    tv.update(
        &mut fs,
        &mut grid,
        &view(),
        (0.0, 0.0),
        2.0,
        TextRendering::OFF,
    );
    let m = tv.metrics(&mut fs, 2.0);
    draw(&device, &queue, &mut tv, (4 * m.cell_w, m.cell_h), 2.0)
}

/// The colour-glyph path (`fs_glyph_color`): the page already holds premultiplied colour, so the
/// opacity is applied in its own place. A colour glyph has channels a mask glyph's single tint
/// cannot, which is what proves this path drew it.
#[test]
fn opacity_scales_a_colour_glyph() {
    if !common::has_device() {
        return;
    }
    let full = colour_glyph_at(1.0);
    let inked = full
        .chunks_exact(4)
        .filter(|p| {
            let spread = |a: u8, b: u8| a.abs_diff(b) > 40;
            p[..3] != CLEAR[..3] && (spread(p[0], p[2]) || spread(p[1], p[2]))
        })
        .count();
    assert!(inked > 50, "{inked} coloured pixels: no colour glyph drawn");
    let half = colour_glyph_at(0.5);
    for (i, (h, f)) in half.chunks_exact(4).zip(full.chunks_exact(4)).enumerate() {
        for k in 0..3 {
            let want = CLEAR[k] as f32 + (f[k] as f32 - CLEAR[k] as f32) * 0.5;
            assert!(
                (h[k] as f32 - want).abs() <= 2.0,
                "pixel {i} channel {k}: {} vs {want}",
                h[k]
            );
        }
    }
    let none = colour_glyph_at(0.0);
    assert!(none.chunks_exact(4).all(|p| p == CLEAR), "opacity 0");
}

/// One view drawn SMOOTH, then OFF, then SMOOTH again draws at each step what a fresh view
/// draws at that setting: a toggle never serves a glyph rasterized under the other one. Also
/// checks the two settings really differ on text (a guard against a test that proves nothing).
#[test]
fn no_stale_glyph_across_text_settings() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let theme = TermTheme::lunegit_one_dark();
    let mut grid = Grid::new(24, 2);
    fill(&mut grid, "The quick brown fox WAVE", 0);
    fill(&mut grid, "jumps over 0123456789 ag", 1);
    let v = view();
    let mut tv = TermView::new(&device, FORMAT, fonts.clone(), theme.clone());
    let m = tv.metrics(&mut fs, 2.0);
    let size = (24 * m.cell_w, 2 * m.cell_h);
    let fresh = |fs: &mut FontSystem, grid: &mut Grid, text: TextRendering| {
        let mut other = TermView::new(&device, FORMAT, fonts.clone(), theme.clone());
        grid.mark_all_dirty();
        other.update(fs, grid, &v, (0.0, 0.0), 2.0, text);
        draw_with(&device, &queue, &mut other, size, 2.0, text)
    };
    let mut seen = Vec::new();
    for (step, text) in [
        TextRendering::SMOOTH,
        TextRendering::OFF,
        TextRendering::SMOOTH,
        TextRendering::OFF,
    ]
    .into_iter()
    .enumerate()
    {
        // the persistent view is updated WITHOUT marking the grid dirty: only the setting changed
        tv.update(&mut fs, &mut grid, &v, (0.0, 0.0), 2.0, text);
        let got = draw_with(&device, &queue, &mut tv, size, 2.0, text);
        let want = fresh(&mut fs, &mut grid, text);
        assert_eq!(
            got, want,
            "step {step} ({text:?}) differs from a fresh view"
        );
        seen.push(got);
    }
    assert_ne!(seen[0], seen[1], "SMOOTH and OFF draw the same pixels");
    assert_eq!(seen[0], seen[2], "SMOOTH is not repeatable");
    assert_eq!(seen[1], seen[3], "OFF is not repeatable");
}

/// What the shape rules make of one corner of a row's share of a selection.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Corner {
    /// A quarter circle cut out of the core.
    Convex,
    /// A concave fillet added beside the core, where the row above or below reaches further.
    Fillet,
    Square,
}

/// One row's share of a selection, written out by hand: the columns `lo..hi` of `row`, and its
/// corners top-left, top-right, bottom-right, bottom-left.
struct Part {
    range: usize,
    row: u32,
    lo: u32,
    hi: u32,
    corners: [Corner; 4],
}

/// The ranges of the shape test (20 columns, 17 rows, no two ranges on one row or on adjacent
/// rows) and every part they are expected to draw.
fn shape_scene() -> (Vec<SelectionRange>, Vec<Part>) {
    use Corner::{Convex as V, Fillet as F, Square as S};
    use SelectionKind::{Block, Linear};
    let range = |start, end, kind| SelectionRange {
        start,
        end,
        kind,
        continues_above: false,
        continues_below: false,
    };
    let ranges = vec![
        // a one-cell step on the left, a six-cell step on the right
        range((0, 1), (2, 13), Linear),
        // a six-cell step on the left, a one-cell step on the right
        range((4, 6), (6, 18), Linear),
        // one-cell steps on both sides of one row boundary
        range((8, 1), (9, 18), Linear),
        range((11, 4), (13, 11), Block),
        // two rows that do not touch
        range((15, 14), (16, 5), Linear),
    ];
    let part = |range, row, lo, hi, corners| Part {
        range,
        row,
        lo,
        hi,
        corners,
    };
    let parts = vec![
        part(0, 0, 1, 20, [V, V, S, F]),
        part(0, 1, 0, 20, [V, S, V, S]),
        part(0, 2, 0, 14, [S, F, V, V]),
        part(1, 4, 6, 20, [V, V, S, F]),
        part(1, 5, 0, 20, [V, S, V, S]),
        part(1, 6, 0, 19, [S, F, V, V]),
        part(2, 8, 1, 20, [V, V, V, F]),
        part(2, 9, 0, 19, [V, F, V, V]),
        part(3, 11, 4, 12, [V, V, S, S]),
        part(3, 12, 4, 12, [S, S, S, S]),
        part(3, 13, 4, 12, [S, S, V, V]),
        part(4, 15, 14, 20, [V, V, V, V]),
        part(4, 16, 0, 6, [V, V, V, V]),
    ];
    (ranges, parts)
}

/// The selection is one coat of its colour everywhere: nowhere darker or lighter than that where
/// two rows meet, rounded only at its corners, filled at its steps. The theme's alpha is raised to
/// a half so that two coats would be unmistakable. Radius 0 runs first: the shape is then the
/// plain cell rects, a known answer that checks the test's own arithmetic and sampling.
#[test]
fn selection_shape_is_one_coat_without_gaps() {
    let Some((_gpu, device, queue, _)) = common::device() else {
        return;
    };
    let (mut fs, fonts) = test_fonts();
    let (ranges, parts) = shape_scene();
    let default_radius = TermTheme::lunegit_one_dark().selection_radius;
    assert!(default_radius > 0.0, "the default theme rounds");
    for theme_radius in [0.0, default_radius] {
        for scale in [1.0f32, 2.0] {
            let mut theme = TermTheme::lunegit_one_dark();
            theme.selection[3] = 0x80;
            theme.selection_radius = theme_radius;
            // one coat over the clear colour: premultiplied source over an opaque target
            let a = f64::from(theme.selection[3]) / 255.0;
            let mut coat = [255u8; 4];
            for k in 0..3 {
                let v = f64::from(theme.selection[k]) * a + f64::from(CLEAR[k]) * (1.0 - a);
                coat[k] = v.round() as u8;
            }
            assert!(
                (0..3).all(|k| coat[k].abs_diff(CLEAR[k]) > 20),
                "one coat {coat:?} stands out from the clear colour"
            );

            let mut tv = TermView::new(&device, FORMAT, fonts.clone(), theme);
            let mut grid = Grid::new(20, 17);
            let v = ViewState {
                selection: &ranges,
                ..view()
            };
            // a margin around the grid, so that anything spilling out of it shows
            let origin = (4.0, 4.0);
            tv.update(&mut fs, &mut grid, &v, origin, scale, TextRendering::OFF);
            let m = tv.metrics(&mut fs, scale);
            let (cw, ch) = (m.cell_w, m.cell_h);
            let margin = (4.0 * scale) as u32;
            let (w, h) = (20 * cw + 2 * margin, 17 * ch + 2 * margin);
            let img = draw(&device, &queue, &mut tv, (w, h), scale);

            let r = (theme_radius * scale) as u32;
            // every step here is a cell or more, so no corner's radius is clamped
            assert!(2 * r <= cw && 2 * r <= ch, "radius {r} cell {cw}x{ch}");
            // x0, y0, x1, y1 of a part's core
            let core = |p: &Part| {
                [
                    margin + p.lo * cw,
                    margin + p.row * ch,
                    margin + p.hi * cw,
                    margin + (p.row + 1) * ch,
                ]
            };
            let in_core = |p: &Part, x: u32, y: u32| {
                let [x0, y0, x1, y1] = core(p);
                (x0..x1).contains(&x) && (y0..y1).contains(&y)
            };
            // the r x r square beside the core in which a fillet lies
            let in_fillet = |p: &Part, x: u32, y: u32| {
                let [x0, y0, x1, y1] = core(p);
                p.corners.iter().enumerate().any(|(i, &c)| {
                    let (left, top) = (i == 0 || i == 3, i < 2);
                    let xs = if left { x0 - r..x0 } else { x1..x1 + r };
                    let ys = if top { y0..y0 + r } else { y1 - r..y1 };
                    c == Corner::Fillet && xs.contains(&x) && ys.contains(&y)
                })
            };
            // farther than r + 1 px (pixel centre) from each convex corner of the part
            let clear_of_arcs = |p: &Part, x: u32, y: u32| {
                let [x0, y0, x1, y1] = core(p);
                let at = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
                r == 0
                    || p.corners.iter().zip(at).all(|(&c, (cx, cy))| {
                        let dx = x as f32 + 0.5 - cx as f32;
                        let dy = y as f32 + 0.5 - cy as f32;
                        c != Corner::Convex || dx.hypot(dy) > r as f32 + 1.0
                    })
            };
            let case = format!("scale {scale} radius {theme_radius}");

            let (mut full, mut max) = (0usize, [0u8; 3]);
            for y in 0..h {
                for x in 0..w {
                    let p = px(&img, w, x, y);
                    let at = || format!("{case}: pixel ({x},{y}) is {p:?}, one coat {coat:?}");
                    // never beyond one coat (and never past the clear colour either)
                    for k in 0..3 {
                        let (lo, hi) = (CLEAR[k].min(coat[k]), CLEAR[k].max(coat[k]));
                        assert!((lo - 1..=hi + 1).contains(&p[k]), "{}", at());
                        max[k] = max[k].max(p[k]);
                    }
                    assert_eq!(p[3], 255, "{}", at());
                    let mut cores = parts.iter().filter(|q| in_core(q, x, y));
                    match cores.next() {
                        Some(q) => {
                            assert!(cores.next().is_none(), "the expected parts overlap");
                            if r == 0 {
                                assert_eq!(p, coat, "{}", at());
                                full += 1;
                            } else if clear_of_arcs(q, x, y) {
                                assert!(close(p, coat), "no full coat: {}", at());
                                full += 1;
                            }
                        }
                        None => {
                            if !parts.iter().any(|q| in_fillet(q, x, y)) {
                                assert_eq!(p, CLEAR, "tint outside the shape: {}", at());
                            }
                        }
                    }
                }
            }

            let (mut convex, mut fillets) = (0usize, 0usize);
            for q in &parts {
                let [x0, y0, x1, y1] = core(q);
                for (i, &c) in q.corners.iter().enumerate() {
                    let (left, top) = (i == 0 || i == 3, i < 2);
                    let y = if top { y0 } else { y1 - 1 };
                    if r == 0 {
                        continue;
                    }
                    match c {
                        Corner::Convex => {
                            let x = if left { x0 } else { x1 - 1 };
                            let p = px(&img, w, x, y);
                            assert!(
                                p[0] + 20 < coat[0],
                                "{case}: convex corner ({x},{y}) of row {} is {p:?}",
                                q.row
                            );
                            convex += 1;
                        }
                        Corner::Fillet => {
                            // tinted where the fillet meets the core's corner...
                            let x = if left { x0 - 1 } else { x1 };
                            let p = px(&img, w, x, y);
                            assert!(
                                close(p, coat),
                                "{case}: fillet ({x},{y}) of row {} is {p:?}",
                                q.row
                            );
                            // ...and empty at the far corner of its square: an arc, not a box
                            let x = if left { x0 - r } else { x1 + r - 1 };
                            let y = if top { y0 + r - 1 } else { y1 - r };
                            let p = px(&img, w, x, y);
                            assert_eq!(p, CLEAR, "{case}: fillet far corner ({x},{y})");
                            fillets += 1;
                        }
                        Corner::Square => {}
                    }
                }
            }

            // both pixel rows at every boundary between joined rows were among the full-coat ones
            let mut seams = 0usize;
            for pair in parts.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                let (lo, hi) = (a.lo.max(b.lo), a.hi.min(b.hi));
                if a.range != b.range || a.row + 1 != b.row || lo >= hi {
                    continue;
                }
                let y = core(b)[1];
                let checked = (margin + lo * cw..margin + hi * cw)
                    .filter(|&x| clear_of_arcs(a, x, y - 1) && clear_of_arcs(b, x, y))
                    .inspect(|&x| {
                        for y in [y - 1, y] {
                            let p = px(&img, w, x, y);
                            assert!(close(p, coat), "{case}: seam at ({x},{y}): {p:?}");
                        }
                    })
                    .count();
                assert!(
                    checked > 0,
                    "{case}: boundary above row {} unchecked",
                    b.row
                );
                seams += 1;
            }
            assert_eq!(seams, 7, "{case}: joined row boundaries");
            let want = if r == 0 { (0, 0) } else { (30, 6) };
            assert_eq!((convex, fillets), want, "{case}: corners checked");
            println!(
                "{case}: one coat {coat:?}, brightest pixel {max:?}, {full} core pixels at one \
                 coat, {seams} row boundaries, {convex} convex corners, {fillets} fillets"
            );
        }
    }
}
