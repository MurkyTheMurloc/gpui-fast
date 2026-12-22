// Modified by Longbridge for gpui-fast.
//! Where the rows of centred and right-aligned text are, for whoever asks a
//! text's layout about a point or an index.
//!
//! Painting shifts every row of such a text into its box. Upstream's
//! `TextLayout::index_for_position` and `position_for_index` answer as if each
//! row began at the box's left edge, so a click on a centred word finds another
//! character, or none. The text keeps the alignment it was prepainted with
//! beside its bounds, and the two methods undo the shift through here.

use crate::{
    LineLayout, Pixels, Point, TextAlign, TextLayoutInner, WrapBoundary, WrappedLineLayout, point,
};

/// How far a row `width` wide is shifted within `align_width`.
pub(crate) fn shift(width: Pixels, align_width: Pixels, align: TextAlign) -> Pixels {
    match align {
        TextAlign::Left => Pixels::ZERO,
        TextAlign::Center => (align_width - width) / 2.,
        TextAlign::Right => align_width - width,
    }
}

/// The width a row is aligned by. A row that ends at a wrap (`wraps`) is only
/// wider than the text wraps at because of the spaces hanging past its end
/// ([`crate::fast::wrap::spaces_hang`]), which must not push its words out of
/// the box.
pub(crate) fn row_width(width: Pixels, align_width: Pixels, wraps: bool) -> Pixels {
    if wraps { width.min(align_width) } else { width }
}

/// How far painting shifts row `row` of `line` within `align_width`; zero below
/// its last row.
fn row_shift(
    line: &WrappedLineLayout,
    row: usize,
    align: TextAlign,
    align_width: Pixels,
) -> Pixels {
    let layout: &LineLayout = &line.unwrapped_layout;
    let boundaries = &line.wrap_boundaries;
    if align == TextAlign::Left || row > boundaries.len() {
        return Pixels::ZERO;
    }
    if !layout.reads_left_to_right() {
        let lines = layout.bidi_lines(boundaries).lines;
        return lines
            .get(row)
            .map_or(Pixels::ZERO, |&(_, width)| shift(width, align_width, align));
    }
    let x = |boundary: &WrapBoundary| {
        layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix]
            .position
            .x
    };
    let start = match row {
        0 => Pixels::ZERO,
        row => x(&boundaries[row - 1]),
    };
    let next = boundaries.get(row);
    let width = next.map_or(layout.width, x) - start;
    shift(
        row_width(width, align_width, next.is_some()),
        align_width,
        align,
    )
}

fn align_width(text: &TextLayoutInner) -> Pixels {
    text.bounds.map_or(Pixels::ZERO, |bounds| bounds.size.width)
}

/// `position`, from the top left of `line`'s box, as the line's own layout
/// counts it: with every row beginning at zero.
pub(crate) fn to_line(
    text: &TextLayoutInner,
    line: &WrappedLineLayout,
    position: Point<Pixels>,
) -> Point<Pixels> {
    // The row `WrappedLineLayout::index_for_position` takes the point for.
    let row = (position.y / text.line_height) as usize;
    let shift = row_shift(line, row, text.fast_align, align_width(text));
    point(position.x - shift, position.y)
}

/// The other way round: `position`, the top of a row in `line`'s own layout,
/// as it is painted, from the top left of the line's box.
pub(crate) fn from_line(
    text: &TextLayoutInner,
    line: &WrappedLineLayout,
    position: Point<Pixels>,
) -> Point<Pixels> {
    let row = (position.y / text.line_height).round() as usize;
    let shift = row_shift(line, row, text.fast_align, align_width(text));
    point(position.x + shift, position.y)
}
