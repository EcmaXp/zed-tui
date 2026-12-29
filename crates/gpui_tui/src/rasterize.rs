use std::ops::Range;

use gpui::{
    AtlasKey, Bounds, ContentMask, Hsla, IsZero, MonochromeSprite, PaintedPath, PathCurve,
    PathPaint, PathTile, Point, PrimitiveBatch, Quad, Rgba, ScaledPixels, Scene, Style, Underline,
};

use crate::{
    CELL_HEIGHT, CELL_WIDTH,
    atlas::{TileKeys, TuiAtlas},
    caret_cell, device_cell_center,
    grid::{Cell, CellAttrs, CellGrid, CursorPosition, CursorShape, Glyph, Rgb, UnderlineColor},
    text_system::{is_bold, is_italic},
};

const OPAQUE_ALPHA: f32 = 0.9;
const MIN_BOXED_ROWS: usize = 2;
const MIN_RULED_ROWS: usize = 3;
const MAX_GLYPH_COLS: usize = 2;
const MIN_LINE_CONTRAST: u32 = 12;
const CONTIGUOUS_EPSILON: f32 = 0.5;
const SAME_LINE_TOLERANCE: f32 = 3.;
const HOLLOW_CURSOR_TINT: f32 = 0.5;

fn to_bounds(bounds: &Bounds<ScaledPixels>) -> Bounds<f32> {
    bounds.map(|value| value.0)
}

fn clipped(bounds: &Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>) -> Option<Bounds<f32>> {
    let clipped = to_bounds(bounds).intersect(&to_bounds(&mask.bounds));
    (!clipped.is_empty()).then_some(clipped)
}

fn covered_cols(bounds: &Bounds<f32>) -> Range<i32> {
    covered_cells(bounds.left(), bounds.right(), CELL_WIDTH)
}

fn covered_rows(bounds: &Bounds<f32>) -> Range<i32> {
    covered_cells(bounds.top(), bounds.bottom(), CELL_HEIGHT)
}

fn covered_cells(start: f32, end: f32, cell_size: f32) -> Range<i32> {
    let half = cell_size / 2.;
    let first = ((start - half) / cell_size).ceil() as i32;
    let last = ((end - half) / cell_size).ceil() as i32;
    first..last
}

fn cells_with_centers_between(min: f32, max: f32, cell_size: f32) -> Range<i32> {
    let half = cell_size / 2.;
    ((min - half) / cell_size).ceil() as i32..((max - half) / cell_size).floor() as i32 + 1
}

fn intersect(a: Range<i32>, b: &Range<i32>) -> Range<i32> {
    a.start.max(b.start)..a.end.min(b.end)
}

pub(crate) fn canvas_if_untouched(background: Rgb, canvas: Rgb) -> Rgb {
    if background == Rgb::default() {
        canvas
    } else {
        background
    }
}

fn holds_text(cell: &Cell) -> bool {
    !matches!(
        cell.glyph.as_char(),
        Some(' ' | '☐' | '│' | '▌' | '─' | '┌' | '┐' | '└' | '┘')
    )
}

fn paint_line_glyph(cell: &mut Cell, ch: char, color: Rgba) -> bool {
    let fg = cell.bg.blend_rgba(color);
    if fg.distance(cell.bg) < MIN_LINE_CONTRAST {
        return false;
    }
    cell.glyph = ch.into();
    cell.fg = fg;
    cell.attrs = CellAttrs::empty();
    cell.underline = UnderlineColor::default();
    true
}

fn cell_of(x: f32, y: f32) -> (i32, i32) {
    (
        (x / CELL_WIDTH).floor() as i32,
        (y / CELL_HEIGHT).floor() as i32,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaretCandidate {
    pub(crate) cell: CursorPosition,
    pub(crate) color: Rgb,
    pub(crate) shape: CursorShape,
    pub(crate) drew_bar: bool,
    pub(crate) covered_cell: Cell,
    pub(crate) drawn_cell: Cell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaretMode {
    TerminalCursor,
    Underlay,
}

pub(crate) fn resolve_carets(
    grid: &mut CellGrid,
    carets: &[CaretCandidate],
    focused: Option<CursorPosition>,
    last_caret_color: Option<Rgb>,
    mode: CaretMode,
) -> Option<Rgb> {
    let focused_caret =
        focused.and_then(|focused| carets.iter().rev().find(|caret| caret.cell == focused));
    let caret_color = match focused_caret {
        Some(focused_caret) => {
            if mode == CaretMode::TerminalCursor {
                place_terminal_cursor(grid, focused_caret);
            }
            focused_caret.color
        }
        None => last_caret_color?,
    };
    let terminal_cursor = grid.cursor;
    for caret in carets.iter().filter(|caret| {
        caret.shape == CursorShape::Bar
            && caret.color == caret_color
            && Some(caret.cell) != terminal_cursor
    }) {
        draw_block_caret(grid, caret);
    }
    Some(caret_color)
}

fn place_terminal_cursor(grid: &mut CellGrid, caret: &CaretCandidate) {
    grid.cursor = Some(caret.cell);
    grid.cursor_shape = caret.shape;
    let Some(cell) = grid.cell_mut(caret.cell.col.into(), caret.cell.row.into()) else {
        return;
    };
    if caret.shape == CursorShape::Bar {
        if caret.drew_bar && cell.glyph == '│' {
            cell.glyph = ' '.into();
        }
    } else if *cell == caret.drawn_cell {
        *cell = caret.covered_cell;
    }
}

fn draw_block_caret(grid: &mut CellGrid, caret: &CaretCandidate) {
    let (col, row) = (i32::from(caret.cell.col), i32::from(caret.cell.row));
    if grid.cell(col, row) != Some(&caret.drawn_cell) {
        return;
    }
    let lead = if caret.drawn_cell.is_wide_continuation() {
        col - 1
    } else {
        col
    };
    let width = grid
        .cell(lead, row)
        .map_or(1, |cell| cell.glyph.cells() as i32);
    for block_col in lead..lead + width {
        if let Some(cell) = grid.cell_mut(block_col, row) {
            if caret.drew_bar && cell.glyph == '│' {
                cell.glyph = ' '.into();
            }
            cell.fg = cell.bg;
            cell.bg = caret.color;
        }
    }
}

#[derive(Default)]
pub(crate) struct RasterScratch {
    candidates: Vec<TextCandidate>,
    placements: Vec<Option<Placement>>,
    line_cursors: Vec<LineCursor>,
    rules_by_row: Vec<Vec<Range<i32>>>,
    path_cells: Vec<bool>,
    path_paints: Vec<PathPaint>,
    path_curves: Vec<PathCurve>,
    path_tiles: Vec<PathTile>,
}

pub(crate) fn rasterize_scene(
    scene: &Scene,
    atlas: &TuiAtlas,
    icon_glyph: &dyn Fn(&str) -> Option<char>,
    cols: u16,
    rows: u16,
    canvas: Rgb,
    scratch: &mut RasterScratch,
) -> (CellGrid, Vec<CaretCandidate>) {
    layout_text(scene, &atlas.tile_keys(), icon_glyph, scratch);
    scratch.rules_by_row.iter_mut().for_each(Vec::clear);
    scratch.rules_by_row.resize_with(rows as usize, Vec::new);
    let mut rasterizer = Rasterizer {
        grid: CellGrid::new(cols, rows, Rgb::default()),
        canvas,
        scratch,
        carets: Vec::new(),
        toggle_boxes: Vec::new(),
    };
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Quads(range) => {
                for quad in scene.quads.get(range).unwrap_or(&[]) {
                    rasterizer.quad(quad);
                }
            }
            PrimitiveBatch::Paths(range) => {
                for path in scene.paths.get(range).unwrap_or(&[]) {
                    rasterizer.path(path);
                }
            }
            PrimitiveBatch::Underlines(range) => {
                for underline in scene.underlines.get(range).unwrap_or(&[]) {
                    rasterizer.underline(underline);
                }
            }
            PrimitiveBatch::MonochromeSprites { range, .. } => {
                for index in range {
                    rasterizer.sprite(index);
                }
            }
            PrimitiveBatch::Shadows(_)
            | PrimitiveBatch::SubpixelSprites { .. }
            | PrimitiveBatch::PolychromeSprites { .. }
            | PrimitiveBatch::Surfaces(_) => {}
        }
    }
    rasterizer.toggle_boxes();
    (rasterizer.grid, rasterizer.carets)
}

type SpriteId = usize;

#[derive(Clone, Copy)]
struct Placement {
    col: i32,
    row: i32,
    glyph: Glyph,
    color: Rgba,
    attrs: CellAttrs,
}

struct LineCursor {
    center_y: f32,
    right: f32,
    next_col: i32,
}

struct TextCandidate {
    id: SpriteId,
    bounds: Bounds<f32>,
    center_y: f32,
    placement: Placement,
}

fn text_candidate(
    id: SpriteId,
    sprite: &MonochromeSprite,
    tile_keys: &TileKeys,
    icon_glyph: &dyn Fn(&str) -> Option<char>,
    last_color: &mut Option<(Hsla, Rgba)>,
) -> Option<TextCandidate> {
    let key = tile_keys.get(sprite.tile.tile_id)?;
    let bounds = to_bounds(&sprite.bounds);
    let mask = to_bounds(&sprite.content_mask.bounds);
    let center = bounds.center();
    if !mask.contains(&center) {
        return None;
    }
    let (col, row, glyph, attrs) = match key {
        AtlasKey::Glyph(params) => {
            let glyph = Glyph::from_glyph_id(params.glyph_id)?;
            let (col, row) = cell_of(bounds.left() + CELL_WIDTH / 2., center.y);
            let mut attrs = CellAttrs::empty();
            if is_bold(params.font_id) {
                attrs.insert(CellAttrs::BOLD);
            }
            if is_italic(params.font_id) {
                attrs.insert(CellAttrs::ITALIC);
            }
            (col, row, glyph, attrs)
        }
        AtlasKey::Svg(params) => {
            let glyph = Glyph::from_char(icon_glyph(&params.path)?);
            let (col, row) = cell_of(center.x, center.y);
            (col, row, glyph, CellAttrs::empty())
        }
        AtlasKey::Image(_) => return None,
    };
    let partly_hidden = bounds.top() < mask.top() || bounds.bottom() > mask.bottom();
    let cell_center_y = device_cell_center(col, row).y;
    if partly_hidden && !mask.contains(&Point::new(center.x, cell_center_y)) {
        return None;
    }
    let color = match *last_color {
        Some((hsla, rgba)) if hsla == sprite.color => rgba,
        _ => {
            let rgba = sprite.color.to_rgb();
            *last_color = Some((sprite.color, rgba));
            rgba
        }
    };
    Some(TextCandidate {
        id,
        bounds,
        center_y: center.y,
        placement: Placement {
            col,
            row,
            glyph,
            color,
            attrs,
        },
    })
}

fn layout_text(
    scene: &Scene,
    tile_keys: &TileKeys,
    icon_glyph: &dyn Fn(&str) -> Option<char>,
    scratch: &mut RasterScratch,
) {
    let RasterScratch {
        candidates,
        placements,
        line_cursors,
        ..
    } = scratch;
    let mut last_color = None;
    candidates.clear();
    candidates.extend(
        scene
            .monochrome_sprites
            .iter()
            .enumerate()
            .filter_map(|(id, sprite)| {
                text_candidate(id, sprite, tile_keys, icon_glyph, &mut last_color)
            }),
    );
    candidates.sort_unstable_by(|a, b| {
        a.placement
            .row
            .cmp(&b.placement.row)
            .then(a.bounds.left().total_cmp(&b.bounds.left()))
            .then(a.id.cmp(&b.id))
    });

    placements.clear();
    placements.resize(scene.monochrome_sprites.len(), None);
    line_cursors.clear();
    let mut current_row = None;
    for candidate in candidates.iter() {
        let row = candidate.placement.row;
        if current_row != Some(row) {
            line_cursors.clear();
            current_row = Some(row);
        }
        let natural_col = candidate.placement.col;
        let line = line_cursors
            .iter_mut()
            .find(|line| (line.center_y - candidate.center_y).abs() <= SAME_LINE_TOLERANCE);
        let col = match &line {
            Some(line) if (candidate.bounds.left() - line.right).abs() < CONTIGUOUS_EPSILON => {
                line.next_col
            }
            Some(line) if candidate.bounds.left() > line.right && natural_col <= line.next_col => {
                line.next_col + 1
            }
            _ => natural_col,
        };
        let cursor = LineCursor {
            center_y: candidate.center_y,
            right: candidate.bounds.right(),
            next_col: col + candidate.placement.glyph.cells() as i32,
        };
        match line {
            Some(line) => *line = cursor,
            None => line_cursors.push(cursor),
        }
        if let Some(slot) = placements.get_mut(candidate.id) {
            *slot = Some(Placement {
                col,
                ..candidate.placement
            });
        }
    }
}

struct Rasterizer<'a> {
    grid: CellGrid,
    canvas: Rgb,
    scratch: &'a mut RasterScratch,
    carets: Vec<CaretCandidate>,
    toggle_boxes: Vec<ToggleBox>,
}

struct ToggleBox {
    row: i32,
    cols: Range<i32>,
    color: Rgba,
}

impl Rasterizer<'_> {
    fn quad(&mut self, quad: &Quad) {
        let Some(rect) = clipped(&quad.bounds, &quad.content_mask) else {
            return;
        };
        let background = quad.background.as_solid().filter(|color| color.a > 0.);

        if let Some(color) = background {
            let is_narrow = rect.size.width < CELL_WIDTH / 2.;
            let is_flat = rect.size.height < CELL_HEIGHT / 2.;
            if is_narrow && !is_flat {
                self.vertical_bar(&rect, color);
                return;
            }
            if is_flat && !is_narrow {
                self.horizontal_rule(&rect, color);
                return;
            }
            self.fill(&rect, color);
        }

        let border = quad.border_widths;
        if quad.border_color.a > 0. && border.any(|width| width.0 > 0.) {
            self.border(&to_bounds(&quad.bounds), &rect, quad);
        }
    }

    fn fill(&mut self, rect: &Bounds<f32>, color: Hsla) {
        let clears_text = color.a >= OPAQUE_ALPHA;
        let rgba = color.to_rgb();
        let cols = intersect(covered_cols(rect), &(0..self.grid.cols.into()));
        if cols.is_empty() {
            return;
        }
        let (first_col, end_col) = (cols.start, cols.end);
        let canvas = self.canvas;
        let mut last_blend: Option<(Rgb, Rgb)> = None;
        for row in intersect(covered_rows(rect), &(0..self.grid.rows.into())) {
            let Ok(row) = u16::try_from(row) else {
                continue;
            };
            if clears_text {
                self.clear_char(first_col, row.into());
                self.clear_char(end_col - 1, row.into());
            }
            let cells = self.grid.row_mut(row);
            let Some(cells) = cells.get_mut(first_col as usize..end_col as usize) else {
                continue;
            };
            for cell in cells {
                if clears_text {
                    cell.clear_text();
                }
                cell.bg = match last_blend {
                    Some((under, blended)) if under == cell.bg => blended,
                    _ => {
                        let blended = canvas_if_untouched(cell.bg, canvas).blend_rgba(rgba);
                        last_blend = Some((cell.bg, blended));
                        blended
                    }
                };
            }
        }
    }

    fn vertical_bar(&mut self, rect: &Bounds<f32>, color: Hsla) {
        let center = rect.center();
        let rgba = color.to_rgb();
        let rows = covered_rows(rect);
        if rows.len() <= 1 {
            let (col, row) = caret_cell(rect.left(), center.y);
            let Some(covered_cell) = self.grid.cell(col, row).copied() else {
                return;
            };
            let drew_bar = self.line_char(col, row, '│', rgba);
            self.push_caret(col, row, CursorShape::Bar, rgba, covered_cell, drew_bar);
            return;
        }
        let (col, _) = cell_of(center.x, center.y);
        for row in rows {
            self.divider_char(col, row, rgba);
        }
    }

    fn divider_char(&mut self, col: i32, row: i32, color: Rgba) {
        if let Some(cell) = self.grid.cell_mut(col, row)
            && cell.glyph == '─'
        {
            paint_line_glyph(cell, '│', color);
            return;
        }
        self.line_char(col, row, '│', color);
    }

    fn horizontal_rule(&mut self, rect: &Bounds<f32>, color: Hsla) {
        let (_, row) = cell_of(rect.center().x, rect.center().y);
        let rgba = color.to_rgb();
        let cols = covered_cols(rect);
        if cols.len() <= MAX_GLYPH_COLS {
            let covered_cell = self.grid.cell(cols.start, row).copied();
            self.underline_cells(row, cols.clone(), rgba);
            if let Some(covered_cell) = covered_cell.filter(|_| !cols.is_empty()) {
                self.push_caret(
                    cols.start,
                    row,
                    CursorShape::Underline,
                    rgba,
                    covered_cell,
                    false,
                );
            }
            return;
        }
        let mut drew = false;
        for col in cols.clone() {
            drew |= self.line_char(col, row, '─', rgba);
        }
        if drew && let Some(rules) = self.rules_in_row(row) {
            rules.push(cols);
        }
    }

    fn rules_in_row(&mut self, row: i32) -> Option<&mut Vec<Range<i32>>> {
        usize::try_from(row)
            .ok()
            .and_then(|row| self.scratch.rules_by_row.get_mut(row))
    }

    fn remove_rule_under_text(&mut self, col: i32, row: i32) {
        let Some(rules) = self.rules_in_row(row) else {
            return;
        };
        let Some(index) = rules.iter().position(|cols| cols.contains(&col)) else {
            return;
        };
        let cols = rules.swap_remove(index);
        for col in cols {
            if let Some(cell) = self.grid.cell_mut(col, row)
                && cell.glyph == '─'
            {
                cell.glyph = ' '.into();
            }
        }
    }

    fn holds_text_between(&self, row: i32, cols: Range<i32>) -> bool {
        cols.filter_map(|col| self.grid.cell(col, row))
            .any(holds_text)
    }

    fn is_blank_between(&self, row: i32, cols: Range<i32>) -> bool {
        cols.filter_map(|col| self.grid.cell(col, row))
            .all(|cell| cell.glyph == ' ')
    }

    fn line_char(&mut self, col: i32, row: i32, ch: char, color: Rgba) -> bool {
        self.grid
            .cell_mut(col, row)
            .filter(|cell| cell.glyph == ' ' && !cell.is_wide_continuation())
            .is_some_and(|cell| paint_line_glyph(cell, ch, color))
    }

    fn border(&mut self, full: &Bounds<f32>, clipped: &Bounds<f32>, quad: &Quad) {
        let cols = covered_cols(full);
        let rows = covered_rows(full);
        if cols.is_empty() || rows.is_empty() {
            return;
        }
        let (first_col, last_col) = (cols.start, cols.end - 1);
        let (first_row, last_row) = (rows.start, rows.end - 1);
        let edges = quad.border_widths;
        let color = quad.border_color.to_rgb();
        if rows.len() == 1 && cols.len() <= Style::MAX_TOGGLE_BOX_COLUMNS && edges.left.0 > 0. {
            if quad.corner_radii.is_zero() {
                let is_top_border_strip = clipped.top() <= full.top();
                if !is_top_border_strip {
                    return;
                }
                let covered_cell = self.grid.cell(first_col, first_row).copied();
                self.hollow_cells(first_row, cols, color);
                if let Some(covered_cell) = covered_cell {
                    self.push_caret(
                        first_col,
                        first_row,
                        CursorShape::Block,
                        color,
                        covered_cell,
                        false,
                    );
                }
                return;
            }
            self.toggle_boxes.push(ToggleBox {
                row: first_row,
                cols,
                color,
            });
            return;
        }
        let is_boxed = [edges.top, edges.right, edges.bottom, edges.left]
            .iter()
            .all(|width| width.0 > 0.);
        let min_rows = if is_boxed {
            MIN_BOXED_ROWS
        } else {
            MIN_RULED_ROWS
        };
        let has_top = edges.top.0 > 0. && rows.len() >= min_rows;
        let has_bottom = edges.bottom.0 > 0. && rows.len() >= min_rows;
        let has_left = edges.left.0 > 0. && cols.len() > 1;
        let has_right = edges.right.0 > 0. && cols.len() > 1;
        let left_edge = if edges.left.0 >= CELL_WIDTH {
            '▌'
        } else {
            '│'
        };
        let is_side_strip = clipped.size.width < CELL_WIDTH / 2.;

        let side_cols = [first_col, last_col];
        let side_cols = side_cols
            .get(..if first_col == last_col { 1 } else { 2 })
            .unwrap_or_default();
        let visible_cols = intersect(cols, &(0..self.grid.cols.into()));
        let visible_rows = intersect(rows, &(0..self.grid.rows.into()));
        for row in visible_rows {
            let top = has_top && row == first_row;
            let bottom = has_bottom && row == last_row;
            let is_edge_row = top || bottom;
            let edge_row_holds_text =
                is_edge_row && self.holds_text_between(row, first_col + 1..last_col);
            let is_blank_frame_row =
                is_boxed && is_edge_row && self.is_blank_between(row, first_col + 1..last_col);
            let cell_top = row as f32 * CELL_HEIGHT;
            let cell_center_y = device_cell_center(first_col, row).y;
            let covers_center = clipped.top() <= cell_center_y && cell_center_y < clipped.bottom();
            let covers_frame_row = is_blank_frame_row
                && clipped.top() < cell_top + CELL_HEIGHT
                && clipped.bottom() > cell_top;
            let (row_cols, row_side_cols) = if !covers_center && !covers_frame_row {
                (0..0, &[][..])
            } else if row == first_row || row == last_row {
                (visible_cols.clone(), &[][..])
            } else {
                (0..0, side_cols)
            };
            for col in row_cols.chain(row_side_cols.iter().copied()) {
                let cell_left = col as f32 * CELL_WIDTH;
                let overlaps_column =
                    clipped.left() < cell_left + CELL_WIDTH && clipped.right() > cell_left;
                if !overlaps_column {
                    continue;
                }
                let left = has_left && col == first_col;
                let right = has_right && col == last_col;
                if is_side_strip && !left && !right {
                    continue;
                }
                let ch = match (top, bottom, left, right) {
                    (true, _, true, _) => '┌',
                    (true, _, _, true) => '┐',
                    (_, true, true, _) => '└',
                    (_, true, _, true) => '┘',
                    (true, _, _, _) | (_, true, _, _) => '─',
                    (_, _, true, _) => left_edge,
                    (_, _, _, true) => '│',
                    _ => continue,
                };
                if ch == '─' && edge_row_holds_text {
                    continue;
                }
                self.line_char(col, row, ch, color);
            }
            if is_edge_row
                && !edge_row_holds_text
                && let Some(rules) = self.rules_in_row(row)
            {
                rules.push(first_col + 1..last_col);
            }
        }
    }

    fn toggle_boxes(&mut self) {
        for ToggleBox { row, cols, color } in std::mem::take(&mut self.toggle_boxes) {
            let mark = cols.clone().find_map(|col| {
                self.grid
                    .cell_mut(col, row)
                    .filter(|cell| holds_text(cell))
                    .map(|cell| cell.fg)
            });
            for col in cols.clone() {
                self.clear_char(col, row);
            }
            match mark {
                Some(mark_color) => {
                    if let Some(cell) = self.grid.cell_mut(cols.start, row) {
                        cell.glyph = '☑'.into();
                        cell.fg = mark_color;
                    }
                }
                None => {
                    self.line_char(cols.start, row, '☐', color);
                }
            }
        }
    }

    fn path(&mut self, path: &PaintedPath) {
        let scratch = &mut *self.scratch;
        scratch.path_paints.clear();
        scratch.path_curves.clear();
        scratch.path_tiles.clear();
        path.append_to(
            &mut scratch.path_paints,
            &mut scratch.path_curves,
            &mut scratch.path_tiles,
        );
        let Some(paint) = scratch.path_paints.first().copied() else {
            return;
        };
        let Some(color) = paint.color.as_solid().filter(|color| color.a > 0.) else {
            return;
        };
        let Some(rect) = clipped(&paint.bounds, &paint.content_mask) else {
            return;
        };
        let rgba = color.to_rgb();
        let rows = intersect(covered_rows(&rect), &(0..self.grid.rows.into()));
        let cols = intersect(covered_cols(&rect), &(0..self.grid.cols.into()));
        if rows.is_empty() || cols.is_empty() {
            return;
        }
        let mask = to_bounds(&paint.content_mask.bounds);
        let even_odd = paint.even_odd.as_bool();
        let width = cols.len();
        let path_cells = &mut scratch.path_cells;
        path_cells.clear();
        path_cells.resize(rows.len() * width, false);
        for tile in &scratch.path_tiles {
            let top_left = clamp_point(tile.top_left, mask.origin, mask.bottom_right());
            let bottom_right = clamp_point(tile.bottom_right, top_left, mask.bottom_right());
            let tile_rows = intersect(
                cells_with_centers_between(top_left.y, bottom_right.y, CELL_HEIGHT),
                &rows,
            );
            let tile_cols = intersect(
                cells_with_centers_between(top_left.x, bottom_right.x, CELL_WIDTH),
                &cols,
            );
            for row in tile_rows {
                for col in tile_cols.clone() {
                    let index = (row - rows.start) as usize * width + (col - cols.start) as usize;
                    if let Some(covered) = path_cells.get_mut(index)
                        && !*covered
                    {
                        *covered = tile_covers(
                            tile,
                            &scratch.path_curves,
                            even_odd,
                            device_cell_center(col, row),
                        );
                    }
                }
            }
        }
        for (index, _) in path_cells
            .iter()
            .enumerate()
            .filter(|(_, covered)| **covered)
        {
            let col = cols.start + (index % width) as i32;
            let row = rows.start + (index / width) as i32;
            if let Some(cell) = self.grid.cell_mut(col, row) {
                cell.bg = canvas_if_untouched(cell.bg, self.canvas).blend_rgba(rgba);
            }
        }
    }

    fn underline(&mut self, underline: &Underline) {
        let Some(rect) = clipped(&underline.bounds, &underline.content_mask) else {
            return;
        };
        let row = ((rect.top() - 1.) / CELL_HEIGHT).floor() as i32;
        let style = if underline.wavy == true.into() {
            CellAttrs::UNDERLINE | CellAttrs::CURLY_UNDERLINE
        } else {
            CellAttrs::UNDERLINE
        };
        let color = underline.color.to_rgb();
        let mut last_underline: Option<(Rgb, UnderlineColor)> = None;
        for col in covered_cols(&rect) {
            if let Some(cell) = self.grid.cell_mut(col, row) {
                cell.attrs.remove(CellAttrs::CURLY_UNDERLINE);
                cell.attrs.insert(style);
                cell.underline = match last_underline {
                    Some((bg, known)) if bg == cell.bg => known,
                    _ => {
                        let known = UnderlineColor::of(cell.bg.blend_rgba(color));
                        last_underline = Some((cell.bg, known));
                        known
                    }
                };
            }
        }
    }

    fn underline_cells(&mut self, row: i32, cols: Range<i32>, color: Rgba) {
        let mut last_underline: Option<(Rgb, Rgb, UnderlineColor)> = None;
        for col in cols {
            if let Some(cell) = self.grid.cell_mut(col, row) {
                let (underline, known) = match last_underline {
                    Some((bg, underline, known)) if bg == cell.bg => (underline, known),
                    _ => {
                        let underline = cell.bg.blend_rgba(color);
                        let known = UnderlineColor::of(underline);
                        last_underline = Some((cell.bg, underline, known));
                        (underline, known)
                    }
                };
                if cell.glyph == ' ' {
                    cell.fg = underline;
                }
                cell.attrs.remove(CellAttrs::CURLY_UNDERLINE);
                cell.attrs.insert(CellAttrs::UNDERLINE);
                cell.underline = known;
            }
        }
    }

    fn hollow_cells(&mut self, row: i32, cols: Range<i32>, color: Rgba) {
        let tint = Rgba {
            a: color.a * HOLLOW_CURSOR_TINT,
            ..color
        };
        let canvas = self.canvas;
        for col in cols {
            if let Some(cell) = self.grid.cell_mut(col, row) {
                cell.bg = canvas_if_untouched(cell.bg, canvas).blend_rgba(tint);
            }
        }
    }

    fn push_caret(
        &mut self,
        col: i32,
        row: i32,
        shape: CursorShape,
        color: Rgba,
        covered_cell: Cell,
        drew_bar: bool,
    ) {
        if let (Ok(caret_col), Ok(caret_row)) = (u16::try_from(col), u16::try_from(row))
            && let Some(drawn_cell) = self.grid.cell(col, row).copied()
        {
            self.carets.push(CaretCandidate {
                cell: CursorPosition {
                    col: caret_col,
                    row: caret_row,
                },
                color: covered_cell.bg.blend_rgba(color),
                shape,
                drew_bar,
                covered_cell,
                drawn_cell,
            });
        }
    }

    fn sprite(&mut self, id: SpriteId) {
        if let Some(placement) = self.scratch.placements.get(id).copied().flatten() {
            self.put_char(
                placement.col,
                placement.row,
                placement.glyph,
                placement.color,
                placement.attrs,
            );
        }
    }

    fn clear_char(&mut self, col: i32, row: i32) {
        self.grid.split_wide_char_at(col, row);
        self.grid.split_wide_char_at(col + 1, row);
        if let Some(cell) = self.grid.cell_mut(col, row) {
            cell.clear_text();
        }
    }

    fn put_char(&mut self, col: i32, row: i32, glyph: Glyph, color: Rgba, attrs: CellAttrs) {
        self.remove_rule_under_text(col, row);
        let wide = glyph.cells() == 2;
        let Some(&Cell {
            attrs: shown_attrs,
            underline,
            ..
        }) = self.grid.cell(col, row)
        else {
            return;
        };
        if wide && self.grid.cell(col + 1, row).is_none() {
            return;
        }
        let kept = shown_attrs & (CellAttrs::UNDERLINE | CellAttrs::CURLY_UNDERLINE);
        self.clear_char(col, row);
        if wide {
            self.clear_char(col + 1, row);
        }
        if let Some(cell) = self.grid.cell_mut(col, row) {
            cell.glyph = glyph;
            cell.fg = cell.bg.blend_rgba(color);
            cell.attrs = attrs | kept;
            cell.underline = underline;
        }
        if wide && let Some(cell) = self.grid.cell_mut(col + 1, row) {
            cell.glyph = ' '.into();
            cell.attrs = CellAttrs::WIDE_CONTINUATION;
        }
    }
}

fn clamp_point(value: Point<f32>, min: Point<f32>, max: Point<f32>) -> Point<f32> {
    Point::new(value.x.max(min.x).min(max.x), value.y.max(min.y).min(max.y))
}

// Coverage test adapted from https://github.com/EricLengyel/Slug/blob/be3c13eb7d63f9e8aa5c583e42d92c374cb91d98/SlugPixelShader.hlsl
// by way of fs_path_tile in crates/gpui_wgpu/src/shaders.wgsl.
// Copyright (c) 2017 Eric Lengyel.
// Licensed under the MIT license.

fn tile_covers(tile: &PathTile, curves: &[PathCurve], even_odd: bool, center: Point<f32>) -> bool {
    if center.x < tile.curves_top_left.x
        || center.y < tile.curves_top_left.y
        || center.x > tile.curves_bottom_right.x
        || center.y > tile.curves_bottom_right.y
    {
        return true;
    }
    let start = tile.curve_start as usize;
    let end = start + tile.curve_count as usize;
    let mut winding = tile.backdrop;
    for curve in curves.get(start..end).unwrap_or(&[]) {
        if curve.p0.x.min(curve.p1.x) >= center.x + 0.5 {
            break;
        }
        if curve.p0.y < center.y + 0.5 {
            let step = if curve.sign < 0. { -1 } else { 1 };
            if curve_crosses_left_of(curve, center) {
                winding += step;
            }
            winding += endpoint_correction(curve.p0, step, tile.reference, center);
            winding += endpoint_correction(curve.p1, -step, tile.reference, center);
        }
    }
    if even_odd {
        winding % 2 != 0
    } else {
        winding != 0
    }
}

fn curve_crosses_left_of(curve: &PathCurve, center: Point<f32>) -> bool {
    if !(curve.p0.y <= center.y && center.y < curve.p1.y) {
        return false;
    }
    if curve.p0.x.max(curve.p1.x) < center.x {
        return true;
    }
    let t = monotone_quadratic_root(curve.a.y, curve.b.y, curve.p0.y - center.y);
    (curve.a.x * t + curve.b.x) * t + curve.p0.x < center.x
}

fn endpoint_correction(
    endpoint: Point<f32>,
    step: i32,
    reference: Point<f32>,
    center: Point<f32>,
) -> i32 {
    if endpoint.x <= reference.x {
        -step * (i32::from(endpoint.y <= center.y) - i32::from(endpoint.y <= reference.y))
    } else {
        0
    }
}

fn monotone_quadratic_root(a: f32, b: f32, c: f32) -> f32 {
    let discriminant = (b * b - 4. * a * c).max(0.);
    let denominator = b + discriminant.sqrt();
    if denominator == 0. {
        return 0.;
    }
    (-2. * c / denominator).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AtlasTextureId, AtlasTextureKind, AtlasTile, DevicePixels, FillOptions, FillRule,
        MonochromeSprite, PathBuilder, PathStyle, Size, point, px, size,
    };

    fn rasterize(
        scene: &Scene,
        atlas: &TuiAtlas,
        cols: u16,
        rows: u16,
    ) -> (CellGrid, Vec<CaretCandidate>) {
        rasterize_scene(
            scene,
            atlas,
            &chevron_icon,
            cols,
            rows,
            Rgb::default(),
            &mut RasterScratch::default(),
        )
    }

    fn rasterize_on(scene: &Scene, canvas: Rgb, cols: u16, rows: u16) -> CellGrid {
        let atlas = TuiAtlas::default();
        let mut scratch = RasterScratch::default();
        rasterize_scene(
            scene,
            &atlas,
            &chevron_icon,
            cols,
            rows,
            canvas,
            &mut scratch,
        )
        .0
    }

    fn fill_quad(x: f32, y: f32, width: f32, height: f32, color: Hsla) -> Quad {
        Quad {
            bounds: scaled_bounds(x, y, width, height),
            content_mask: full_mask(),
            background: color.into(),
            ..Default::default()
        }
    }

    fn chevron_icon(path: &str) -> Option<char> {
        path.ends_with("chevron_right.svg").then_some('▸')
    }

    fn rgb(r: u8, g: u8, b: u8) -> Rgb {
        Rgb::new(r, g, b)
    }

    fn polygon_winding(points: &[Point<f32>], center: Point<f32>) -> i32 {
        let mut winding = 0;
        for (start, end) in points.iter().zip(points.iter().cycle().skip(1)) {
            let (upper, lower, step) = if start.y <= end.y {
                (start, end, 1)
            } else {
                (end, start, -1)
            };
            if upper.y <= center.y && center.y < lower.y {
                let x = upper.x + (lower.x - upper.x) * (center.y - upper.y) / (lower.y - upper.y);
                if x < center.x {
                    winding += step;
                }
            }
        }
        winding
    }

    #[test]
    fn paths_cover_the_cells_whose_centers_lie_inside_them() {
        let atlas = TuiAtlas::default();
        let (cols, rows) = (24u16, 12u16);
        let mut seed = 0x2545_f491_u32;
        let mut next = |bound: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed % 10_000) as f32 / 10_000. * bound
        };
        let mut covering_paths = 0;
        for iteration in 0..50 {
            let width = cols as f32 * CELL_WIDTH;
            let height = rows as f32 * CELL_HEIGHT;
            let mut points = vec![point(next(width), next(height))];
            for _ in 0..6 {
                points.push(point(next(width + 40.) - 20., next(height + 40.) - 20.));
            }
            let fill_rule = if iteration % 2 == 0 {
                FillRule::EvenOdd
            } else {
                FillRule::NonZero
            };
            let mut builder =
                PathBuilder::fill().with_style(PathStyle::Fill(FillOptions { fill_rule }));
            let polygon: Vec<_> = points.iter().map(|p| point(px(p.x), px(p.y))).collect();
            builder.add_polygon(&polygon, true);
            let path = builder.build().expect("a polygon builds into a path");
            let mask = Bounds {
                origin: point(next(40.), next(40.)),
                size: size(next(width), next(height)),
            };
            let content_mask = ContentMask {
                bounds: Bounds {
                    origin: point(px(mask.origin.x), px(mask.origin.y)),
                    size: size(px(mask.size.width), px(mask.size.height)),
                },
            };
            let color = Hsla::white().opacity(0.5);
            let painted = PaintedPath::new(path, 1., content_mask, color.into());

            let mut expected = CellGrid::new(cols, rows, Rgb::default());
            for row in 0..i32::from(rows) {
                for col in 0..i32::from(cols) {
                    let center = device_cell_center(col, row);
                    let inside_mask = mask.left() <= center.x
                        && center.x <= mask.right()
                        && mask.top() <= center.y
                        && center.y <= mask.bottom();
                    let winding = polygon_winding(&points, center);
                    let inside_path = match fill_rule {
                        FillRule::EvenOdd => winding % 2 != 0,
                        FillRule::NonZero => winding != 0,
                    };
                    if inside_mask
                        && inside_path
                        && let Some(cell) = expected.cell_mut(col, row)
                    {
                        cell.bg = cell.bg.blend(color);
                    }
                }
            }

            let mut scene = Scene::default();
            scene.insert_primitive(painted);
            scene.finish();
            let grid = rasterize(&scene, &atlas, cols, rows).0;
            assert_eq!(grid, expected, "path {iteration}");
            covering_paths += (grid.cells.iter().any(|cell| cell.bg != Rgb::default())) as usize;
        }
        assert!(
            covering_paths > 25,
            "only {covering_paths} paths covered a cell"
        );
    }

    #[test]
    fn covered_cells_use_cell_centers() {
        assert_eq!(covered_cells(0., 16., 8.), 0..2);
        assert_eq!(covered_cells(3., 13., 8.), 0..2);
        assert_eq!(covered_cells(5., 11., 8.), 1..1);
        assert_eq!(covered_cells(5., 13., 8.), 1..2);
    }

    #[test]
    fn borders_matching_the_background_are_not_drawn() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let background = gpui::opaque_grey(0.2, 1.);
        let border = |color: Hsla| Quad {
            bounds: scaled_bounds(0., 0., 32., 64.),
            content_mask: full_mask(),
            background: background.into(),
            border_color: color,
            border_widths: gpui::Edges::all(ScaledPixels(1.)),
            ..Default::default()
        };
        scene.insert_primitive(border(background));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 4).0;
        assert_eq!(grid.row_text(0), "    ");

        let mut scene = Scene::default();
        scene.insert_primitive(border(Hsla::white()));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 4).0;
        assert_eq!(grid.row_text(0), "┌──┐");
        assert_eq!(grid.row_text(1), "│  │");
        assert_eq!(grid.row_text(3), "└──┘");
    }

    fn underline(x: f32, wavy: bool, color: Hsla) -> Underline {
        Underline {
            order: 0,
            pad: 0,
            bounds: scaled_bounds(x, 14., 16., 1.),
            content_mask: full_mask(),
            color,
            thickness: ScaledPixels(1.),
            wavy: wavy.into(),
        }
    }

    #[test]
    fn underlines_keep_their_curl_and_color_under_text() {
        let atlas = TuiAtlas::default();
        let red = gpui::red();
        let mut scene = Scene::default();
        scene.insert_primitive(underline(0., true, red));
        scene.insert_primitive(underline(16., false, Hsla::white()));
        scene.insert_primitive(glyph_sprite(&atlas, 'x', 0.));
        scene.insert_primitive(glyph_sprite(&atlas, 'y', 16.));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 2).0;
        let curly = CellAttrs::UNDERLINE | CellAttrs::CURLY_UNDERLINE;
        let wavy = grid.cell(0, 0).unwrap();
        assert_eq!(wavy.glyph, 'x');
        assert!(wavy.attrs.contains(curly));
        assert_eq!(wavy.underline.rgb(), Some(wavy.bg.blend_rgba(red.to_rgb())));
        let straight = grid.cell(2, 0).unwrap();
        assert_eq!(straight.glyph, 'y');
        assert!(straight.attrs.contains(CellAttrs::UNDERLINE));
        assert!(!straight.attrs.contains(CellAttrs::CURLY_UNDERLINE));
        assert!(!grid.cell(0, 1).unwrap().attrs.intersects(curly));
    }

    #[test]
    fn translucent_fills_on_untouched_cells_blend_over_the_canvas() {
        let canvas = rgb(40, 44, 51);
        let selection = Hsla::from(gpui::rgba(0x74ade83d));
        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(0., 0., 16., 16., selection));
        scene.finish();
        let grid = rasterize_on(&scene, canvas, 3, 1);
        let selected = canvas.blend(selection);
        assert_eq!(
            grid.row(0).iter().map(|cell| cell.bg).collect::<Vec<_>>(),
            [selected, selected, Rgb::default()]
        );
    }

    fn canvas_fills(fills: &[(f32, Hsla)], canvas: Rgb) -> Vec<Rgb> {
        let mut scene = Scene::default();
        for (width, color) in fills {
            scene.insert_primitive(fill_quad(0., 0., *width, 16., *color));
        }
        scene.finish();
        let grid = rasterize_on(&scene, canvas, 3, 1);
        grid.row(0).iter().map(|cell| cell.bg).collect()
    }

    #[test]
    fn opaque_fills_in_the_canvas_color_stay_distinct_from_untouched_cells() {
        let canvas = rgb(40, 44, 51);
        let tab = Hsla::from(gpui::rgb(0x282c33));
        assert_eq!(
            canvas_fills(&[(8., tab)], canvas),
            [canvas, Rgb::default(), Rgb::default()]
        );
    }

    #[test]
    fn translucent_fills_stack_over_the_fill_below_not_the_canvas() {
        let canvas = rgb(40, 44, 51);
        let surface = Hsla::from(gpui::rgb(0x2f343e));
        let selection = Hsla::from(gpui::rgba(0x74ade83d));
        let surface_rgb = Rgb::default().blend(surface);
        assert_eq!(
            canvas_fills(&[(16., surface), (24., selection)], canvas),
            [
                surface_rgb.blend(selection),
                surface_rgb.blend(selection),
                canvas.blend(selection)
            ]
        );
    }

    fn bordered_quad(width: f32, height: f32) -> Scene {
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: scaled_bounds(0., 0., width, height),
            content_mask: full_mask(),
            border_color: Hsla::white(),
            border_widths: gpui::Edges::all(ScaledPixels(1.)),
            ..Default::default()
        });
        scene.finish();
        scene
    }

    #[test]
    fn one_row_quads_only_get_side_borders() {
        let atlas = TuiAtlas::default();
        let grid = rasterize(&bordered_quad(32., 16.), &atlas, 4, 1).0;
        assert_eq!(grid.row_text(0), "│  │");
    }

    #[test]
    fn two_row_quads_get_a_full_frame() {
        let atlas = TuiAtlas::default();
        let grid = rasterize(&bordered_quad(32., 26.), &atlas, 4, 2).0;
        assert_eq!(grid.row_text(0), "┌──┐");
        assert_eq!(grid.row_text(1), "└──┘");
    }

    #[test]
    fn two_row_quads_with_one_rule_draw_nothing_across() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: scaled_bounds(0., 0., 32., 26.),
            content_mask: full_mask(),
            border_color: Hsla::white(),
            border_widths: gpui::Edges {
                bottom: ScaledPixels(1.),
                ..Default::default()
            },
            ..Default::default()
        });
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 2).0;
        assert_eq!(grid.row_text(1), "    ");
    }

    fn left_bordered_quad(x: f32, width: f32, rows: f32, left_width: f32) -> Quad {
        Quad {
            bounds: scaled_bounds(x, 0., width, rows * CELL_HEIGHT),
            content_mask: full_mask(),
            background: gpui::opaque_grey(0.2, 1.).into(),
            border_color: Hsla::white(),
            border_widths: gpui::Edges {
                left: ScaledPixels(left_width),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn cell_wide_left_borders_draw_a_left_half_block_and_thinner_ones_a_line() {
        let atlas = TuiAtlas::default();
        for (left_width, expected) in [(1., "│   "), (4., "│   "), (8., "▌   ")] {
            let mut scene = Scene::default();
            scene.insert_primitive(left_bordered_quad(0., 32., 3., left_width));
            scene.finish();
            let grid = rasterize(&scene, &atlas, 4, 3).0;
            for row in 0..3 {
                assert_eq!(
                    grid.row_text(row),
                    expected,
                    "width {left_width}, row {row}"
                );
                let edge = grid.cell(0, row.into()).unwrap();
                assert_eq!(
                    (edge.fg, edge.bg),
                    (rgb(255, 255, 255), rgb(51, 51, 51)),
                    "width {left_width}, row {row}"
                );
            }
        }
    }

    #[test]
    fn wide_left_bars_inside_a_toggle_box_are_not_read_as_a_check_mark() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(toggle_box(0., 16.));
        scene.insert_primitive(left_bordered_quad(8., 32., 1., CELL_WIDTH));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), "☐     ");
    }

    #[test]
    fn empty_toggle_boxes_render_as_ballot_boxes() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        for width in [16., 16., 32.] {
            scene.insert_primitive(toggle_box(0., width));
        }
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 1).0;
        assert_eq!(grid.row_text(0), "☐  │");
    }

    #[test]
    fn toggle_boxes_holding_a_mark_render_as_checked() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(toggle_box(0., 16.));
        scene.push_layer();
        scene.insert_primitive(glyph_sprite(&atlas, '✓', 8.));
        scene.pop_layer();
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 1).0;
        assert_eq!(grid.row_text(0), "☑   ");
    }

    fn toggle_box(x: f32, width: f32) -> Quad {
        Quad {
            corner_radii: gpui::Corners::all(ScaledPixels(1.25)),
            ..hollow_cursor(x, width, Hsla::white())
        }
    }

    fn hollow_cursor(x: f32, width: f32, color: Hsla) -> Quad {
        Quad {
            bounds: scaled_bounds(x, 0., width, 16.),
            content_mask: full_mask(),
            border_color: color,
            border_widths: gpui::Edges::all(ScaledPixels(1.)),
            ..Default::default()
        }
    }

    fn underline_cursor(x: f32, width: f32, color: Hsla) -> Quad {
        fill_quad(x, 14., width, 2., color)
    }

    fn cursor_row(cursors: &[Quad]) -> CellGrid {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 0.));
        let mut wide_glyph = glyph_sprite(&atlas, '한', 16.);
        wide_glyph.bounds.size.width = ScaledPixels(16.);
        scene.insert_primitive(wide_glyph);
        for cursor in cursors {
            scene.insert_primitive(*cursor);
        }
        scene.finish();
        rasterize(&scene, &atlas, 6, 1).0
    }

    fn underlined_cols(grid: &CellGrid) -> Vec<usize> {
        grid.row(0)
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.attrs.contains(CellAttrs::UNDERLINE))
            .map(|(col, _)| col)
            .collect()
    }

    fn tinted_cols(grid: &CellGrid) -> Vec<usize> {
        grid.row(0)
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.bg != Rgb::default())
            .map(|(col, _)| col)
            .collect()
    }

    #[test]
    fn hollow_cursors_tint_their_cells_instead_of_underlining_them() {
        let cursor = Hsla::from(gpui::rgb(0x74ade8));
        let grid = cursor_row(&[
            hollow_cursor(0., 8., cursor),
            hollow_cursor(16., 16., cursor),
            hollow_cursor(40., 8., cursor),
        ]);
        assert_eq!(grid.row_text(0), "a 한  ");
        assert_eq!(underlined_cols(&grid), Vec::<usize>::new());
        assert_eq!(tinted_cols(&grid), [0, 2, 3, 5]);
        let tint = Rgb::default().blend(cursor.opacity(HOLLOW_CURSOR_TINT));
        for col in [0, 2, 3, 5] {
            assert_eq!(grid.cell(col, 0).unwrap().bg, tint);
        }
        assert_eq!(grid.cell(0, 0).unwrap().fg, rgb(255, 255, 255));
        assert_eq!(grid.cell(2, 0).unwrap().fg, rgb(255, 255, 255));
    }

    #[test]
    fn hollow_cursors_split_into_border_strips_tint_their_cell_once() {
        let cursor = Hsla::from(gpui::rgb(0x74ade8));
        let strips = [
            (0., 0., 8., 1.),
            (0., 15., 8., 1.),
            (0., 1., 1., 14.),
            (7., 1., 1., 14.),
        ];
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        for (x, y, width, height) in strips {
            scene.insert_primitive(Quad {
                content_mask: ContentMask {
                    bounds: scaled_bounds(x, y, width, height),
                },
                ..hollow_cursor(0., 8., cursor)
            });
        }
        scene.finish();
        let (grid, carets) = rasterize(&scene, &atlas, 2, 1);
        let tint = Rgb::default().blend(cursor.opacity(HOLLOW_CURSOR_TINT));
        assert_eq!(grid.cell(0, 0).unwrap().bg, tint);
        assert_eq!(carets.len(), 1);
    }

    #[test]
    fn one_row_toggle_boxes_still_render_as_checkboxes() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'x', 40.));
        scene.insert_primitive(toggle_box(0., 16.));
        scene.insert_primitive(toggle_box(16., 16.));
        scene.insert_primitive(hollow_cursor(40., 8., Hsla::white()));
        scene.push_layer();
        scene.insert_primitive(glyph_sprite(&atlas, '✓', 8.));
        scene.pop_layer();
        scene.finish();
        let (grid, carets) = rasterize(&scene, &atlas, 6, 1);
        assert_eq!(grid.row_text(0), "☑ ☐  x");
        assert_eq!(tinted_cols(&grid), [5]);
        assert_eq!(
            carets
                .iter()
                .map(|caret| (caret.cell.col, caret.shape))
                .collect::<Vec<_>>(),
            [(5, CursorShape::Block)]
        );
    }

    #[test]
    fn underline_and_hollow_cursors_are_caret_candidates_with_their_shape() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 0.));
        scene.insert_primitive(underline_cursor(0., 8., Hsla::white()));
        scene.insert_primitive(hollow_cursor(16., 8., Hsla::red()));
        scene.insert_primitive(caret_bar(32., Hsla::white()));
        scene.finish();
        let (_, carets) = rasterize(&scene, &atlas, 6, 1);
        let mut found: Vec<_> = carets
            .iter()
            .map(|caret| (caret.cell.col, caret.shape, caret.color))
            .collect();
        found.sort_by_key(|(col, _, _)| *col);
        assert_eq!(
            found,
            [
                (0, CursorShape::Underline, rgb(255, 255, 255)),
                (2, CursorShape::Block, rgb(255, 0, 0)),
                (4, CursorShape::Bar, rgb(255, 255, 255)),
            ]
        );
    }

    fn focused_cursor_cell(cursor: Quad, mode: CaretMode) -> (CellGrid, Option<Rgb>) {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 0.));
        scene.insert_primitive(cursor);
        scene.finish();
        let (mut grid, carets) = rasterize(&scene, &atlas, 2, 1);
        let color = resolve_carets(
            &mut grid,
            &carets,
            Some(CursorPosition { col: 0, row: 0 }),
            None,
            mode,
        );
        (grid, color)
    }

    #[test]
    fn focused_underline_cursors_hand_their_cell_to_an_underline_terminal_cursor() {
        let cursor = underline_cursor(0., 8., Hsla::white());
        let (grid, color) = focused_cursor_cell(cursor, CaretMode::TerminalCursor);
        assert_eq!(grid.cursor, Some(CursorPosition { col: 0, row: 0 }));
        assert_eq!(grid.cursor_shape, CursorShape::Underline);
        assert_eq!(color, Some(rgb(255, 255, 255)));
        assert_eq!(grid.row_text(0), "a ");
        assert_eq!(underlined_cols(&grid), Vec::<usize>::new());
    }

    #[test]
    fn focused_hollow_cursors_hand_their_cell_to_a_block_terminal_cursor() {
        let cursor = hollow_cursor(0., 8., Hsla::white());
        let (grid, color) = focused_cursor_cell(cursor, CaretMode::TerminalCursor);
        assert_eq!(grid.cursor, Some(CursorPosition { col: 0, row: 0 }));
        assert_eq!(grid.cursor_shape, CursorShape::Block);
        assert_eq!(color, Some(rgb(255, 255, 255)));
        assert_eq!(grid.row_text(0), "a ");
        assert_eq!(tinted_cols(&grid), Vec::<usize>::new());
    }

    #[test]
    fn focused_bars_ask_for_a_bar_terminal_cursor() {
        let cursor = caret_bar(0., Hsla::white());
        let (grid, _) = focused_cursor_cell(cursor, CaretMode::TerminalCursor);
        assert_eq!(grid.cursor, Some(CursorPosition { col: 0, row: 0 }));
        assert_eq!(grid.cursor_shape, CursorShape::Bar);
    }

    #[test]
    fn underlay_carets_all_become_blocks_and_leave_the_terminal_cursor_alone() {
        let white = Hsla::white();
        let grid = resolved_caret_row_in(
            CaretMode::Underlay,
            "abcd",
            &[(0., white), (16., white)],
            &[],
            0,
            None,
        );
        assert_eq!(grid.cursor, None);
        assert_eq!(grid.row_text(0), "abcd");
        for col in [0, 2] {
            let block = grid.cell(col, 0).copied().unwrap();
            assert_eq!((block.bg, block.fg), (rgb(255, 255, 255), Rgb::default()));
        }
        assert_eq!(grid.cell(1, 0).unwrap().bg, Rgb::default());

        let grid = resolved_caret_row_in(
            CaretMode::Underlay,
            "    ",
            &[(0., white)],
            &[],
            3,
            Some(rgb(255, 255, 255)),
        );
        assert_eq!(grid.cursor, None);
        assert_eq!(grid.row_text(0), "    ");
        assert_eq!(grid.cell(0, 0).unwrap().bg, rgb(255, 255, 255));
    }

    #[test]
    fn the_last_caret_painted_on_the_focused_cell_wins() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(underline_cursor(0., 8., Hsla::red()));
        scene.insert_primitive(caret_bar(0., Hsla::white()));
        scene.finish();
        let (mut grid, carets) = rasterize(&scene, &atlas, 2, 1);
        let color = resolve_carets(
            &mut grid,
            &carets,
            Some(CursorPosition { col: 0, row: 0 }),
            None,
            CaretMode::TerminalCursor,
        );
        assert_eq!(color, Some(rgb(255, 255, 255)));
        assert_eq!(grid.cursor_shape, CursorShape::Bar);
    }

    #[test]
    fn extra_underline_and_hollow_cursors_keep_their_own_look() {
        let white = Hsla::white();
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        for (index, ch) in "abcd".chars().enumerate() {
            scene.insert_primitive(glyph_sprite(&atlas, ch, index as f32 * 8.));
        }
        scene.insert_primitive(caret_bar(0., white));
        scene.insert_primitive(underline_cursor(16., 8., white));
        scene.insert_primitive(hollow_cursor(24., 8., white));
        scene.finish();
        let (mut grid, carets) = rasterize(&scene, &atlas, 4, 1);
        resolve_carets(
            &mut grid,
            &carets,
            Some(CursorPosition { col: 0, row: 0 }),
            None,
            CaretMode::TerminalCursor,
        );
        assert_eq!(grid.row_text(0), "abcd");
        assert_eq!(underlined_cols(&grid), [2]);
        assert_eq!(tinted_cols(&grid), [3]);
        assert_eq!(grid.cell(3, 0).unwrap().fg, rgb(255, 255, 255));
    }

    #[test]
    fn underline_cursors_underline_the_text_they_sit_on() {
        let cursor = Hsla::from(gpui::rgb(0x74ade8));
        let grid = cursor_row(&[
            underline_cursor(0., 8., cursor),
            underline_cursor(16., 16., cursor),
            underline_cursor(40., 8., cursor),
        ]);
        assert_eq!(grid.row_text(0), "a 한  ");
        assert_eq!(underlined_cols(&grid), [0, 2, 3, 5]);
        let cursor_rgb = rgb(0x74, 0xad, 0xe8);
        for col in [0, 2, 5] {
            assert_eq!(grid.cell(col, 0).unwrap().underline.rgb(), Some(cursor_rgb));
        }
        assert_eq!(grid.cell(5, 0).unwrap().fg, cursor_rgb);
    }

    #[test]
    fn cursor_underlines_covered_by_later_content_are_hidden() {
        let cursor = Hsla::from(gpui::rgb(0x74ade8));
        let popup = fill_quad(0., 0., 48., 16., Hsla::from(gpui::rgb(0x2f343e)));
        let grid = cursor_row(&[
            underline_cursor(0., 8., cursor),
            hollow_cursor(40., 8., cursor),
            popup,
        ]);
        assert_eq!(grid.row_text(0), "      ");
        assert_eq!(underlined_cols(&grid), Vec::<usize>::new());
        assert!(
            grid.row(0)
                .iter()
                .all(|cell| cell.bg == rgb(0x2f, 0x34, 0x3e))
        );
    }

    #[test]
    fn huge_borders_only_visit_visible_cells() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: scaled_bounds(0., 0., 32., 1e9),
            content_mask: full_mask(),
            border_color: Hsla::white(),
            border_widths: gpui::Edges::all(ScaledPixels(1.)),
            ..Default::default()
        });
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 2).0;
        assert_eq!(grid.row_text(0), "┌──┐");
        assert_eq!(grid.row_text(1), "│  │");
    }

    #[test]
    fn vertical_lines_skip_the_second_half_of_wide_chars() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let mut wide_glyph = glyph_sprite(&atlas, '한', 0.);
        wide_glyph.bounds.size.width = ScaledPixels(16.);
        scene.insert_primitive(wide_glyph);
        scene.insert_primitive(fill_quad(11., 0., 1., 32., Hsla::white()));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 3, 2).0;
        assert_eq!(grid.row_text(0), "한 ");
        assert_eq!(grid.row_text(1), " │ ");
    }

    fn scaled_bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(width), ScaledPixels(height)),
        }
    }

    fn full_mask() -> ContentMask<ScaledPixels> {
        ContentMask {
            bounds: scaled_bounds(0., 0., 10_000., 10_000.),
        }
    }

    fn glyph_tile(atlas: &TuiAtlas, ch: char) -> AtlasTile {
        use gpui::PlatformAtlas as _;
        let params = gpui::RenderGlyphParams {
            font_id: gpui::FontId(0),
            glyph_id: gpui::GlyphId(ch as u32),
            font_size: gpui::px(16.),
            subpixel_variant: Default::default(),
            scale_factor: 1.,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        atlas
            .get_or_insert_with(AtlasKey::Glyph(params), &mut || {
                Ok(Some((
                    Size::new(DevicePixels(8), DevicePixels(16)),
                    std::borrow::Cow::Borrowed(&[][..]),
                )))
            })
            .unwrap()
            .unwrap()
    }

    #[test]
    fn scene_with_quad_and_glyphs_renders_cells() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(0., 16., 32., 16., Hsla::red()));
        for (index, ch) in "hi".chars().enumerate() {
            let mut sprite = glyph_sprite(&atlas, ch, 8. + index as f32 * 8.);
            sprite.bounds.origin.y = ScaledPixels(19.);
            scene.insert_primitive(sprite);
        }
        scene.insert_primitive(fill_quad(8., 16., 2., 16., Hsla::white()));
        scene.finish();

        let (grid, carets) = rasterize(&scene, &atlas, 6, 3);
        assert_eq!(grid.row_text(1), " hi   ");
        assert_eq!(grid.cell(0, 1).unwrap().bg, rgb(255, 0, 0));
        assert_eq!(grid.cell(5, 1).unwrap().bg, rgb(0, 0, 0));
        assert_eq!(grid.cell(1, 1).unwrap().fg, rgb(255, 255, 255));
        assert_eq!(grid.cursor, None);
        assert_eq!(
            caret_summary(&carets),
            [(CursorPosition { col: 1, row: 1 }, false, rgb(255, 255, 255))]
        );
    }

    #[test]
    fn single_row_bars_draw_a_line_and_are_caret_candidates() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(16., 0., 2., 16., Hsla::white()));
        scene.finish();
        let (grid, carets) = rasterize(&scene, &atlas, 4, 1);
        assert_eq!(grid.row_text(0), "  │ ");
        assert_eq!(
            caret_summary(&carets),
            [(CursorPosition { col: 2, row: 0 }, true, rgb(255, 255, 255))]
        );
    }

    fn caret_summary(carets: &[CaretCandidate]) -> Vec<(CursorPosition, bool, Rgb)> {
        carets
            .iter()
            .map(|caret| (caret.cell, caret.drew_bar, caret.color))
            .collect()
    }

    fn caret_bar(x: f32, color: Hsla) -> Quad {
        fill_quad(x, 0., 2., 16., color)
    }

    fn resolved_caret_row(
        text: &str,
        bars: &[(f32, Hsla)],
        covers: &[(f32, Hsla)],
        focused_col: u16,
        last_caret_color: Option<Rgb>,
    ) -> CellGrid {
        resolved_caret_row_in(
            CaretMode::TerminalCursor,
            text,
            bars,
            covers,
            focused_col,
            last_caret_color,
        )
    }

    fn resolved_caret_row_in(
        mode: CaretMode,
        text: &str,
        bars: &[(f32, Hsla)],
        covers: &[(f32, Hsla)],
        focused_col: u16,
        last_caret_color: Option<Rgb>,
    ) -> CellGrid {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        for (index, ch) in text.chars().enumerate() {
            if ch != ' ' {
                scene.insert_primitive(glyph_sprite(&atlas, ch, index as f32 * 8.));
            }
        }
        for (x, color) in bars {
            scene.insert_primitive(caret_bar(*x, *color));
        }
        for (x, color) in covers {
            scene.insert_primitive(fill_quad(*x, 0., 8., 16., *color));
        }
        scene.finish();
        let (mut grid, carets) = rasterize(&scene, &atlas, text.chars().count() as u16, 1);
        resolve_carets(
            &mut grid,
            &carets,
            Some(CursorPosition {
                col: focused_col,
                row: 0,
            }),
            last_caret_color,
            mode,
        );
        grid
    }

    #[test]
    fn vertical_dividers_stay_unbroken_where_a_horizontal_rule_crosses_them() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(0., 16., 40., 1., Hsla::white()));
        scene.insert_primitive(fill_quad(19., 0., 1., 48., Hsla::white()));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 5, 3).0;
        assert_eq!(grid.row_text(0), "  │  ");
        assert_eq!(grid.row_text(1), "──│──");
        assert_eq!(grid.row_text(2), "  │  ");
    }

    #[test]
    fn extra_carets_on_text_become_block_cells_in_the_focused_caret_color() {
        let white = Hsla::white();
        let grid = resolved_caret_row("abcd", &[(0., white), (16., white)], &[], 0, None);
        assert_eq!(grid.cursor, Some(CursorPosition { col: 0, row: 0 }));
        assert_eq!(grid.row_text(0), "abcd");
        let block = grid.cell(2, 0).copied().unwrap();
        assert_eq!((block.bg, block.fg), (rgb(255, 255, 255), Rgb::default()));
        assert_eq!(grid.cell(0, 0).unwrap().bg, Rgb::default());
    }

    #[test]
    fn extra_carets_on_blank_cells_replace_their_bar_with_a_block() {
        let white = Hsla::white();
        let grid = resolved_caret_row("    ", &[(0., white), (16., white)], &[], 0, None);
        assert_eq!(grid.row_text(0), "    ");
        assert_eq!(grid.cell(2, 0).unwrap().bg, rgb(255, 255, 255));
        assert_eq!(grid.cell(0, 0).unwrap().bg, Rgb::default());
    }

    #[test]
    fn one_row_bars_in_other_colors_are_left_alone() {
        let grey = Hsla::from(gpui::rgb(0x808080));
        let grid = resolved_caret_row(
            "a  d",
            &[(0., Hsla::white()), (16., grey), (24., Hsla::red())],
            &[],
            0,
            None,
        );
        assert_eq!(grid.row_text(0), "a │d");
        assert_eq!(grid.cell(2, 0).unwrap().bg, Rgb::default());
        assert_eq!(grid.cell(3, 0).unwrap().bg, Rgb::default());
    }

    #[test]
    fn carets_covered_by_later_content_stay_hidden() {
        let white = Hsla::white();
        let popup = Hsla::from(gpui::rgb(0x2f343e));
        let grid = resolved_caret_row(
            "ab  ",
            &[(0., white), (16., white)],
            &[(16., popup)],
            0,
            None,
        );
        assert_eq!(grid.row_text(0), "ab  ");
        assert_eq!(grid.cell(2, 0).unwrap().bg, rgb(47, 52, 62));
    }

    #[test]
    fn extra_carets_on_wide_chars_cover_both_cells() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 0.));
        let mut wide_glyph = glyph_sprite(&atlas, '한', 16.);
        wide_glyph.bounds.size.width = ScaledPixels(16.);
        scene.insert_primitive(wide_glyph);
        scene.insert_primitive(caret_bar(0., Hsla::white()));
        scene.insert_primitive(caret_bar(24., Hsla::white()));
        scene.finish();
        let (mut grid, carets) = rasterize(&scene, &atlas, 4, 1);
        resolve_carets(
            &mut grid,
            &carets,
            Some(CursorPosition { col: 0, row: 0 }),
            None,
            CaretMode::TerminalCursor,
        );
        assert_eq!(grid.row_text(0), "a 한");
        assert_eq!(grid.cell(2, 0).unwrap().bg, rgb(255, 255, 255));
        let continuation = grid.cell(3, 0).copied().unwrap();
        assert_eq!(continuation.bg, rgb(255, 255, 255));
        assert!(continuation.is_wide_continuation());
    }

    #[test]
    fn no_blocks_without_a_matching_focused_caret() {
        let white = Hsla::white();
        let grid = resolved_caret_row("abcd", &[(0., white), (16., white)], &[], 3, None);
        assert_eq!(grid.cursor, None);
        assert!(grid.row(0).iter().all(|cell| cell.bg == Rgb::default()));
    }

    #[test]
    fn extra_carets_stay_blocks_while_the_focused_caret_is_off_screen() {
        let white = Hsla::white();
        let grid = resolved_caret_row(
            "abcd",
            &[(0., white), (16., white)],
            &[],
            3,
            Some(rgb(255, 255, 255)),
        );
        assert_eq!(grid.cursor, None);
        assert_eq!(grid.cell(0, 0).unwrap().bg, rgb(255, 255, 255));
        assert_eq!(grid.cell(2, 0).unwrap().bg, rgb(255, 255, 255));
        assert_eq!(grid.cell(1, 0).unwrap().bg, Rgb::default());
    }

    fn glyph_sprite(atlas: &TuiAtlas, ch: char, x: f32) -> MonochromeSprite {
        MonochromeSprite {
            order: 0,
            animation: gpui::SpriteAnimationId::NONE,
            bounds: scaled_bounds(x, 3., 8., 16.),
            content_mask: full_mask(),
            color: Hsla::white(),
            tile: glyph_tile(atlas, ch),
            transformation: gpui::TransformationMatrix::unit(),
        }
    }

    #[test]
    fn small_gaps_between_text_runs_keep_a_blank_cell() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let name_start = 13.;
        let path_start = name_start + 16. + 2.5;
        let glyphs = [
            ('d', path_start + 8.),
            ('b', name_start + 8.),
            ('c', path_start),
            ('a', name_start),
        ];
        for (ch, x) in glyphs {
            scene.insert_primitive(glyph_sprite(&atlas, ch, x));
        }
        scene.finish();
        let grid = rasterize(&scene, &atlas, 8, 1).0;
        assert_eq!(grid.row_text(0), "  ab cd ");
    }

    #[test]
    fn icons_and_labels_in_different_layers_keep_a_gap() {
        use gpui::PlatformAtlas as _;
        let atlas = TuiAtlas::default();
        let icon_tile = atlas
            .get_or_insert_with(
                AtlasKey::Svg(gpui::RenderSvgParams {
                    path: "icons/chevron_right.svg".into(),
                    size: Size::new(DevicePixels(9), DevicePixels(9)),
                }),
                &mut || Ok(None),
            )
            .unwrap()
            .unwrap();
        let mut scene = Scene::default();
        scene.push_layer();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 19.5));
        scene.pop_layer();
        scene.insert_primitive(Quad {
            bounds: scaled_bounds(0., 0., 64., 16.),
            content_mask: full_mask(),
            ..Default::default()
        });
        scene.insert_primitive(MonochromeSprite {
            order: 0,
            animation: gpui::SpriteAnimationId::NONE,
            bounds: scaled_bounds(8., 4., 9., 9.),
            content_mask: full_mask(),
            color: Hsla::white(),
            tile: icon_tile,
            transformation: gpui::TransformationMatrix::unit(),
        });
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), " ▸ a  ");
    }

    #[test]
    fn contiguous_runs_stay_adjacent() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        for (index, ch) in "abcd".chars().enumerate() {
            scene.insert_primitive(glyph_sprite(&atlas, ch, 5. + index as f32 * 8.));
        }
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), " abcd ");
    }

    #[test]
    fn box_edges_that_share_a_row_with_text_keep_only_their_corners() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(Quad {
            bounds: scaled_bounds(0., 0., 48., 32.),
            content_mask: full_mask(),
            border_color: Hsla::white(),
            border_widths: gpui::Edges::all(ScaledPixels(1.)),
            ..Default::default()
        });
        scene.push_layer();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 16.));
        scene.pop_layer();
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 2).0;
        assert_eq!(grid.row_text(0), "┌ a  ┐");
        assert_eq!(grid.row_text(1), "└────┘");
    }

    #[test]
    fn rules_that_share_a_row_with_text_are_removed() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(0., 7., 48., 1., Hsla::white()));
        scene.push_layer();
        scene.insert_primitive(glyph_sprite(&atlas, 'a', 0.));
        scene.pop_layer();
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), "a     ");

        let mut scene = Scene::default();
        scene.insert_primitive(fill_quad(0., 7., 48., 1., Hsla::white()));
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), "──────");
    }

    #[test]
    fn content_mask_clips_glyphs() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let mask = ContentMask {
            bounds: scaled_bounds(0., 0., 8., 16.),
        };
        for (index, ch) in "ab".chars().enumerate() {
            let mut sprite = glyph_sprite(&atlas, ch, index as f32 * 8.);
            sprite.content_mask = mask;
            scene.insert_primitive(sprite);
        }
        scene.finish();
        let grid = rasterize(&scene, &atlas, 4, 1).0;
        assert_eq!(grid.row_text(0), "a   ");
    }

    #[test]
    fn overlapping_lines_on_one_row_keep_their_own_columns() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let mut scrolled = glyph_sprite(&atlas, 'x', 10.);
        scrolled.bounds.origin.y = ScaledPixels(-2.);
        scene.insert_primitive(scrolled);
        scene.push_layer();
        for (index, ch) in "zed".chars().enumerate() {
            scene.insert_primitive(glyph_sprite(&atlas, ch, 19. + index as f32 * 8.));
        }
        scene.pop_layer();
        scene.finish();
        let grid = rasterize(&scene, &atlas, 6, 1).0;
        assert_eq!(grid.row_text(0), " xzed ");
    }

    #[test]
    fn partly_hidden_glyphs_do_not_spill_into_the_row_above() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        let list = ContentMask {
            bounds: scaled_bounds(0., 12., 16., 40.),
        };
        for (ch, y) in [('a', 6.), ('b', 20.)] {
            let mut sprite = glyph_sprite(&atlas, ch, 0.);
            sprite.bounds.origin.y = ScaledPixels(y);
            sprite.content_mask = list;
            scene.insert_primitive(sprite);
        }
        scene.finish();
        let grid = rasterize(&scene, &atlas, 2, 2).0;
        assert_eq!(grid.row_text(0), "  ");
        assert_eq!(grid.row_text(1), "b ");
    }

    #[test]
    fn opaque_quads_hide_text_below() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(glyph_sprite(&atlas, 'x', 0.));
        scene.push_layer();
        scene.insert_primitive(fill_quad(0., 0., 16., 16., Hsla::black()));
        scene.pop_layer();
        scene.finish();
        let grid = rasterize(&scene, &atlas, 2, 1).0;
        assert_eq!(grid.row_text(0), "  ");
    }

    #[test]
    fn unused_texture_ids_are_ignored() {
        let atlas = TuiAtlas::default();
        let mut scene = Scene::default();
        scene.insert_primitive(MonochromeSprite {
            order: 0,
            animation: gpui::SpriteAnimationId::NONE,
            bounds: scaled_bounds(0., 0., 8., 16.),
            content_mask: full_mask(),
            color: Hsla::white(),
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: gpui::TileId(999),
                padding: 0,
                bounds: Default::default(),
            },
            transformation: gpui::TransformationMatrix::unit(),
        });
        scene.finish();
        let grid = rasterize(&scene, &atlas, 2, 1).0;
        assert_eq!(grid.row_text(0), "  ");
    }
}
