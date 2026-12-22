// Modified by Longbridge for gpui-fast.
//! Tests of what centred and right-aligned text answers about a point or an
//! index; see [`crate::fast::text_align`].

use crate::{
    AnyWindowHandle, AppContext as _, Context, CursorStyle, InteractiveText, IntoElement,
    Modifiers, MouseMoveEvent, ParentElement as _, Pixels, PlatformInput, Point, Render,
    Styled as _, StyledText, TestAppContext, TextAlign, TextLayout, Window, div, point, px,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// How wide the test platform's shaper makes a glyph at 10px.
const GLYPH: f32 = 6.;
const ROW: f32 = 20.;
const LEFT: f32 = 30.;
const TOP: f32 = 40.;
/// Ten glyphs.
const COLUMN: f32 = 60.;

struct Page {
    text: &'static str,
    align: TextAlign,
    link: Range<usize>,
    layout: Rc<RefCell<TextLayout>>,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let styled = StyledText::new(self.text);
        *self.layout.borrow_mut() = styled.layout().clone();
        let text =
            InteractiveText::new("text", styled).on_click(vec![self.link.clone()], |_, _, _| {});
        let column = div()
            .w(px(COLUMN))
            .text_size(px(10.))
            .line_height(px(ROW))
            .text_align(self.align)
            .child(text);
        div().size_full().pl(px(LEFT)).pt(px(TOP)).child(column)
    }
}

fn show(
    cx: &mut TestAppContext,
    text: &'static str,
    align: TextAlign,
    link: Range<usize>,
) -> (AnyWindowHandle, TextLayout) {
    let layout = Rc::new(RefCell::new(TextLayout::default()));
    let window = cx.add_window({
        let layout = layout.clone();
        move |_, _| Page {
            text,
            align,
            link,
            layout,
        }
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.set_owns_pointer(true);
        window.draw(cx).clear(cx);
    })
    .unwrap();
    let layout = layout.borrow().clone();
    (window.into(), layout)
}

/// `x` from the column's left edge, in the middle of row `row`.
fn at(x: f32, row: usize) -> Point<Pixels> {
    point(px(LEFT + x), px(TOP + (row as f32 + 0.5) * ROW))
}

/// Each row's first index and where it is painted from the column's left.
fn check_rows(layout: &TextLayout, rows: &[(usize, f32)]) {
    for (row, &(index, left)) in rows.iter().enumerate() {
        assert_eq!(
            layout.index_for_position(at(left + 0.5 * GLYPH, row)),
            Ok(index),
            "the first glyph of row {row}"
        );
        assert_eq!(
            layout.index_for_position(at(left + 1.5 * GLYPH, row)),
            Ok(index + 1),
            "the second glyph of row {row}"
        );
        // An index where a row wraps answers for the end of the row above.
        assert_eq!(
            layout.position_for_index(index + 1),
            Some(point(px(LEFT + left + GLYPH), px(TOP + row as f32 * ROW))),
            "the second glyph of row {row}"
        );
        if left > 0. {
            assert_eq!(
                layout.index_for_position(at(left - 1., row)),
                Err(index),
                "left of row {row}"
            );
        }
    }
}

#[test]
fn centred_rows_answer_where_they_are_painted() {
    let mut cx = TestAppContext::single();
    // Rows "abcdef " (42px) and "ghijkl" (36px), then the line "mn" (12px).
    let (_, layout) = show(&mut cx, "abcdef ghijkl\nmn", TextAlign::Center, 0..1);
    check_rows(&layout, &[(0, 9.), (7, 12.), (14, 24.)]);
}

#[test]
fn right_aligned_rows_answer_where_they_are_painted() {
    let mut cx = TestAppContext::single();
    let (_, layout) = show(&mut cx, "abcdef ghijkl\nmn", TextAlign::Right, 0..1);
    check_rows(&layout, &[(0, 18.), (7, 24.), (14, 48.)]);
}

#[test]
fn left_aligned_rows_begin_at_the_left() {
    let mut cx = TestAppContext::single();
    let (_, layout) = show(&mut cx, "abcdef ghijkl\nmn", TextAlign::Left, 0..1);
    check_rows(&layout, &[(0, 0.), (7, 0.), (14, 0.)]);
}

/// The space hanging past a row that its word fills does not shift the word.
#[test]
fn a_hanging_space_does_not_shift_its_row() {
    for align in [TextAlign::Center, TextAlign::Right] {
        let mut cx = TestAppContext::single();
        let (_, layout) = show(&mut cx, "abcdefghij klmnopqrst", align, 0..1);
        check_rows(&layout, &[(0, 0.), (11, 0.)]);
    }
}

#[test]
fn the_hand_shows_over_a_centred_link() {
    let mut cx = TestAppContext::single();
    // "Ja" is painted from 24 to 36.
    let (window, _) = show(&mut cx, "Ja", TextAlign::Center, 0..2);
    for (x, expected) in [
        (3., false),
        (20., false),
        (26., true),
        (34., true),
        (40., false),
    ] {
        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: at(x, 0),
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
        })
        .unwrap();
        let hand = cx.test_platform().active_cursor_style() == CursorStyle::PointingHand;
        assert_eq!(hand, expected, "the hand at {x}");
    }
}
