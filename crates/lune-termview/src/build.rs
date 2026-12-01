//! CPU instance builder (plan step 5): grid rows -> per-row instance vectors, view state ->
//! overlay rects. No GPU here, so everything is unit-testable; [`crate::render::TermView`]
//! uploads what this builds.
//!
//! Dirty tracking. [`Builder::update`] rebuilds only [`Grid::dirty_rows`] (plus rows holding
//! BLINK cells when the blink phase flips) and queues them for upload; it rebuilds and queues
//! every row when the grid size, scale, origin, metrics, theme, fonts, background alpha or the
//! atlas epoch changed.
//! The atlas protocol (see [`crate::atlas`]): a `Full` page is reset at most once per update and
//! the whole grid is rebuilt, because the reset killed every UV of that page; a glyph that still
//! does not fit afterwards is dropped for this frame and the grid is rebuilt again next update.

use bytemuck::{Pod, Zeroable};
use cosmic_text::{CacheKey, CacheKeyFlags, FontSystem};
use lune_ui::color::{Rgba, with_alpha_byte};
use lune_ui::text::{GlyphRasterizer, TextRendering};

use crate::atlas::{AtlasCore, AtlasKey, CustomKey, Entry, Full, Page, SwashRaster};
use crate::contain::{base_advance, glyph_x, is_blank, next_cell_blank, place};
use crate::custom_glyphs::has_custom_char;
use crate::glassy::{AlphaMemo, is_fill_glyph};
use crate::layout::{CellMetrics, GridLayout};
use crate::model::{
    Attrs, Cell, Cursor, CursorShape, Grid, SelectionRange, UnderlineStyle, ViewState,
};
use crate::text::{ShapedGlyph, Shaper, TermFonts, cell_metrics};
use crate::theme::{Resolved, TermTheme, resolve};

/// Most glyphs drawn for one cell (plan D11): a combining-mark flood stays bounded.
pub const MAX_GLYPHS_PER_CELL: usize = 8;

/// A filled rectangle (cell backgrounds). Physical px, premultiplied colour.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct RectInst {
    /// x, y, w, h
    pub rect: [f32; 4],
    pub color: [f32; 4],
}

/// A rectangle with rounded corners (cursor, selection, link hover). Physical px, premultiplied
/// colour.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct OverlayInst {
    /// x, y, w, h of the core rectangle.
    pub rect: [f32; 4],
    pub color: [f32; 4],
    /// Corner radii: top-left, top-right, bottom-right, bottom-left. `> 0` cuts a convex quarter
    /// circle out of that corner; `< 0` adds a concave fillet of `-r` px outside the core on that
    /// side, in the band between `rect`'s top and bottom; `0` is square.
    pub radii: [f32; 4],
}

/// One glyph bitmap. `uv` is x, y, w, h in the atlas page's texels; `clip` is x0, y0, x1, y1.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GlyphInst {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub clip: [f32; 4],
}

/// Decoration style codes understood by the shader.
pub const DECO_SOLID: f32 = 0.0;
pub const DECO_DOTTED: f32 = 1.0;
pub const DECO_DASHED: f32 = 2.0;
pub const DECO_CURLY: f32 = 3.0;

/// An underline, strikethrough or overline. `params` = style, line width, grid origin x, cell
/// width (the last two anchor the dotted, dashed and curly patterns to the grid).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct DecoInst {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub params: [f32; 4],
}

/// Everything one grid row draws.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowInstances {
    pub bgs: Vec<RectInst>,
    /// Glyphs on the mask page.
    pub mask: Vec<GlyphInst>,
    /// Glyphs on the colour page.
    pub color: Vec<GlyphInst>,
    pub decos: Vec<DecoInst>,
}

/// Cursor, selection and link-hover rects, rebuilt every update.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overlay {
    pub cursor: Vec<OverlayInst>,
    pub selection: Vec<OverlayInst>,
    pub link: Vec<OverlayInst>,
}

impl Overlay {
    /// All rects in paint order: cursor, selection, link hover (plan D9).
    pub fn rects(&self) -> impl Iterator<Item = &OverlayInst> {
        self.cursor.iter().chain(&self.selection).chain(&self.link)
    }

    pub fn len(&self) -> usize {
        self.cursor.len() + self.selection.len() + self.link.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Straight-alpha bytes -> premultiplied floats.
pub fn premul(c: Rgba) -> [f32; 4] {
    let a = f32::from(c[3]) / 255.0;
    [
        f32::from(c[0]) / 255.0 * a,
        f32::from(c[1]) / 255.0 * a,
        f32::from(c[2]) / 255.0 * a,
        a,
    ]
}

/// Alpha `a` scaled by `k` / 255, rounded to the nearest step; `a` itself at `k` = 255.
fn scale_alpha(a: u8, k: u8) -> u8 {
    ((u16::from(a) * u16::from(k) + 127) / 255) as u8
}

fn rect(x: i32, y: i32, w: i32, h: i32, color: [f32; 4]) -> RectInst {
    RectInst {
        rect: [x as f32, y as f32, w.max(0) as f32, h.max(0) as f32],
        color,
    }
}

/// A square-cornered overlay instance.
fn square(x: i32, y: i32, w: i32, h: i32, color: [f32; 4]) -> OverlayInst {
    OverlayInst {
        rect: rect(x, y, w, h, color).rect,
        color,
        radii: [0.0; 4],
    }
}

#[derive(Debug, Clone, PartialEq)]
struct BuildKey {
    cols: usize,
    rows: usize,
    origin_px: (i32, i32),
    metrics: CellMetrics,
    theme_rev: u64,
    fonts_rev: u64,
    epoch: u64,
    /// The text setting rows were built with ([`TextRendering::effective`]): another one gives
    /// other glyph images, so every row is rebuilt.
    text: TextRendering,
    /// [`ViewState::bg_alpha`] the rows' background rects and fill glyphs were built with.
    bg_alpha: u8,
}

/// What the row builder needs besides the mutable caches.
struct RowCtx<'a> {
    theme: &'a TermTheme,
    fonts: &'a TermFonts,
    text: TextRendering,
    m: CellMetrics,
    layout: GridLayout,
    blink_on: bool,
    bg_alpha: u8,
    cols: usize,
}

/// Atlas-protocol state shared by the rows of one update.
#[derive(Debug, Default)]
struct Protocol {
    /// Pages already reset in this update (index: mask, colour).
    reset: [bool; 2],
    /// A glyph was dropped because its page was full again after its reset.
    dropped: bool,
}

/// The CPU half of the renderer: caches, per-row instances and the upload queue.
pub struct Builder {
    fonts: TermFonts,
    theme: TermTheme,
    fonts_rev: u64,
    theme_rev: u64,
    shaper: Shaper,
    glyphs: GlyphRasterizer,
    metrics: Option<(u64, u32, CellMetrics)>,
    rows: Vec<RowInstances>,
    queued: Vec<bool>,
    overlay: Overlay,
    last: Option<BuildKey>,
    /// The text setting of the latest update ([`TextRendering::effective`]).
    text_seen: TextRendering,
    last_blink: Option<bool>,
    skip: bool,
    /// Rows built so far (never reset), and by the latest update.
    rows_built: u64,
    last_rows: usize,
    /// Whether the latest update rebuilt every row (its key changed).
    last_full: bool,
}

impl std::fmt::Debug for Builder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Builder")
            .field("rows", &self.rows.len())
            .field("skip", &self.skip)
            .finish_non_exhaustive()
    }
}

impl Builder {
    pub fn new(fonts: TermFonts, theme: TermTheme) -> Builder {
        Builder {
            fonts,
            theme,
            fonts_rev: 0,
            theme_rev: 0,
            shaper: Shaper::new(),
            glyphs: GlyphRasterizer::new(),
            metrics: None,
            rows: Vec::new(),
            queued: Vec::new(),
            overlay: Overlay::default(),
            last: None,
            text_seen: TextRendering::OFF,
            last_blink: None,
            skip: true,
            rows_built: 0,
            last_rows: 0,
            last_full: false,
        }
    }

    pub fn theme(&self) -> &TermTheme {
        &self.theme
    }

    pub fn fonts(&self) -> &TermFonts {
        &self.fonts
    }

    /// New colours; every row is rebuilt on the next update.
    pub fn set_theme(&mut self, theme: TermTheme) {
        self.theme = theme;
        self.theme_rev += 1;
    }

    /// New fonts; clears the shaper and rebuilds every row on the next update. The caller wipes
    /// the atlas (its keys name the old faces).
    pub fn set_fonts(&mut self, fonts: TermFonts) {
        self.fonts = fonts;
        self.fonts_rev += 1;
        self.shaper.clear();
        self.metrics = None;
    }

    /// The text setting the latest `update` was given ([`TextRendering::effective`]; OFF before
    /// the first update). The app's tests use it to prove every view of a frame got one value.
    pub fn text_rendering(&self) -> TextRendering {
        self.text_seen
    }

    /// Rows built so far (never reset), rows built by the latest update, and whether that update
    /// rebuilt every row. Counters only: the app's tab-switch trace reads them.
    pub fn row_counts(&self) -> (u64, usize, bool) {
        (self.rows_built, self.last_rows, self.last_full)
    }

    /// Cell metrics for the current fonts at `scale`, cached per (fonts, scale).
    pub fn metrics(&mut self, fs: &mut FontSystem, scale: f32) -> CellMetrics {
        let bits = scale.to_bits();
        if let Some((rev, b, m)) = &self.metrics
            && *rev == self.fonts_rev
            && *b == bits
        {
            return *m;
        }
        let m = cell_metrics(fs, &self.fonts, scale);
        self.metrics = Some((self.fonts_rev, bits, m));
        m
    }

    pub fn rows(&self) -> &[RowInstances] {
        &self.rows
    }

    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    /// True after an update with an unusable scale: nothing to draw.
    pub fn is_skipped(&self) -> bool {
        self.skip
    }

    /// Rows rebuilt since the last call, ascending; clears the queue.
    pub fn take_queued(&mut self) -> Vec<usize> {
        let rows = self
            .queued
            .iter()
            .enumerate()
            .filter_map(|(r, q)| q.then_some(r))
            .collect();
        self.queued.fill(false);
        rows
    }

    /// Queue every row (the GPU buffers were re-created).
    pub fn queue_all(&mut self) {
        self.queued.fill(true);
    }

    /// Rebuilds what changed, then the overlay, then clears the grid's dirty flags. `text` is how
    /// glyphs are rasterized (the toolkit's frame setting); a change of it rebuilds every row, and
    /// each glyph's atlas entry is keyed by the parameters it gives.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        core: &mut AtlasCore,
        fs: &mut FontSystem,
        grid: &mut Grid,
        view: &ViewState<'_>,
        origin: (f32, f32),
        scale: f32,
        text: TextRendering,
    ) {
        if !(scale.is_finite() && scale > 0.0) {
            self.skip = true;
            self.rows.clear();
            self.queued.clear();
            self.overlay = Overlay::default();
            self.last = None;
            self.last_rows = 0;
            self.last_full = false;
            grid.clear_dirty();
            return;
        }
        self.skip = false;
        self.text_seen = text.effective();
        let m = self.metrics(fs, scale);
        let layout = GridLayout::new(origin, m);
        let (cols, nrows) = (grid.cols(), grid.rows());
        let key = BuildKey {
            cols,
            rows: nrows,
            origin_px: layout.origin_px,
            metrics: m,
            theme_rev: self.theme_rev,
            fonts_rev: self.fonts_rev,
            epoch: core.epoch(),
            text: text.effective(),
            bg_alpha: view.bg_alpha,
        };
        let all = self.last.as_ref() != Some(&key);
        let mut todo: Vec<usize> = if all {
            self.rows = vec![RowInstances::default(); nrows];
            self.queued = vec![false; nrows];
            (0..nrows).collect()
        } else {
            let mut v: Vec<usize> = grid.dirty_rows().collect();
            if self.last_blink != Some(view.blink_on) {
                v.extend((0..nrows).filter(|&r| {
                    grid.row(r)
                        .is_some_and(|row| row.iter().any(|c| c.attrs.contains(Attrs::BLINK)))
                }));
                v.sort_unstable();
                v.dedup();
            }
            v
        };

        self.last_full = all;
        self.last_rows = 0;
        let mut proto = Protocol::default();
        let mut alphas = AlphaMemo::new(key.bg_alpha, self.theme.background);
        loop {
            let done = {
                let Builder {
                    fonts,
                    theme,
                    shaper,
                    glyphs,
                    rows,
                    queued,
                    last_rows: built,
                    ..
                } = &mut *self;
                let ctx = RowCtx {
                    theme,
                    fonts,
                    text: key.text,
                    m,
                    layout,
                    blink_on: view.blink_on,
                    bg_alpha: key.bg_alpha,
                    cols,
                };
                let mut done = true;
                for &r in &todo {
                    let Some(row) = grid.row(r) else { continue };
                    *built += 1;
                    match build_row(
                        &ctx,
                        shaper,
                        glyphs,
                        fs,
                        core,
                        &mut proto,
                        row,
                        r,
                        &mut alphas,
                    ) {
                        Ok(inst) => {
                            rows[r] = inst;
                            queued[r] = true;
                        }
                        Err(Restart) => {
                            done = false;
                            break;
                        }
                    }
                }
                done
            };
            if done {
                break;
            }
            // A page was reset: every UV of it is dead. At most one reset per page, so this
            // loop runs at most three times.
            todo = (0..nrows).collect();
        }

        self.rows_built = self.rows_built.saturating_add(self.last_rows as u64);
        self.last_blink = Some(view.blink_on);
        self.last = (!proto.dropped).then_some(BuildKey {
            epoch: core.epoch(),
            ..key
        });
        self.overlay = build_overlay(grid, view, &layout, &self.theme);
        grid.clear_dirty();
    }
}

/// An atlas page was reset mid-build: rebuild everything.
struct Restart;

fn page_index(p: Page) -> usize {
    match p {
        Page::Mask => 0,
        Page::Color => 1,
    }
}

fn fetch(
    core: &mut AtlasCore,
    raster: &mut SwashRaster<'_>,
    proto: &mut Protocol,
    key: AtlasKey,
) -> Result<Option<Entry>, Restart> {
    match core.get(raster, key) {
        Ok(e) => Ok(e),
        Err(Full(page)) => {
            let i = page_index(page);
            if proto.reset[i] {
                core.count_dropped();
                proto.dropped = true;
                Ok(None)
            } else {
                proto.reset[i] = true;
                core.reset_grow(page);
                Err(Restart)
            }
        }
    }
}

/// The character of a cell whose text is exactly one character with a procedural definition.
fn custom_char(text: &str) -> Option<char> {
    let mut it = text.chars();
    let (Some(c), None) = (it.next(), it.next()) else {
        return None;
    };
    has_custom_char(c).then_some(c)
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// The colour of a procedural glyph. A fill glyph on the glass (its cell unpainted, or painted at
/// the floor) takes the opacity of its own colour, so an arrow tip or half block matches the
/// surface it continues; every other glyph is `res.fg`.
fn custom_fg(ctx: &RowCtx<'_>, alphas: &mut AlphaMemo, ch: char, res: &Resolved) -> Rgba {
    if !is_fill_glyph(ch) {
        return res.fg;
    }
    if res.bg.is_some_and(|bg| alphas.alpha(bg) != ctx.bg_alpha) {
        return res.fg;
    }
    with_alpha_byte(res.fg, scale_alpha(res.fg[3], alphas.alpha(res.fg)))
}

/// Whether a cell can be part of a ligature run: one cell wide, its text one ASCII
/// punctuation char. (Shown and same style are checked by the run scan.)
fn lig_char(cell: &Cell) -> bool {
    cell.width == 1 && matches!(cell.text().as_bytes(), [b] if b.is_ascii_punctuation())
}

/// What a run must share: bold, italic and the resolved foreground. `None` for a cell that is
/// not eligible or not shown.
fn lig_style(ctx: &RowCtx<'_>, cell: &Cell) -> Option<(bool, bool, Rgba)> {
    if !lig_char(cell) {
        return None;
    }
    let res = resolve(cell, ctx.theme, ctx.blink_on);
    res.show_fg.then(|| {
        (
            cell.attrs.contains(Attrs::BOLD),
            cell.attrs.contains(Attrs::ITALIC),
            res.fg,
        )
    })
}

/// A ligature substitution for one cell: the glyph drawn instead of the cell's own, and the
/// first column of the contiguous span of substituted cells it belongs to (its clip's left edge).
type LigSub = Option<(u16, usize)>;

/// The ligature substitutions of a row, per column; `None` (and nothing allocated) when ligatures
/// are off or nothing in the row ligates. A run is a maximal stretch of two or more eligible,
/// shown cells of one bold, italic and foreground; it is shaped as one string only when every
/// cell shapes on its own to one real glyph of one face, and a cell is substituted only where
/// the run's glyph differs from its own. Anything else draws per cell (fail closed).
fn ligature_subs(
    ctx: &RowCtx<'_>,
    shaper: &mut Shaper,
    fs: &mut FontSystem,
    row: &[Cell],
) -> Option<Vec<LigSub>> {
    if !ctx.fonts.ligatures {
        return None;
    }
    let mut subs: Option<Vec<LigSub>> = None;
    let mut per: Vec<ShapedGlyph> = Vec::new();
    let mut text = String::new();
    let mut c = 0;
    while c < row.len() {
        let Some(style) = lig_style(ctx, &row[c]) else {
            c += 1;
            continue;
        };
        let start = c;
        c += 1;
        while c < row.len() && lig_style(ctx, &row[c]) == Some(style) {
            c += 1;
        }
        if c - start < 2 {
            continue;
        }
        let (bold, italic, _) = style;
        per.clear();
        let one_face = row[start..c].iter().all(|cell| {
            let shaped = shaper.shape(fs, ctx.fonts, cell.text(), bold, italic);
            match shaped.glyphs.as_slice() {
                [g] if g.glyph_id != 0 && per.first().is_none_or(|f| f.font_id == g.font_id) => {
                    per.push(*g);
                    true
                }
                _ => false,
            }
        });
        if !one_face {
            continue;
        }
        text.clear();
        text.extend(row[start..c].iter().map(Cell::text));
        let (font_id, weight) = (per[0].font_id, per[0].weight);
        let Some(ids) = shaper.ligate(fs, ctx.fonts, font_id, weight, &text, bold, italic) else {
            continue;
        };
        if ids.len() != per.len() {
            continue;
        }
        let mut k = 0;
        while k < ids.len() {
            if ids[k] == per[k].glyph_id {
                k += 1;
                continue;
            }
            let a = k;
            while k < ids.len() && ids[k] != per[k].glyph_id {
                k += 1;
            }
            let subs = subs.get_or_insert_with(|| vec![None; row.len()]);
            for j in a..k {
                subs[start + j] = Some((ids[j], start + a));
            }
        }
    }
    subs
}

#[allow(clippy::too_many_arguments)]
fn build_row(
    ctx: &RowCtx<'_>,
    shaper: &mut Shaper,
    glyphs: &mut GlyphRasterizer,
    fs: &mut FontSystem,
    core: &mut AtlasCore,
    proto: &mut Protocol,
    row: &[Cell],
    r: usize,
    alphas: &mut AlphaMemo,
) -> Result<RowInstances, Restart> {
    let m = &ctx.m;
    let scale = m.scale;
    let mut out = RowInstances::default();
    // open background run: (first col, end col, colour)
    let mut run: Option<(usize, usize, Rgba)> = None;
    let flush =
        |run: &mut Option<(usize, usize, Rgba)>, out: &mut RowInstances, alphas: &mut AlphaMemo| {
            if let Some((c0, c1, color)) = run.take() {
                let [x, y, _, h] = ctx.layout.cell_rect_px(r, c0, c1 - c0);
                let w = clamp_i32((c1 - c0) as i64 * i64::from(m.cell_w));
                let color = with_alpha_byte(color, scale_alpha(color[3], alphas.alpha(color)));
                out.bgs.push(rect(x, y, w, h, premul(color)));
            }
        };

    let subs = ligature_subs(ctx, shaper, fs, row);
    for (c, cell) in row.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        let span = usize::from(cell.width)
            .min(ctx.cols.saturating_sub(c))
            .max(1);
        let res = resolve(cell, ctx.theme, ctx.blink_on);

        match res.bg {
            Some(color) => match &mut run {
                Some((_, end, rc)) if *end == c && *rc == color => *end = c + span,
                _ => {
                    flush(&mut run, &mut out, alphas);
                    run = Some((c, c + span, color));
                }
            },
            None => flush(&mut run, &mut out, alphas),
        }

        if !res.show_fg {
            continue;
        }
        let [cell_x, row_top, _, _] = ctx.layout.cell_rect_px(r, c, span);

        let text = cell.text();
        if let Some(ch) = custom_char(text) {
            // Procedural glyph (box drawing, block, powerline): one cell-sized mask image, never
            // shaped, so bold and italic don't change it. A width-2 cell gets the one-cell image
            // at its leading cell, as xterm.js draws it.
            let mut raster = SwashRaster { glyphs, fs };
            let key = AtlasKey::Custom(CustomKey {
                ch,
                cell_w: m.cell_w,
                cell_h: m.cell_h,
                scale_bits: m.scale.to_bits(),
                font_size_bits: m.font_size.to_bits(),
            });
            if let Some(e) = fetch(core, &mut raster, proto, key)? {
                let (cw, ch_) = (m.cell_w as f32, m.cell_h as f32);
                out.mask.push(GlyphInst {
                    rect: [
                        cell_x as f32,
                        row_top as f32,
                        e.uv[2] as f32,
                        e.uv[3] as f32,
                    ],
                    uv: e.uv.map(|v| v as f32),
                    color: premul(custom_fg(ctx, alphas, ch, &res)),
                    clip: [
                        cell_x as f32,
                        row_top as f32,
                        cell_x as f32 + cw,
                        row_top as f32 + ch_,
                    ],
                });
            }
        } else if !is_blank(text) {
            let bold = cell.attrs.contains(Attrs::BOLD);
            let italic = cell.attrs.contains(Attrs::ITALIC);
            let shaped = shaper.shape(fs, ctx.fonts, text, bold, italic);
            let sub = subs.as_ref().and_then(|s| s[c]);
            // A ligated cell draws the run's glyph in place of its own, with the same font,
            // offsets and placement; only its clip reaches left to the span's first cell.
            let sub_glyph: [ShapedGlyph; 1];
            let drawn: &[ShapedGlyph] = match (sub, shaped.glyphs.first()) {
                (Some((glyph_id, _)), Some(g)) => {
                    sub_glyph = [ShapedGlyph { glyph_id, ..*g }];
                    &sub_glyph
                }
                _ => &shaped.glyphs,
            };
            if !shaped.glyphs.is_empty() {
                let advance_px = base_advance(&shaped.glyphs) * scale;
                let next_blank = next_cell_blank(row, c);
                let mut raster = SwashRaster { glyphs, fs };
                let key_of = |glyphs: &[ShapedGlyph], i: usize, pl: &crate::contain::Placement| {
                    let g: &ShapedGlyph = &glyphs[i];
                    let rs = pl.raster_scale;
                    let flags = if g.italic {
                        CacheKeyFlags::FAKE_ITALIC
                    } else {
                        CacheKeyFlags::empty()
                    };
                    let (key, xi, yi) = CacheKey::new(
                        g.font_id,
                        g.glyph_id,
                        m.font_size * scale * rs,
                        (
                            pl.origin_x + glyph_x(glyphs, i) * scale * rs,
                            (pl.baseline_y as f32 + g.y * scale * rs).trunc(),
                        ),
                        g.weight,
                        flags,
                    );
                    // the glyph's own physical size, as the toolkit computes its ppem
                    let params = ctx.text.glyph_params(f32::from_bits(key.font_size_bits));
                    (AtlasKey::Font(key, params), xi, yi)
                };
                // Whether the glyph is colour is known only once it is rasterized: probe the
                // first glyph as a mask glyph, then re-place if it turns out to be colour.
                let pl0 = place(
                    cell_x, row_top, m, cell.width, advance_px, false, next_blank,
                );
                let (k0, _, _) = key_of(&shaped.glyphs, 0, &pl0);
                let is_color =
                    fetch(core, &mut raster, proto, k0)?.is_some_and(|e| e.page == Page::Color);
                let pl = if is_color {
                    place(cell_x, row_top, m, cell.width, advance_px, true, next_blank)
                } else {
                    pl0
                };
                let mut clip = pl.clip.map(|v| v as f32);
                if let Some((_, c0)) = sub {
                    clip[0] = ctx.layout.cell_rect_px(r, c0, 1)[0] as f32;
                }
                let color = premul(res.fg);
                for i in 0..drawn.len().min(MAX_GLYPHS_PER_CELL) {
                    let (key, xi, yi) = key_of(drawn, i, &pl);
                    let Some(e) = fetch(core, &mut raster, proto, key)? else {
                        continue;
                    };
                    let inst = GlyphInst {
                        rect: [
                            (xi + e.left) as f32,
                            (yi - e.top) as f32,
                            e.uv[2] as f32,
                            e.uv[3] as f32,
                        ],
                        uv: e.uv.map(|v| v as f32),
                        color,
                        clip,
                    };
                    match e.page {
                        Page::Mask => out.mask.push(inst),
                        Page::Color => out.color.push(inst),
                    }
                }
            }
        }

        decorations(ctx, cell, &res, r, c, span, &mut out.decos);
    }
    flush(&mut run, &mut out, alphas);
    Ok(out)
}

fn line_width(m: &CellMetrics, div: f32) -> i32 {
    ((m.font_size * m.scale / div).floor() as i32).max(1)
}

/// Underline, strikethrough and overline of one cell (geometry after xterm.js
/// `TextureAtlas.ts:532-730`, on whole pixels; see the plan's step 5 builder rules).
fn decorations(
    ctx: &RowCtx<'_>,
    cell: &Cell,
    res: &crate::theme::Resolved,
    r: usize,
    c: usize,
    span: usize,
    out: &mut Vec<DecoInst>,
) {
    let m = &ctx.m;
    let [x, row_top, w, cell_h] = ctx.layout.cell_rect_px(r, c, span);
    let origin_x = ctx.layout.origin_px.0 as f32;
    let char_top = m.char_top;
    let char_h = m.char_h as i32;
    // rows relative to the row top, clamped into the cell
    let mut push = |y0: i32, h: i32, color: Rgba, style: f32, lw: i32| {
        let y0 = y0.clamp(0, cell_h.max(0));
        let y1 = y0.saturating_add(h).clamp(0, cell_h.max(0));
        if y1 > y0 {
            out.push(DecoInst {
                rect: [x as f32, (row_top + y0) as f32, w as f32, (y1 - y0) as f32],
                color: premul(color),
                params: [style, lw as f32, origin_x, m.cell_w as f32],
            });
        }
    };

    if cell.underline != UnderlineStyle::None {
        let lw = line_width(m, 15.0);
        // the band's bottom sits on the character box's bottom, moved up to stay inside the cell
        let bottom = (char_top + char_h).min(cell_h);
        let col = res.decoration;
        match cell.underline {
            UnderlineStyle::None => {}
            UnderlineStyle::Single => push(bottom - lw, lw, col, DECO_SOLID, lw),
            UnderlineStyle::Dotted => push(bottom - lw, lw, col, DECO_DOTTED, lw),
            UnderlineStyle::Dashed => push(bottom - lw, lw, col, DECO_DASHED, lw),
            UnderlineStyle::Double => {
                let top = bottom - 3 * lw;
                push(top, lw, col, DECO_SOLID, lw);
                push(top + 2 * lw, lw, col, DECO_SOLID, lw);
            }
            UnderlineStyle::Curly => push(bottom - 3 * lw, 3 * lw, col, DECO_CURLY, lw),
        }
    }
    if cell.attrs.contains(Attrs::STRIKETHROUGH) {
        let lw = line_width(m, 10.0);
        let centre = char_top + char_h / 2;
        push(centre - lw / 2, lw, res.fg, DECO_SOLID, lw);
    }
    if cell.attrs.contains(Attrs::OVERLINE) {
        let lw = line_width(m, 15.0);
        push(char_top, lw, res.fg, DECO_SOLID, lw);
    }
}

/// One grid row's share of a selection: the columns `lo..hi` of `row`, never empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    row: usize,
    lo: usize,
    hi: usize,
}

impl Span {
    /// Two spans on adjacent rows join into one shape only when their columns overlap; meeting at
    /// a corner point is not enough.
    fn touches(self, other: Span) -> bool {
        self.lo < other.hi && other.lo < self.hi
    }
}

/// The column where a row's text ends: past the last cell holding text (a wide character covers
/// its spacer), 0 for a row without text. This is where copying trims the same line.
fn text_end(row: &[Cell]) -> usize {
    row.iter()
        .enumerate()
        .rev()
        .find(|(_, c)| !c.text().is_empty())
        .map_or(0, |(i, c)| (i + usize::from(c.width.max(1))).min(row.len()))
}

/// The spans of one range, top to bottom, at most one per row. With `hug` each row stops at the
/// end of its text, and a row with nothing left is dropped.
fn selection_spans(grid: &Grid, range: &SelectionRange, hug: bool) -> Vec<Span> {
    (0..grid.rows())
        .filter_map(|row| {
            let cols = range.cols_in_row(row, grid.cols())?;
            let hi = if hug {
                cols.end.min(grid.row(row).map_or(0, text_end))
            } else {
                cols.end
            };
            (cols.start < hi).then_some(Span {
                row,
                lo: cols.start,
                hi,
            })
        })
        .collect()
}

/// Turns one range's spans into rounded instances, one per span. Spans on adjacent rows that
/// overlap make one shape: where a side steps, the row that sticks out gets a convex corner and the
/// row inside it a concave fillet beside its own core (negative radius), both at most half the step
/// they share; equal edges stay square. An edge with no joined row is convex at both ends. Cores sit
/// on whole pixels in their own row band and a fillet stays in its row's band within the wider row's
/// width, so no two instances of one range cover the same pixel. A corner cut off by the grid's top
/// or bottom (the range goes on out of view) is square. `radius` is in physical px.
fn shape_selection(
    out: &mut Vec<OverlayInst>,
    spans: &[Span],
    range: &SelectionRange,
    layout: &GridLayout,
    rows: usize,
    radius: f32,
    color: [f32; 4],
) {
    for (i, &s) in spans.iter().enumerate() {
        let above = i
            .checked_sub(1)
            .and_then(|j| spans.get(j))
            .copied()
            .filter(|&a| a.row + 1 == s.row && a.touches(s));
        let below = spans
            .get(i + 1)
            .copied()
            .filter(|&b| s.row + 1 == b.row && s.touches(b));
        let [x, y, w, h] = layout.cell_rect_px(s.row, s.lo, s.hi - s.lo);
        let core = square(x, y, w, h, color);
        let (w, h) = (core.rect[2], core.rect[3]);
        let cell_w = layout.metrics.cell_w as f32;
        let end = radius.min(w / 2.0).min(h / 2.0);
        // The radius of a corner on a joined edge: `out_by` is how many columns this span's side
        // reaches past the other row's (negative: it stops short of it).
        let joined = |out_by: f32| {
            let r = radius.min(out_by.abs() * cell_w / 2.0).min(h / 2.0);
            if out_by < 0.0 { 0.0 - r } else { r }
        };
        let corners = |other: Option<Span>| match other {
            None => (end, end),
            Some(o) => (
                joined(o.lo as f32 - s.lo as f32),
                joined(s.hi as f32 - o.hi as f32),
            ),
        };
        let (mut tl, mut tr) = corners(above);
        let (mut bl, mut br) = corners(below);
        if range.continues_above && s.row == 0 {
            (tl, tr) = (0.0, 0.0);
        }
        if range.continues_below && s.row + 1 == rows {
            (bl, br) = (0.0, 0.0);
        }
        out.push(OverlayInst {
            radii: [tl, tr, br, bl],
            ..core
        });
    }
}

/// Cursor, selection and link hover for this frame.
fn build_overlay(
    grid: &Grid,
    view: &ViewState<'_>,
    layout: &GridLayout,
    theme: &TermTheme,
) -> Overlay {
    let mut o = Overlay::default();
    let m = &layout.metrics;
    let (cols, rows) = (grid.cols(), grid.rows());
    let px = |v: f32| (v.round() as i32).max(1);
    let thin = px(m.scale);

    let cur: &Cursor = &view.cursor;
    if cur.visible && (!cur.blink || view.blink_on) && cur.row < rows && cur.col < cols {
        let mut col = cur.col;
        if grid.get(cur.row, col).is_some_and(|c| c.width == 0) && col > 0 {
            col -= 1;
        }
        let wide = grid.get(cur.row, col).is_some_and(|c| c.width >= 2);
        let span = if wide { 2.min(cols - col) } else { 1 };
        let [x, y, w, h] = layout.cell_rect_px(cur.row, col, span);
        let color = premul(theme.cursor);
        if view.focused {
            match cur.shape {
                CursorShape::Block => o.cursor.push(square(x, y, w, h, color)),
                CursorShape::Underline => {
                    let t = thin.min(h);
                    o.cursor.push(square(x, y + h - t, w, t, color));
                }
                CursorShape::Bar => o.cursor.push(square(x, y, thin.min(w), h, color)),
            }
        } else {
            // outline; the side edges stop at the top and bottom edges so a translucent cursor
            // does not double up in the corners
            let t = thin.min(h / 2).min(w / 2).max(1);
            o.cursor.push(square(x, y, w, t, color));
            o.cursor.push(square(x, y + h - t, w, t, color));
            o.cursor.push(square(x, y + t, t, h - 2 * t, color));
            o.cursor.push(square(x + w - t, y + t, t, h - 2 * t, color));
        }
    }

    let sel = premul(theme.selection);
    // `max` also turns a NaN radius into 0.
    let radius = (theme.selection_radius * m.scale).max(0.0);
    for range in view.selection {
        let spans = selection_spans(grid, range, view.hug_text);
        shape_selection(&mut o.selection, &spans, range, layout, rows, radius, sel);
    }

    if view.hover_link != 0 {
        let color = premul(theme.link_hover);
        let t = px(2.0 * m.scale);
        for r in 0..rows {
            let Some(row) = grid.row(r) else { continue };
            let mut run: Option<(usize, usize)> = None;
            let mut flush = |run: &mut Option<(usize, usize)>| {
                if let Some((c0, c1)) = run.take() {
                    let [x, y, w, h] = layout.cell_rect_px(r, c0, c1 - c0);
                    let t = t.min(h);
                    o.link.push(square(x, y + h - t, w, t, color));
                }
            };
            for (c, cell) in row.iter().enumerate() {
                if cell.width == 0 {
                    continue;
                }
                let span = usize::from(cell.width).min(cols - c);
                if cell.link == view.hover_link {
                    match &mut run {
                        Some((_, end)) if *end == c => *end = c + span,
                        _ => {
                            flush(&mut run);
                            run = Some((c, c + span));
                        }
                    }
                } else {
                    flush(&mut run);
                }
            }
            flush(&mut run);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Color, SelectionKind, SelectionRange};
    use cosmic_text::fontdb;
    use lune_ui::text::GlyphParams;
    use std::sync::Arc;

    const REGULAR: &[u8] = include_bytes!("../tests/fonts/RznMono-Regular.subset.ttf");
    const BOLD: &[u8] = include_bytes!("../tests/fonts/RznMono-Bold.subset.ttf");
    const SYMBOLS: &[u8] = include_bytes!("../tests/fonts/NotoSansSymbols2.subset.ttf");
    const TWEMOJI: &[u8] = include_bytes!("../tests/fonts/TwemojiLunegit.subset.ttf");

    struct Rig {
        b: Builder,
        fs: FontSystem,
        core: AtlasCore,
        grid: Grid,
        text: TextRendering,
    }

    fn rig(cols: usize, rows: usize) -> Rig {
        let mut db = fontdb::Database::new();
        let mono = db.load_font_source(fontdb::Source::Binary(Arc::new(REGULAR)));
        db.load_font_source(fontdb::Source::Binary(Arc::new(BOLD)));
        db.load_font_source(fontdb::Source::Binary(Arc::new(SYMBOLS)));
        db.load_font_source(fontdb::Source::Binary(Arc::new(TWEMOJI)));
        let family = db.face(mono[0]).expect("face").families[0].0.clone();
        let fonts = TermFonts {
            family,
            size: 13.0,
            line_height: 17.0,
            emoji_family: None,
            icon_family: None,
            ligatures: false,
        };
        Rig {
            b: Builder::new(fonts, TermTheme::lunegit_one_dark()),
            fs: FontSystem::new_with_locale_and_db("en-US".to_owned(), db),
            core: AtlasCore::new(512, 8192),
            grid: Grid::new(cols, rows),
            text: TextRendering::OFF,
        }
    }

    fn view(selection: &[SelectionRange]) -> ViewState<'_> {
        ViewState {
            cursor: Cursor {
                visible: false,
                ..Cursor::default()
            },
            focused: true,
            blink_on: true,
            selection,
            hover_link: 0,
            hug_text: false,
            bg_alpha: 255,
        }
    }

    impl Rig {
        fn update_with(&mut self, v: &ViewState<'_>, scale: f32) {
            self.b.update(
                &mut self.core,
                &mut self.fs,
                &mut self.grid,
                v,
                (0.0, 0.0),
                scale,
                self.text,
            );
        }
        fn update(&mut self) {
            self.update_with(&view(&[]), 2.0);
        }
    }

    fn bg(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb(r, g, b)
    }

    fn set_bg(rig: &mut Rig, row: usize, col: usize, c: Color) {
        let mut cell = Cell::default();
        cell.bg = c;
        assert!(rig.grid.set(row, col, cell));
    }

    #[test]
    fn background_runs_coalesce() {
        let mut r = rig(5, 1);
        let (a, b2) = (bg(1, 2, 3), bg(9, 9, 9));
        for (c, col) in [(0, a), (1, a), (2, b2), (4, a)] {
            set_bg(&mut r, 0, c, col);
        }
        r.update();
        let bgs = &r.b.rows()[0].bgs;
        let xs: Vec<[f32; 2]> = bgs.iter().map(|b| [b.rect[0], b.rect[2]]).collect();
        assert_eq!(xs, vec![[0.0, 32.0], [32.0, 16.0], [64.0, 16.0]], "{bgs:?}");
        assert!(bgs.iter().all(|b| b.rect[3] == 34.0));
    }

    #[test]
    fn theme_background_cell_paints_nothing() {
        let mut r = rig(2, 1);
        set_bg(&mut r, 0, 0, bg(0x1E, 0x1E, 0x1E));
        set_bg(&mut r, 0, 1, bg(0x1E, 0x1E, 0x1F));
        r.update();
        let bgs = &r.b.rows()[0].bgs;
        assert_eq!(bgs.len(), 1);
        assert_eq!(bgs[0].rect[0], 16.0);
    }

    #[test]
    fn wide_cell_background_is_two_cells() {
        let mut r = rig(4, 1);
        let mut lead = Cell::default();
        lead.width = 2;
        lead.bg = bg(1, 2, 3);
        let mut spacer = Cell::default();
        spacer.width = 0;
        spacer.bg = bg(1, 2, 3);
        r.grid.set(0, 1, lead);
        r.grid.set(0, 2, spacer);
        r.update();
        let bgs = &r.b.rows()[0].bgs;
        assert_eq!(bgs.len(), 1, "{bgs:?}");
        assert_eq!((bgs[0].rect[0], bgs[0].rect[2]), (16.0, 32.0));
    }

    #[test]
    fn underline_and_strike_line_widths() {
        let mut r = rig(2, 1);
        let mut u = Cell::default();
        u.set_char('a');
        u.underline = UnderlineStyle::Single;
        let mut s = Cell::default();
        s.set_char('b');
        s.attrs.insert(Attrs::STRIKETHROUGH);
        r.grid.set(0, 0, u);
        r.grid.set(0, 1, s);
        r.update();
        let d = &r.b.rows()[0].decos;
        assert_eq!(d.len(), 2, "{d:?}");
        assert_eq!(d[0].rect[3], 1.0, "underline lw: {d:?}");
        assert_eq!(d[0].params[0], DECO_SOLID);
        // inside the 34 px cell
        assert!(d[0].rect[1] + d[0].rect[3] <= 34.0);
        assert_eq!(d[1].rect[3], 2.0, "strike lw: {d:?}");
    }

    #[test]
    fn underline_styles_emit_their_codes() {
        let mut r = rig(5, 1);
        let styles = [
            UnderlineStyle::Double,
            UnderlineStyle::Curly,
            UnderlineStyle::Dotted,
            UnderlineStyle::Dashed,
        ];
        for (c, st) in styles.into_iter().enumerate() {
            let mut cell = Cell::default();
            cell.underline = st;
            r.grid.set(0, c, cell);
        }
        r.update();
        let codes: Vec<f32> = r.b.rows()[0].decos.iter().map(|d| d.params[0]).collect();
        assert_eq!(
            codes,
            vec![DECO_SOLID, DECO_SOLID, DECO_CURLY, DECO_DOTTED, DECO_DASHED]
        );
        let d = &r.b.rows()[0].decos;
        // double: two lines, a line width apart
        assert_eq!(d[1].rect[1] - d[0].rect[1], 2.0);
    }

    #[test]
    fn focused_cursor_shapes() {
        let mut r = rig(4, 2);
        let mut v = view(&[]);
        v.cursor = Cursor {
            row: 1,
            col: 2,
            shape: CursorShape::Block,
            blink: false,
            visible: true,
        };
        r.update_with(&v, 2.0);
        let c = r.b.overlay().cursor.clone();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].rect, [32.0, 34.0, 16.0, 34.0]);
        assert!((c[0].color[3] - 128.0 / 255.0).abs() < 1e-6);

        v.cursor.shape = CursorShape::Bar;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.overlay().cursor[0].rect, [32.0, 34.0, 2.0, 34.0]);

        v.cursor.shape = CursorShape::Underline;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.overlay().cursor[0].rect, [32.0, 66.0, 16.0, 2.0]);
    }

    #[test]
    fn unfocused_cursor_is_four_edges() {
        let mut r = rig(4, 2);
        let mut v = view(&[]);
        v.focused = false;
        v.cursor.visible = true;
        for shape in [CursorShape::Block, CursorShape::Bar, CursorShape::Underline] {
            v.cursor.shape = shape;
            r.update_with(&v, 2.0);
            assert_eq!(r.b.overlay().cursor.len(), 4, "{shape:?}");
        }
    }

    #[test]
    fn blinking_cursor_hides_in_the_off_phase() {
        let mut r = rig(2, 1);
        let mut v = view(&[]);
        v.cursor.visible = true;
        v.cursor.blink = true;
        v.blink_on = false;
        r.update_with(&v, 2.0);
        assert!(r.b.overlay().cursor.is_empty());
        v.blink_on = true;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.overlay().cursor.len(), 1);
        // outside the grid: nothing
        v.cursor.row = 5;
        r.update_with(&v, 2.0);
        assert!(r.b.overlay().cursor.is_empty());
    }

    #[test]
    fn cursor_on_spacer_moves_to_the_wide_cell() {
        let mut r = rig(4, 1);
        let mut lead = Cell::default();
        lead.width = 2;
        let mut spacer = Cell::default();
        spacer.width = 0;
        r.grid.set(0, 1, lead);
        r.grid.set(0, 2, spacer);
        let mut v = view(&[]);
        v.cursor.visible = true;
        v.cursor.col = 2;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.overlay().cursor[0].rect, [16.0, 0.0, 32.0, 34.0]);
    }

    #[test]
    fn linear_selection_over_three_rows_is_three_rects() {
        let mut r = rig(10, 5);
        let sel = [SelectionRange {
            start: (1, 4),
            end: (3, 2),
            kind: SelectionKind::Linear,
            continues_above: false,
            continues_below: false,
        }];
        r.update_with(&view(&sel), 2.0);
        let s = &r.b.overlay().selection;
        assert_eq!(s.len(), 3, "{s:?}");
        assert_eq!(s[0].rect, [64.0, 34.0, 96.0, 34.0]);
        assert_eq!(s[1].rect, [0.0, 68.0, 160.0, 34.0]);
        assert_eq!(s[2].rect, [0.0, 102.0, 48.0, 34.0]);
    }

    fn range(start: (usize, usize), end: (usize, usize), kind: SelectionKind) -> SelectionRange {
        SelectionRange {
            start,
            end,
            kind,
            continues_above: false,
            continues_below: false,
        }
    }

    fn lin(start: (usize, usize), end: (usize, usize)) -> SelectionRange {
        range(start, end, SelectionKind::Linear)
    }

    impl Rig {
        /// The selection instances of one update.
        fn select(&mut self, sel: &[SelectionRange], hug: bool, scale: f32) -> Vec<OverlayInst> {
            let mut v = view(sel);
            v.hug_text = hug;
            self.update_with(&v, scale);
            self.b.overlay().selection.clone()
        }

        fn selection_radius(&mut self, radius: f32) {
            let mut theme = TermTheme::lunegit_one_dark();
            theme.selection_radius = radius;
            self.b.set_theme(theme);
        }

        fn text(&mut self, row: usize, col: usize, s: &str) {
            for (i, ch) in s.chars().enumerate() {
                put(self, row, col + i, ch);
            }
        }
    }

    fn radii(s: &[OverlayInst]) -> Vec<[f32; 4]> {
        s.iter().map(|i| i.radii).collect()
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

    /// The magnitude a clamped radius has at the default theme radius.
    fn clamp3(r: f32, half_a: f32, half_b: f32) -> f32 {
        r.min(half_a).min(half_b)
    }

    #[test]
    fn selection_word_has_four_convex_corners() {
        let mut r = rig(10, 2);
        for scale in [1.0, 2.0] {
            let m = r.b.metrics(&mut r.fs, scale);
            let s = r.select(&[lin((0, 1), (0, 4))], false, scale);
            assert_eq!(s.len(), 1, "{s:?}");
            let (w, h) = (s[0].rect[2], s[0].rect[3]);
            assert_eq!((w, h), (4.0 * m.cell_w as f32, m.cell_h as f32));
            let want = clamp3(4.0 * scale, w / 2.0, h / 2.0);
            assert_eq!(
                want,
                4.0 * scale,
                "the default radius fits a four-cell word"
            );
            assert_eq!(s[0].radii, [want; 4], "scale {scale}");
        }
        // a radius larger than the span is clamped to half the width, then half the height
        r.selection_radius(40.0);
        for scale in [1.0, 2.0] {
            let m = r.b.metrics(&mut r.fs, scale);
            let one = r.select(&[lin((0, 2), (0, 2))], false, scale);
            assert_eq!(one[0].radii, [m.cell_w as f32 / 2.0; 4], "{scale}");
            let wide = r.select(&[lin((0, 0), (0, 9))], false, scale);
            assert_eq!(wide[0].radii, [m.cell_h as f32 / 2.0; 4], "{scale}");
        }
    }

    #[test]
    fn selection_three_linear_rows_round_out_and_in() {
        let mut r = rig(30, 3);
        let s = r.select(&[lin((0, 8), (2, 10))], false, 2.0);
        let m = r.b.metrics(&mut r.fs, 2.0);
        assert_eq!(cells_of(&s, &m), vec![(0, 8, 30), (1, 0, 30), (2, 0, 11)]);
        // R = 8 fits every corner: h/2 = 17, the steps are 8 and 19 cells wide
        let p = 8.0;
        assert_eq!(
            radii(&s),
            vec![[p, p, 0.0, -p], [p, 0.0, p, 0.0], [0.0, -p, p, p],]
        );
    }

    #[test]
    fn selection_one_cell_step_halves_the_radius() {
        let mut r = rig(30, 2);
        r.selection_radius(9.0);
        for scale in [1.0, 2.0] {
            let m = r.b.metrics(&mut r.fs, scale);
            let s = r.select(&[lin((0, 1), (1, 28))], false, scale);
            assert_eq!(cells_of(&s, &m), vec![(0, 1, 30), (1, 0, 29)]);
            let p = clamp3(9.0 * scale, m.cell_w as f32 / 2.0, m.cell_h as f32 / 2.0);
            assert_eq!(p, m.cell_w as f32 / 2.0, "the step is the limit");
            let end = clamp3(9.0 * scale, s[0].rect[2] / 2.0, m.cell_h as f32 / 2.0);
            assert_eq!(
                radii(&s),
                vec![[end, end, p, -p], [p, -p, end, end]],
                "scale {scale}"
            );
        }
    }

    #[test]
    fn selection_rows_meeting_at_a_corner_are_separate_pieces() {
        let mut r = rig(10, 2);
        // row 0 is [5, 10), row 1 is [0, 5)
        let s = r.select(&[lin((0, 5), (1, 4))], false, 2.0);
        assert_eq!(radii(&s), vec![[8.0; 4], [8.0; 4]], "{s:?}");
    }

    #[test]
    fn selection_block_is_one_box() {
        let mut r = rig(10, 4);
        let s = r.select(&[range((0, 2), (2, 6), SelectionKind::Block)], false, 2.0);
        let p = 8.0;
        assert_eq!(
            radii(&s),
            vec![[p, p, 0.0, 0.0], [0.0; 4], [0.0, 0.0, p, p]]
        );
    }

    #[test]
    fn selection_cut_by_the_viewport_stays_square() {
        let mut r = rig(10, 3);
        let p = 8.0;
        let at = |above: bool, below: bool| SelectionRange {
            continues_above: above,
            continues_below: below,
            ..lin((0, 0), (2, 9))
        };
        let both = r.select(&[at(true, true)], false, 2.0);
        assert_eq!(radii(&both), vec![[0.0; 4]; 3]);
        let above = r.select(&[at(true, false)], false, 2.0);
        assert_eq!(radii(&above), vec![[0.0; 4], [0.0; 4], [0.0, 0.0, p, p]]);
        let below = r.select(&[at(false, true)], false, 2.0);
        assert_eq!(radii(&below), vec![[p, p, 0.0, 0.0], [0.0; 4], [0.0; 4]]);
        // only a span on the first or last grid row is cut: one inside the grid ends normally
        let inside = SelectionRange {
            continues_above: true,
            continues_below: true,
            ..lin((1, 2), (1, 5))
        };
        assert_eq!(radii(&r.select(&[inside], false, 2.0)), vec![[p; 4]]);
        // the cut also leaves a step's own corners alone
        let stepped = SelectionRange {
            continues_above: true,
            continues_below: true,
            ..lin((0, 4), (1, 6))
        };
        let s = r.select(&[stepped], false, 2.0);
        assert_eq!(radii(&s)[0][..2], [0.0, 0.0]);
        assert!(radii(&s)[0][3] < 0.0, "{s:?}");
    }

    #[test]
    fn selection_radius_zero_is_the_square_rects() {
        let mut r = rig(10, 5);
        r.selection_radius(0.0);
        let sel = [
            lin((0, 8), (2, 3)),
            range((4, 7), (2, 5), SelectionKind::Block),
        ];
        let s = r.select(&sel, false, 2.0);
        let m = r.b.metrics(&mut r.fs, 2.0);
        let layout = GridLayout::new((0.0, 0.0), m);
        let want: Vec<[f32; 4]> = sel
            .iter()
            .flat_map(|range| {
                (0..5).filter_map(|row| {
                    let c = range.cols_in_row(row, 10)?;
                    Some(layout.cell_rect_px(row, c.start, c.len()).map(|v| v as f32))
                })
            })
            .collect();
        assert_eq!(s.iter().map(|i| i.rect).collect::<Vec<_>>(), want);
        assert_eq!(radii(&s), vec![[0.0; 4]; want.len()]);
        assert!(
            s.iter()
                .all(|i| i.color == premul([0x76, 0x7D, 0x85, 0x33]))
        );
    }

    #[test]
    fn selection_hug_stops_at_the_end_of_each_rows_text() {
        let mut r = rig(12, 5);
        let m = r.b.metrics(&mut r.fs, 2.0);
        r.text(0, 0, "hello");
        // row 1 is blank
        r.text(2, 0, "ab");
        // a wide character last: its spacer is part of it
        let mut wide = Cell::default();
        wide.set_text("\u{1F3A8}");
        wide.width = 2;
        r.grid.set(3, 3, wide);
        let mut spacer = Cell::default();
        spacer.width = 0;
        r.grid.set(3, 4, spacer);
        // a written space counts; a painted background without text does not
        r.text(4, 0, "x ");
        set_bg(&mut r, 4, 6, bg(1, 2, 3));
        let all = lin((0, 0), (4, 11));

        let hug = r.select(&[all], true, 2.0);
        assert_eq!(
            cells_of(&hug, &m),
            vec![(0, 0, 5), (2, 0, 2), (3, 0, 5), (4, 0, 2)]
        );
        // the blank row splits the shape: row 0 stands alone, rows 2-4 join
        assert_eq!(radii(&hug)[0], [8.0; 4]);
        assert_eq!(radii(&hug)[1][..2], [8.0, 8.0]);
        assert!(radii(&hug)[1][2] < 0.0, "row 3 is wider: a fillet {hug:?}");

        // hug off: exactly the selected columns of every row
        let plain = r.select(&[all], false, 2.0);
        assert_eq!(
            cells_of(&plain, &m),
            (0..5).map(|row| (row, 0, 12)).collect::<Vec<_>>()
        );

        // a start past the text drops the row; the next row still starts its own piece
        let s = r.select(&[lin((0, 7), (2, 11))], true, 2.0);
        assert_eq!(cells_of(&s, &m), vec![(2, 0, 2)]);
        assert_eq!(radii(&s), vec![[8.0; 4]]);

        // Alt column selection hugs too
        let block = range((0, 1), (4, 8), SelectionKind::Block);
        let s = r.select(&[block], true, 2.0);
        assert_eq!(
            cells_of(&s, &m),
            vec![(0, 1, 5), (2, 1, 2), (3, 1, 5), (4, 1, 2)]
        );
        let s = r.select(&[block], false, 2.0);
        assert_eq!(
            cells_of(&s, &m),
            (0..5).map(|row| (row, 1, 9)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn selection_hug_over_trailing_blanks_draws_nothing() {
        let mut r = rig(12, 2);
        r.text(0, 0, "ab");
        assert!(r.select(&[lin((0, 5), (1, 11))], true, 2.0).is_empty());
        assert_eq!(r.select(&[lin((0, 5), (1, 11))], false, 2.0).len(), 2);
    }

    #[test]
    fn selection_ranges_are_shaped_on_their_own() {
        let mut r = rig(10, 2);
        let s = r.select(&[lin((0, 0), (0, 4)), lin((1, 0), (1, 4))], false, 2.0);
        assert_eq!(radii(&s), vec![[8.0; 4]; 2]);
    }

    #[test]
    fn link_hover_underlines_the_hovered_run() {
        let mut r = rig(6, 1);
        for c in 1..4 {
            let mut cell = Cell::default();
            cell.link = 7;
            r.grid.set(0, c, cell);
        }
        let mut v = view(&[]);
        v.hover_link = 7;
        r.update_with(&v, 2.0);
        let l = &r.b.overlay().link;
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].rect, [16.0, 30.0, 48.0, 4.0]);
    }

    #[test]
    fn dirty_tracking() {
        let mut r = rig(4, 3);
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "first update");
        r.update();
        assert!(r.b.take_queued().is_empty(), "nothing dirty");
        let mut c = Cell::default();
        c.set_char('x');
        r.grid.set(1, 0, c);
        r.update();
        assert_eq!(r.b.take_queued(), vec![1], "one dirty row");
        r.grid.resize(5, 3);
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "resize");
        r.update();
        assert!(r.b.take_queued().is_empty());
        r.core.reset_grow(Page::Mask);
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "atlas generation bump");
        r.update_with(&view(&[]), 1.0);
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "scale change");
        r.b.set_theme(TermTheme::lunegit_one_dark());
        r.update_with(&view(&[]), 1.0);
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "theme change");
    }

    fn put(r: &mut Rig, row: usize, col: usize, ch: char) {
        let mut c = Cell::default();
        c.set_char(ch);
        assert!(r.grid.set(row, col, c));
    }

    fn rasters(r: &mut Rig) -> usize {
        r.core.take_staged(Page::Mask).len() + r.core.take_staged(Page::Color).len()
    }

    #[test]
    fn a_font_glyph_is_keyed_by_the_params_of_its_own_size() {
        let mut r = rig(3, 1);
        put(&mut r, 0, 0, 'W');
        r.text = TextRendering::SMOOTH;
        r.update();
        let keys = r.core.font_keys();
        assert_eq!(keys.len(), 1, "{keys:?}");
        let (k, p) = keys[0];
        let ppem = f32::from_bits(k.font_size_bits);
        assert_eq!(ppem, 26.0, "13 px at 2x");
        assert_eq!(p, TextRendering::SMOOTH.glyph_params(ppem));
        assert!(!p.hinting() && p.dilation()[0] > 0.0, "{p:?}");
        assert!(
            k.flags.is_empty(),
            "the rasterizer adds its own flags, not the key"
        );
    }

    #[test]
    fn the_same_glyph_under_off_and_smooth_is_two_entries_and_two_rasters() {
        let mut r = rig(3, 1);
        put(&mut r, 0, 0, 'W');
        r.update();
        assert_eq!(rasters(&mut r), 1);
        r.text = TextRendering::SMOOTH;
        r.update();
        assert_eq!(rasters(&mut r), 1, "the same glyph again, once");
        let keys = r.core.font_keys();
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert_eq!(keys[0].0, keys[1].0, "one CacheKey");
        assert_ne!(keys[0].1, keys[1].1, "two params");
        assert!(keys.iter().any(|(_, p)| *p == GlyphParams::OFF));
    }

    #[test]
    fn a_text_change_rebuilds_every_row_and_going_back_rasterizes_nothing() {
        let mut r = rig(4, 3);
        put(&mut r, 1, 1, 'W');
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "first");
        rasters(&mut r);
        r.update();
        assert!(r.b.take_queued().is_empty(), "same setting: nothing");
        r.text = TextRendering::SMOOTH;
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "OFF to SMOOTH");
        assert_eq!(rasters(&mut r), 1);
        r.text = TextRendering::OFF;
        r.update();
        assert_eq!(r.b.take_queued(), vec![0, 1, 2], "SMOOTH to OFF");
        assert_eq!(
            rasters(&mut r),
            0,
            "a setting already seen reuses its entries"
        );
        // a smoothing-off value that carries other fields is the same setting
        r.text = TextRendering {
            hinting: false,
            ..TextRendering::OFF
        };
        r.update();
        assert!(
            r.b.take_queued().is_empty(),
            "effective() equal: no rebuild"
        );
    }

    #[test]
    fn scale_alpha_rounds_to_the_nearest_step_and_255_changes_nothing() {
        for v in 0..=255u8 {
            assert_eq!(scale_alpha(v, 255), v);
            assert_eq!(scale_alpha(255, v), v);
            assert_eq!(scale_alpha(v, 0), 0);
        }
        // 128 * 166 / 255 = 83.3, 200 * 166 / 255 = 130.2, 5 * 166 / 255 = 3.3
        assert_eq!(scale_alpha(128, 166), 83);
        assert_eq!(scale_alpha(200, 166), 130);
        assert_eq!(scale_alpha(5, 166), 3);
        // 2 * 166 / 255 = 1.3, 3 * 166 / 255 = 1.95
        assert_eq!(scale_alpha(2, 166), 1);
        assert_eq!(scale_alpha(3, 166), 2);
    }

    #[test]
    fn background_alpha_changes_only_the_background_rects() {
        let mut r = rig(10, 2);
        let mut at = |row: usize, col: usize, text: &str, edit: fn(&mut Cell)| {
            let mut c = Cell::default();
            c.set_text(text);
            edit(&mut c);
            assert!(r.grid.set(row, col, c));
        };
        // row 0: palette, a default cell, RGB, inverse of the default and of a palette colour,
        // then a procedural glyph and a colour glyph on backgrounds
        at(0, 0, "a", |c| c.bg = Color::Palette(4));
        at(0, 1, "b", |_| {});
        at(0, 2, "c", |c| c.bg = Color::Rgb(0x26, 0x26, 0x26));
        at(0, 3, "d", |c| c.attrs = Attrs::INVERSE);
        at(0, 4, "e", |c| {
            c.fg = Color::Palette(2);
            c.attrs = Attrs::INVERSE;
        });
        at(0, 5, "\u{2580}", |c| c.bg = Color::Palette(1));
        at(0, 6, "\u{1F3A8}", |c| {
            c.width = 2;
            c.bg = Color::Palette(5);
        });
        at(0, 7, "", |c| {
            c.width = 0;
            c.bg = Color::Palette(5);
        });
        // row 1: one run holding an underlined and a linked cell
        at(1, 0, "u", |c| {
            c.bg = Color::Palette(3);
            c.underline = UnderlineStyle::Single;
        });
        at(1, 1, "l", |c| {
            c.bg = Color::Palette(3);
            c.link = 7;
        });
        // between the floor and solid
        at(1, 3, "m", |c| c.bg = Color::Rgb(0x90, 0x10, 0x11));

        let t = TermTheme::lunegit_one_dark();
        // per row: (first column, cells, source colour, alpha at floor 166) of every background
        // run. #262626 stays at the floor, #901011 lies between, the rest are solid.
        let runs: [Vec<(usize, usize, Rgba, u8)>; 2] = [
            vec![
                (0, 1, t.palette[4], 255),
                (2, 1, [0x26, 0x26, 0x26, 0xFF], 166),
                (3, 1, t.foreground, 255),
                (4, 1, t.palette[2], 255),
                (5, 1, t.palette[1], 255),
                (6, 2, t.palette[5], 255),
            ],
            vec![
                (0, 2, t.palette[3], 255),
                (3, 1, [0x90, 0x10, 0x11, 0xFF], 204),
            ],
        ];
        let layout = GridLayout::new((0.0, 0.0), r.b.metrics(&mut r.fs, 2.0));
        let rects = |row: usize, glassy: bool| -> Vec<RectInst> {
            runs[row]
                .iter()
                .map(|&(col, n, c, a)| {
                    let [x, y, w, h] = layout.cell_rect_px(row, col, n);
                    let c = if glassy { [c[0], c[1], c[2], a] } else { c };
                    rect(x, y, w, h, premul(c))
                })
                .collect()
        };

        let sel = [lin((0, 0), (1, 3))];
        let mut v = view(&sel);
        v.cursor.visible = true;
        v.hover_link = 7;
        r.update_with(&v, 2.0);
        let solid = r.b.rows().to_vec();
        let overlay = r.b.overlay().clone();
        // every list holds something, so the comparisons below are not vacuous
        assert!(solid.iter().all(|row| !row.mask.is_empty()));
        assert!(!solid[0].color.is_empty() && !solid[1].decos.is_empty());
        assert!(!overlay.cursor.is_empty() && !overlay.selection.is_empty());
        assert!(!overlay.link.is_empty());
        // 255: byte for byte the source colours, unscaled
        for (row, inst) in solid.iter().enumerate() {
            assert_eq!(
                bytemuck::cast_slice::<RectInst, u8>(&inst.bgs),
                bytemuck::cast_slice::<RectInst, u8>(&rects(row, false)),
                "row {row}"
            );
        }

        v.bg_alpha = 166;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.rows().len(), 2);
        for (row, (now, was)) in r.b.rows().iter().zip(&solid).enumerate() {
            assert_eq!(now.bgs, rects(row, true), "row {row}");
            assert_eq!(now.mask, was.mask, "row {row}");
            assert_eq!(now.color, was.color, "row {row}");
            assert_eq!(now.decos, was.decos, "row {row}");
        }
        assert_eq!(r.b.overlay(), &overlay);

        v.bg_alpha = 255;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.rows(), solid);
    }

    #[test]
    fn a_background_alpha_change_rebuilds_every_row() {
        let mut r = rig(4, 3);
        set_bg(&mut r, 1, 1, bg(1, 2, 3));
        let mut v = view(&[]);
        r.update_with(&v, 2.0);
        assert_eq!(r.b.row_counts(), (3, 3, true), "first update: every row");
        r.b.take_queued();

        v.bg_alpha = 166;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.row_counts(), (6, 3, true), "255 to 166: every row");
        assert_eq!(r.b.take_queued(), vec![0, 1, 2]);
        r.update_with(&v, 2.0);
        assert_eq!(r.b.row_counts(), (6, 0, false), "the same value: nothing");
        assert!(r.b.take_queued().is_empty());
        set_bg(&mut r, 2, 0, bg(4, 5, 6));
        r.update_with(&v, 2.0);
        assert_eq!(
            r.b.row_counts(),
            (7, 1, false),
            "the same value: dirty rows"
        );
        assert_eq!(r.b.rows()[2].bgs[0].color, premul([4, 5, 6, 166]));

        v.bg_alpha = 255;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.row_counts(), (10, 3, true), "back to solid: every row");
        assert_eq!(r.b.rows()[1].bgs[0].color, premul([1, 2, 3, 255]));
    }

    #[test]
    fn fill_glyphs_on_the_glass_take_their_colour_s_alpha() {
        const BLUE: Color = Color::Rgb(0x61, 0xAF, 0xEF);
        const SLATE: Color = Color::Rgb(0x3E, 0x44, 0x52);
        const DARK: Color = Color::Rgb(0x26, 0x26, 0x26);
        // (text, fg, bg, dim, source fg colour, alpha at floor 128, alpha when solid)
        let blue = [0x61, 0xAF, 0xEF];
        let slate = [0x3E, 0x44, 0x52];
        let dark = [0x26, 0x26, 0x26];
        let unpainted = Color::Default;
        let cases = [
            ("\u{E0B0}", BLUE, unpainted, false, blue, 255, 255),
            ("\u{E0B0}", SLATE, unpainted, false, slate, 128, 255),
            // a half block on a floor cell, then on a solid one
            ("\u{2580}", DARK, DARK, false, dark, 128, 255),
            ("\u{2580}", DARK, BLUE, false, dark, 255, 255),
            // a thin separator, a shade, a box line and a letter stay as they are
            ("\u{E0B1}", SLATE, unpainted, false, slate, 255, 255),
            ("\u{2591}", SLATE, unpainted, false, slate, 255, 255),
            ("\u{2500}", SLATE, unpainted, false, slate, 255, 255),
            ("a", SLATE, unpainted, false, slate, 255, 255),
            // dim keeps its factor times the curve: 128 * 128 / 255 = 64.25, and 128 * 1
            ("\u{E0B0}", SLATE, unpainted, true, slate, 64, 128),
            ("\u{E0B0}", BLUE, unpainted, true, blue, 128, 128),
        ];
        let mut r = rig(cases.len(), 1);
        for (col, &(text, fg, bg, dim, ..)) in cases.iter().enumerate() {
            let mut c = Cell::default();
            c.set_text(text);
            c.fg = fg;
            c.bg = bg;
            if dim {
                c.attrs = Attrs::DIM;
            }
            assert!(r.grid.set(0, col, c));
        }
        let mut v = view(&[]);
        for floor in [128u8, 255, 128] {
            v.bg_alpha = floor;
            r.update_with(&v, 2.0);
            let mask = &r.b.rows()[0].mask;
            assert_eq!(mask.len(), cases.len(), "one mask glyph per cell");
            for (col, (inst, case)) in mask.iter().zip(&cases).enumerate() {
                let (.., [red, green, blue], glassy, solid) = *case;
                let a = if floor == 255 { solid } else { glassy };
                assert_eq!(
                    inst.color,
                    premul([red, green, blue, a]),
                    "floor {floor}, col {col}"
                );
            }
        }
    }

    #[test]
    fn the_glass_reference_is_the_theme_background() {
        let mut r = rig(1, 1);
        set_bg(&mut r, 0, 0, bg(0xF0, 0xF0, 0xF0));
        let mut v = view(&[]);
        v.bg_alpha = 128;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.rows()[0].bgs[0].color, premul([0xF0, 0xF0, 0xF0, 255]));
        let mut theme = TermTheme::lunegit_one_dark();
        theme.background = [0xFF, 0xFF, 0xFF, 0xFF];
        r.b.set_theme(theme);
        r.update_with(&v, 2.0);
        assert_eq!(r.b.rows()[0].bgs[0].color, premul([0xF0, 0xF0, 0xF0, 128]));
    }

    #[test]
    fn the_counters_count_rows_built_and_rasterizer_calls() {
        let mut r = rig(4, 3);
        put(&mut r, 0, 0, 'W');
        put(&mut r, 1, 0, '\u{2500}');
        r.update();
        assert_eq!(r.b.row_counts(), (3, 3, true), "first update: every row");
        assert_eq!(r.core.rasters(), (1, 1), "one font glyph, one procedural");
        r.update();
        assert_eq!(r.b.row_counts(), (3, 0, false), "nothing dirty");
        put(&mut r, 2, 1, 'W');
        r.update();
        assert_eq!(r.b.row_counts(), (4, 1, false), "one dirty row");
        assert_eq!(r.core.rasters(), (1, 1), "a glyph already in the atlas");
        r.text = TextRendering::SMOOTH;
        r.update();
        assert_eq!(r.b.row_counts(), (7, 3, true), "a new key: every row");
        assert_eq!(
            r.core.rasters(),
            (2, 1),
            "the font glyph again under SMOOTH only"
        );
    }

    #[test]
    fn a_procedural_glyph_is_rasterized_once_whatever_the_setting() {
        let mut r = rig(3, 1);
        put(&mut r, 0, 0, '\u{2500}');
        r.update();
        assert_eq!(rasters(&mut r), 1);
        r.text = TextRendering::SMOOTH;
        r.update();
        assert_eq!(rasters(&mut r), 0, "no second image");
        assert!(r.core.font_keys().is_empty());
        assert_eq!(r.core.len(Page::Mask), 1);
        assert_eq!(r.b.rows()[0].mask.len(), 1, "still drawn");
    }

    #[test]
    fn blink_rows_rebuild_when_the_phase_flips() {
        let mut r = rig(3, 3);
        let mut c = Cell::default();
        c.set_char('b');
        c.attrs.insert(Attrs::BLINK);
        r.grid.set(1, 1, c);
        r.update();
        r.b.take_queued();
        let glyphs_on = r.b.rows()[1].mask.len();
        assert_eq!(glyphs_on, 1);
        let mut v = view(&[]);
        v.blink_on = false;
        r.update_with(&v, 2.0);
        assert_eq!(r.b.take_queued(), vec![1]);
        assert_eq!(r.b.rows()[1].mask.len(), 0, "hidden in the off phase");
    }

    #[test]
    fn combining_mark_flood_is_bounded() {
        let mut r = rig(2, 1);
        let mut c = Cell::default();
        c.set_text(&format!("a{}", "\u{301}".repeat(200)));
        r.grid.set(0, 0, c);
        r.update();
        let row = &r.b.rows()[0];
        // (the shaped cluster is hundreds of glyphs wide and is scaled to its slot, so most of
        // them rasterize to nothing; the point is the bound)
        assert!(row.mask.len() + row.color.len() <= MAX_GLYPHS_PER_CELL);
        // a modest stack still draws
        let mut c = Cell::default();
        c.set_text("a\u{301}\u{301}");
        r.grid.set(0, 1, c);
        r.update();
        assert!(!r.b.rows()[0].mask.is_empty());
    }

    #[test]
    fn glyph_lands_in_its_cell_and_row() {
        let mut r = rig(3, 2);
        let mut c = Cell::default();
        c.set_char('W');
        r.grid.set(1, 1, c);
        r.update();
        let g = r.b.rows()[1].mask[0];
        assert_eq!(g.clip, [16.0, 34.0, 48.0, 68.0], "slot + spill cell, row");
        assert!(
            g.rect[0] >= 16.0 && g.rect[0] + g.rect[2] <= 32.0 + 1.0,
            "{g:?}"
        );
        assert!(r.b.rows()[0].mask.is_empty());
    }

    #[test]
    fn single_box_char_is_one_cell_sized_mask_instance() {
        let mut r = rig(4, 2);
        let mut c = Cell::default();
        c.set_char('─');
        r.grid.set(1, 2, c);
        r.update();
        let row = &r.b.rows()[1];
        assert_eq!(row.mask.len(), 1, "{row:?}");
        assert!(row.color.is_empty());
        let g = row.mask[0];
        // cell (row 1, col 2) at 2x: x = 2*16, y = 1*34, 16 x 34
        assert_eq!(g.rect, [32.0, 34.0, 16.0, 34.0]);
        assert_eq!(g.clip, [32.0, 34.0, 48.0, 68.0]);
        assert_eq!((g.uv[2], g.uv[3]), (16.0, 34.0));
        assert!(r.b.rows()[0].mask.is_empty());

        // bold does not change a procedural glyph
        let mut bold = Cell::default();
        bold.set_char('─');
        bold.attrs.insert(Attrs::BOLD);
        r.grid.set(1, 3, bold);
        r.update();
        let row = &r.b.rows()[1];
        assert_eq!(row.mask.len(), 2);
        assert_eq!(row.mask[1].uv, row.mask[0].uv);
        assert_eq!(row.mask[1].rect, [48.0, 34.0, 16.0, 34.0]);
    }

    #[test]
    fn box_char_with_a_combining_mark_takes_the_font_path() {
        let mut r = rig(3, 1);
        let mut c = Cell::default();
        c.set_char('─');
        r.grid.set(0, 0, c);
        let mut c = Cell::default();
        c.set_text("─\u{301}");
        r.grid.set(0, 1, c);
        r.update();
        let row = &r.b.rows()[0];
        let plain = row.mask[0];
        assert_eq!(plain.rect[2..], [16.0, 34.0]);
        assert!(
            row.mask.len() >= 2,
            "the mark cell draws through the font: {row:?}"
        );
        // whatever the font path produced, it is not the cell-sized procedural image
        assert!(row.mask.iter().skip(1).all(|g| g.uv != plain.uv), "{row:?}");
    }

    #[test]
    fn wide_cell_box_char_draws_one_cell_at_the_leading_column() {
        let mut r = rig(4, 1);
        let mut c = Cell::default();
        c.set_char('█');
        c.width = 2;
        r.grid.set(0, 1, c);
        r.update();
        let row = &r.b.rows()[0];
        assert_eq!(row.mask.len(), 1);
        assert_eq!(row.mask[0].rect, [16.0, 0.0, 16.0, 34.0]);
        assert_eq!(row.mask[0].clip, [16.0, 0.0, 32.0, 34.0]);
    }

    fn put_text(r: &mut Rig, row: usize, col: usize, text: &str) {
        let mut c = Cell::default();
        c.set_text(text);
        assert!(r.grid.set(row, col, c));
    }

    #[test]
    fn mark_stack_is_fitted_on_the_base_glyph() {
        // row 0: plain "a"; row 1: "a" with four marks; non-blank neighbours, so no spill cell
        let mut r = rig(3, 2);
        for row in 0..2 {
            put_text(&mut r, row, 0, "x");
            put_text(&mut r, row, 2, "x");
        }
        // (the font composes a + U+0301 into its "a acute" glyph, so the base is U+00E1)
        put_text(&mut r, 0, 1, "\u{e1}");
        put_text(&mut r, 1, 1, "a\u{301}\u{303}\u{309}\u{323}");
        r.update();
        let plain = r.b.rows()[0].mask[1];
        let stack = &r.b.rows()[1].mask;
        // the first instance is the base: same size and place as the plain letter (no ScaleToFit)
        assert_eq!(stack[1].uv[2..], plain.uv[2..], "{stack:?}");
        assert_eq!(
            stack[1].rect[1] - 34.0,
            plain.rect[1],
            "same height on its row"
        );
        assert_eq!(stack[1].rect[2..], plain.rect[2..]);
        assert_eq!(stack[1].rect[0], plain.rect[0]);
        // every glyph of the cell starts within a cell of its slot
        let cell_x = 16.0;
        for g in &stack[1..stack.len() - 1] {
            assert!(
                g.rect[0] >= cell_x - 16.0 && g.rect[0] <= cell_x + 16.0,
                "{g:?}"
            );
        }
        assert!(stack.len() >= 4, "marks are drawn: {stack:?}");
    }

    #[test]
    fn mark_flood_keeps_the_base_at_full_size_and_is_bounded() {
        let mut r = rig(3, 2);
        put_text(&mut r, 0, 1, "\u{e1}");
        put_text(&mut r, 1, 1, &format!("a{}", "\u{301}".repeat(200)));
        r.update();
        let plain = r.b.rows()[0].mask[0];
        let flood = &r.b.rows()[1].mask;
        assert!(flood.len() <= MAX_GLYPHS_PER_CELL, "{}", flood.len());
        // the base is the plain letter, one row lower (row 1: y and clip move by one cell height)
        assert_eq!(flood[0].uv[2..], plain.uv[2..]);
        assert_eq!(flood[0].rect[2..], plain.rect[2..]);
        assert_eq!(flood[0].rect[0], plain.rect[0]);
        assert_eq!(flood[0].rect[1] - 34.0, plain.rect[1]);
    }

    #[test]
    fn bad_scale_draws_nothing() {
        let mut r = rig(3, 2);
        for s in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            r.update_with(&view(&[]), s);
            assert!(r.b.is_skipped());
            assert!(r.b.rows().is_empty());
            assert!(r.b.take_queued().is_empty());
        }
        r.update();
        assert!(!r.b.is_skipped());
        assert_eq!(r.b.take_queued(), vec![0, 1]);
    }

    #[test]
    fn empty_grid_is_fine() {
        let mut r = rig(0, 0);
        let sel = [SelectionRange {
            start: (0, 0),
            end: (3, 3),
            kind: SelectionKind::Block,
            continues_above: false,
            continues_below: false,
        }];
        let mut v = view(&sel);
        v.cursor.visible = true;
        v.hover_link = 1;
        r.update_with(&v, 2.0);
        assert!(r.b.rows().is_empty() && r.b.overlay().is_empty());
    }

    #[test]
    fn atlas_full_resets_once_and_rebuilds_everything() {
        let mut r = rig(8, 4);
        // a page too small for the grid's glyphs
        r.core = AtlasCore::new(16, 64);
        for row in 0..4 {
            for col in 0..8 {
                let mut c = Cell::default();
                c.set_char(char::from(b'A' + (row * 8 + col) as u8));
                r.grid.set(row, col, c);
            }
        }
        r.update();
        // reset happened, every row was rebuilt after it, nothing panicked
        assert!(r.core.epoch() >= 1);
        assert_eq!(r.b.take_queued(), vec![0, 1, 2, 3]);
        for _ in 0..8 {
            r.update();
        }
    }
}

#[cfg(test)]
mod lig_tests {
    //! Ligatures (plan rznmono-1000 step 2): runs, substitution and clip, on the RznMono 1.000
    //! subsets.
    use super::*;
    use crate::model::Color;
    use cosmic_text::fontdb;
    use std::sync::Arc;

    const FACES: [&[u8]; 4] = [
        include_bytes!("../tests/fonts/RznMono-Regular.subset.ttf"),
        include_bytes!("../tests/fonts/RznMono-Bold.subset.ttf"),
        include_bytes!("../tests/fonts/RznMono-Italic.subset.ttf"),
        include_bytes!("../tests/fonts/RznMono-BoldItalic.subset.ttf"),
    ];
    const SYMBOLS: &[u8] = include_bytes!("../tests/fonts/NotoSansSymbols2.subset.ttf");
    const TWEMOJI: &[u8] = include_bytes!("../tests/fonts/TwemojiLunegit.subset.ttf");

    /// The 128 sequences, `FAMILIES` of `rznmono/ligatures.py` in the RznSans repository at tag
    /// `rznmono-v1.000`, family strings as written.
    const FAMILIES: [(&str, &str); 10] = [
        (
            "arrows",
            "-< -> <- => >- --> -<< ->> <-- <-< <-> <<- <=< <== <=> =<< ==> =>> >-> >=> >>- >>= <==>",
        ),
        ("bars", "!= /= <= == >= !== /== =!= =/= ==="),
        (
            "pipes",
            "-| <| |- |> || <-| <=| <|> <|| _|_ |-> |=> ||- ||= ||> ||| <||| |||>",
        ),
        ("tilde", "-~ <~ ~- ~> ~@ ~~ <~> <~~ ~~>"),
        (
            "repeats",
            "!! ## %% && ** ++ -- .. ;; << >> ?? __ !!. ### *** +++ --- ... ..< ..= <<< >>> ####",
        ),
        ("colons", "#: :: := ?: ::: ::= =:="),
        ("comments", "#! #= #? #_ */ /* // /// //= <!--"),
        ("tags", "$> *> +> /> <$ <* <+ </ <> <$> <*> <+> </>"),
        ("brackets", "#( #[ #{ [| ]# {| |] |} #_("),
        ("misc", ".= .? ?. ?= ^="),
    ];

    /// The ASCII punctuation RznMono's `calt` rules look at.
    const PUNCT: &str = "!#$%&(*+-./:;<=>?@[]^_{|}~";

    struct Rig {
        b: Builder,
        fs: FontSystem,
        core: AtlasCore,
        theme: TermTheme,
    }

    fn rig(ligatures: bool) -> Rig {
        let mut db = fontdb::Database::new();
        let mut family = String::new();
        for face in FACES {
            let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(face)));
            family = db.face(ids[0]).expect("face").families[0].0.clone();
        }
        db.load_font_source(fontdb::Source::Binary(Arc::new(SYMBOLS)));
        db.load_font_source(fontdb::Source::Binary(Arc::new(TWEMOJI)));
        let fonts = TermFonts {
            family,
            size: 13.0,
            line_height: 17.0,
            emoji_family: None,
            icon_family: None,
            ligatures,
        };
        Rig {
            b: Builder::new(fonts, TermTheme::lunegit_one_dark()),
            fs: FontSystem::new_with_locale_and_db("en-US".to_owned(), db),
            core: AtlasCore::new(1024, 8192),
            theme: TermTheme::lunegit_one_dark(),
        }
    }

    fn cells(text: &str, attrs: Attrs) -> Vec<Cell> {
        text.chars()
            .map(|ch| {
                let mut c = Cell::default();
                c.set_char(ch);
                c.attrs = attrs;
                c
            })
            .collect()
    }

    impl Rig {
        fn subs(&mut self, row: &[Cell]) -> Option<Vec<LigSub>> {
            let m = self.b.metrics(&mut self.fs, 2.0);
            let ctx = RowCtx {
                theme: &self.theme,
                fonts: &self.b.fonts,
                text: TextRendering::OFF,
                m,
                layout: GridLayout::new((0.0, 0.0), m),
                blink_on: true,
                bg_alpha: 255,
                cols: row.len(),
            };
            ligature_subs(&ctx, &mut self.b.shaper, &mut self.fs, row)
        }

        /// The glyph each cell draws on its own (0 for a blank cell).
        fn own(&mut self, row: &[Cell]) -> Vec<u16> {
            let fonts = self.b.fonts.clone();
            row.iter()
                .map(|c| {
                    let (b, i) = (
                        c.attrs.contains(Attrs::BOLD),
                        c.attrs.contains(Attrs::ITALIC),
                    );
                    let s = self.b.shaper.shape(&mut self.fs, &fonts, c.text(), b, i);
                    s.glyphs.first().map_or(0, |g| g.glyph_id)
                })
                .collect()
        }

        /// The glyph each cell draws with the row's substitutions.
        fn drawn(&mut self, row: &[Cell]) -> Vec<u16> {
            let own = self.own(row);
            match self.subs(row) {
                None => own,
                Some(s) => own
                    .iter()
                    .zip(&s)
                    .map(|(&o, s)| s.map_or(o, |(g, _)| g))
                    .collect(),
            }
        }

        /// Instances of a one-row grid holding `row`.
        fn build(&mut self, row: &[Cell]) -> RowInstances {
            let mut grid = Grid::new(row.len(), 1);
            for (c, cell) in row.iter().enumerate() {
                grid.set(0, c, cell.clone());
            }
            let v = ViewState {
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
            };
            self.b.update(
                &mut self.core,
                &mut self.fs,
                &mut grid,
                &v,
                (0.0, 0.0),
                2.0,
                TextRendering::OFF,
            );
            self.b.rows()[0].clone()
        }
    }

    /// Which cells of `text` (one cell per char) are substituted.
    fn changed(r: &mut Rig, text: &str, attrs: Attrs) -> Vec<bool> {
        let row = cells(text, attrs);
        let n = row.len();
        r.subs(&row)
            .map_or(vec![false; n], |s| s.iter().map(Option::is_some).collect())
    }

    /// The spacer glyph: the first glyph of a ligated `->`.
    fn spacer(r: &mut Rig, attrs: Attrs) -> u16 {
        let s = r.subs(&cells("->", attrs)).expect("-> ligates");
        s[0].expect("spacer").0
    }

    #[test]
    fn every_sequence_ligates_in_regular_and_bold() {
        let mut r = rig(true);
        let mut count = 0;
        for attrs in [Attrs::NONE, Attrs::BOLD] {
            let lig = spacer(&mut r, attrs);
            for (family, seqs) in FAMILIES {
                for seq in seqs.split(' ') {
                    let row = cells(seq, attrs);
                    let own = r.own(&row);
                    let subs = r.subs(&row).unwrap_or_else(|| panic!("{family} {seq:?}"));
                    let n = row.len();
                    for (k, s) in subs.iter().enumerate() {
                        let (g, c0) = s.unwrap_or_else(|| panic!("{seq:?} cell {k}"));
                        assert_eq!(c0, 0, "{seq:?} cell {k}: one span from the first cell");
                        if k + 1 < n {
                            assert_eq!(g, lig, "{seq:?} cell {k} is the spacer");
                        } else {
                            assert!(g != own[k] && g != lig, "{seq:?}: last cell {g}");
                        }
                    }
                    count += 1;
                }
            }
        }
        assert_eq!(count, 2 * 128);
    }

    #[test]
    fn boundary_sequences() {
        let mut r = rig(true);
        for seq in [
            "-->", "->>", "<->", "!==", "=>>", "==>", "<=>", ">=", "||=", "<!--",
        ] {
            assert!(
                changed(&mut r, seq, Attrs::NONE).iter().all(|&c| c),
                "{seq:?} ligates whole"
            );
        }
        for seq in ["<!=", "=>=", "->=", "!=>", "---->", "=====", "->->"] {
            assert!(
                changed(&mut r, seq, Attrs::NONE).iter().all(|&c| !c),
                "{seq:?} draws plain"
            );
        }
        let ch = changed(&mut r, "a->b->c", Attrs::NONE);
        assert_eq!(ch, [false, true, true, false, true, true, false]);
        let subs = r.subs(&cells("a->b->c", Attrs::NONE)).expect("subs");
        assert_eq!(subs[2].map(|s| s.1), Some(1));
        assert_eq!(subs[5].map(|s| s.1), Some(4));
    }

    #[test]
    fn substitution_from_runs_equals_shaping_the_whole_line() {
        let alphabet: Vec<char> = ('a'..='z')
            .chain('A'..='Z')
            .chain('0'..='9')
            .chain(" ".chars())
            .chain(PUNCT.chars())
            .chain(PUNCT.chars())
            .chain(PUNCT.chars())
            .collect();
        let mut r = rig(true);
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut lines, mut ligated) = (0, 0);
        for attrs in [
            Attrs::NONE,
            Attrs::BOLD,
            Attrs::ITALIC,
            Attrs::BOLD | Attrs::ITALIC,
        ] {
            let fonts = r.b.fonts.clone();
            let (b, i) = (attrs.contains(Attrs::BOLD), attrs.contains(Attrs::ITALIC));
            let g = r.b.shaper.shape(&mut r.fs, &fonts, "a", b, i).glyphs[0];
            let font = r.fs.get_font(g.font_id, g.weight).expect("font");
            for _ in 0..150 {
                let len = 1 + (next() % 60) as usize;
                let line: String = (0..len)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect();
                let row = cells(&line, attrs);
                let own = r.own(&row);
                let drawn = r.drawn(&row);
                let whole = crate::text::harf_shape(&font, &line);
                assert_eq!(whole.len(), line.len(), "{line:?}");
                for (k, ch) in line.chars().enumerate() {
                    assert_eq!(whole[k].1 as usize, k, "{line:?}");
                    if ch != ' ' {
                        assert_eq!(
                            u32::from(drawn[k]),
                            whole[k].0,
                            "{attrs:?} {line:?} cell {k}"
                        );
                    }
                    ligated += usize::from(drawn[k] != own[k]);
                }
                lines += 1;
            }
        }
        assert!(lines >= 500);
        assert!(ligated > 100, "the lines hold ligatures: {ligated}");
    }

    #[test]
    fn a_style_or_colour_change_or_a_gap_breaks_the_run() {
        let mut r = rig(true);
        let mut row = cells("->", Attrs::NONE);
        row[0].fg = Color::Palette(1);
        row[1].fg = Color::Palette(2);
        assert!(r.subs(&row).is_none(), "two colours");
        let mut row = cells("->", Attrs::NONE);
        row[1].attrs = Attrs::BOLD;
        assert!(r.subs(&row).is_none(), "one bold");
        let mut row = cells("->", Attrs::NONE);
        row[0].attrs = Attrs::ITALIC;
        assert!(r.subs(&row).is_none(), "one italic");
        assert!(r.subs(&cells("- >", Attrs::NONE)).is_none(), "a space");
        let mut row = cells("->", Attrs::NONE);
        row[1].attrs = Attrs::INVISIBLE;
        assert!(r.subs(&row).is_none(), "hidden");
        // the same colour reached two ways is one run
        let mut row = cells("->", Attrs::NONE);
        row[0].fg = Color::Palette(1);
        row[1].fg = Color::Rgb(0xE0, 0x6C, 0x75);
        let same = resolve(&row[0], &r.theme, true).fg == resolve(&row[1], &r.theme, true).fg;
        assert_eq!(r.subs(&row).is_some(), same);
    }

    #[test]
    fn a_wide_char_an_emoji_or_a_box_char_breaks_the_run() {
        let mut r = rig(true);
        for mid in ["\u{4E2D}", "\u{1F600}", "\u{2500}"] {
            let mut row = cells("-x>", Attrs::NONE);
            row[1].set_text(mid);
            if mid != "\u{2500}" {
                row[1].width = 2;
                let mut sp = Cell::default();
                sp.width = 0;
                row.insert(2, sp);
            }
            assert!(r.subs(&row).is_none(), "{mid:?}");
        }
        // beside the box char the arrow still ligates
        let mut row = cells("x->x", Attrs::NONE);
        row[0].set_text("\u{2500}");
        row[3].set_text("\u{2500}");
        let s = r.subs(&row).expect("-> beside box chars");
        assert!(s[0].is_none() && s[3].is_none() && s[1].is_some() && s[2].is_some());
    }

    #[test]
    fn ligatures_off_builds_what_per_cell_drawing_builds() {
        let line = "a -> != <!-- ||= ==> <=> ### b";
        let mut off = rig(false);
        let row = cells(line, Attrs::NONE);
        assert!(off.subs(&row).is_none());
        let built_off = off.build(&row);
        // with ligatures on, alternating colours split every run: each cell draws on its own
        let mut on = rig(true);
        let mut split = row.clone();
        for (k, c) in split.iter_mut().enumerate() {
            c.fg = Color::Palette(if k % 2 == 0 { 1 } else { 2 });
        }
        assert!(on.subs(&split).is_none());
        let built_split = on.build(&split);
        let geom = |r: &RowInstances| -> Vec<([f32; 4], [f32; 4], [f32; 4])> {
            r.mask.iter().map(|g| (g.rect, g.uv, g.clip)).collect()
        };
        assert_eq!(geom(&built_off), geom(&built_split));
        assert_eq!(built_off.bgs, built_split.bgs);
        assert!(built_off.color.is_empty() && built_split.color.is_empty());
        let glyphs = line.chars().filter(|c| *c != ' ').count();
        assert_eq!(built_off.mask.len(), glyphs);
    }

    #[test]
    fn a_ligated_comment_opener_draws_one_glyph_clipped_from_its_first_cell() {
        let line = "xa<!--bx";
        let mut off = rig(false);
        let row = cells(line, Attrs::NONE);
        let plain = off.build(&row);
        let mut on = rig(true);
        let lig = on.build(&row);
        let subs = on.subs(&row).expect("ligates");
        assert!((2..6).all(|c| subs[c].map(|s| s.1) == Some(2)), "{subs:?}");
        assert!(subs[..2].iter().chain(&subs[6..]).all(Option::is_none));
        // the spacers draw nothing: x, a, the ligature, b, x
        assert_eq!(plain.mask.len(), 8);
        assert_eq!(lig.mask.len(), 5);
        let cw = on.b.metrics(&mut on.fs, 2.0).cell_w as f32;
        let at = |r: &RowInstances, col: usize| -> GlyphInst {
            *r.mask
                .iter()
                .find(|g| g.clip[0] <= col as f32 * cw && g.clip[2] > col as f32 * cw)
                .expect("glyph")
        };
        let liga = lig.mask[2];
        let plain_last = plain.mask[5];
        assert_eq!(liga.clip[0], 2.0 * cw, "clip from the first cell");
        assert_eq!(
            liga.clip[1..],
            plain_last.clip[1..],
            "rest of the clip is place()'s"
        );
        assert!(
            liga.rect[0] < plain_last.rect[0],
            "the ligature's ink starts left"
        );
        assert!(
            liga.rect[0] >= 2.0 * cw - 1.0,
            "and not before its first cell"
        );
        assert_eq!(liga.color, plain_last.color);
        for col in [0usize, 1, 7] {
            assert_eq!(at(&lig, col), at(&plain, col), "neighbour {col}");
        }
        // the plain stub of the last cell is gone
        assert!(lig.mask.iter().all(|g| g.uv != plain_last.uv));
    }

    #[test]
    fn the_run_cache_is_bounded_and_cleared_by_a_font_change() {
        let mut r = rig(true);
        r.subs(&cells("-> != ==>", Attrs::NONE)).expect("subs");
        assert_eq!(r.b.shaper.ligature_runs(), 3);
        let mut fonts = r.b.fonts.clone();
        fonts.ligatures = false;
        r.b.set_fonts(fonts.clone());
        assert_eq!(r.b.shaper.ligature_runs(), 0);
        fonts.ligatures = true;
        r.b.set_fonts(fonts.clone());
        // a ligatures toggle reaching the shaper directly clears it too
        r.subs(&cells("->", Attrs::NONE));
        assert_eq!(r.b.shaper.ligature_runs(), 1);
        let mut off = fonts.clone();
        off.ligatures = false;
        let fid =
            r.b.shaper
                .shape(&mut r.fs, &fonts, "-", false, false)
                .glyphs[0];
        assert!(
            r.b.shaper
                .ligate(&mut r.fs, &off, fid.font_id, fid.weight, "->", false, false)
                .is_none()
        );
        r.b.shaper.shape(&mut r.fs, &off, "-", false, false);
        assert_eq!(r.b.shaper.ligature_runs(), 0);
        let p: Vec<char> = PUNCT.chars().collect();
        for k in 0..crate::text::MAX_CACHED + 10 {
            let s: String = [p[k % 26], p[k / 26 % 26], p[k / 676 % 26]]
                .iter()
                .collect();
            r.b.shaper
                .ligate(&mut r.fs, &fonts, fid.font_id, fid.weight, &s, false, false);
            assert!(r.b.shaper.ligature_runs() <= crate::text::MAX_CACHED);
        }
    }

    #[test]
    fn an_empty_font_db_or_an_unknown_face_draws_plain() {
        let fonts = TermFonts {
            family: "Nothing".to_owned(),
            size: 13.0,
            line_height: 17.0,
            emoji_family: None,
            icon_family: None,
            ligatures: true,
        };
        let mut fs =
            FontSystem::new_with_locale_and_db("en-US".to_owned(), fontdb::Database::new());
        let mut b = Builder::new(fonts.clone(), TermTheme::lunegit_one_dark());
        let mut core = AtlasCore::new(512, 8192);
        let mut grid = Grid::new(4, 1);
        for (c, ch) in "<!--".chars().enumerate() {
            let mut cell = Cell::default();
            cell.set_char(ch);
            grid.set(0, c, cell);
        }
        let v = ViewState {
            cursor: Cursor::default(),
            focused: true,
            blink_on: true,
            selection: &[],
            hover_link: 0,
            hug_text: false,
            bg_alpha: 255,
        };
        b.update(
            &mut core,
            &mut fs,
            &mut grid,
            &v,
            (0.0, 0.0),
            2.0,
            TextRendering::OFF,
        );
        assert!(b.rows()[0].mask.is_empty());
        // a face id that does not load
        let mut r = rig(true);
        let missing = fontdb::ID::dummy();
        assert!(
            r.b.shaper
                .ligate(
                    &mut r.fs,
                    &fonts,
                    missing,
                    cosmic_text::Weight::NORMAL,
                    "->",
                    false,
                    false
                )
                .is_none()
        );
    }
}
