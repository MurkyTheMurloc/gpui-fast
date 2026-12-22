// Modified by Longbridge for gpui-fast.
//! Tests of where rows of shaped text end; see [`crate::fast::wrap`].

use crate::{TestAppContext, font, px};

/// How wide the test platform's shaper makes a glyph at 10px.
const GLYPH: f32 = 6.;

/// The rows `text` wraps into in a column `columns` glyphs wide.
fn rows(text: &'static str, columns: usize) -> Vec<&'static str> {
    let cx = TestAppContext::single();
    let run = crate::TextRun {
        len: text.len(),
        font: font("Test"),
        color: crate::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let width = px(columns as f32 * GLYPH + 0.5);
    let system = crate::WindowTextSystem::new(cx.text_system().clone());
    let lines = system
        .shape_text(text.into(), px(10.), &[run], Some(width), None)
        .unwrap();
    let line = &lines[0];
    let mut cuts = vec![0];
    cuts.extend(line.wrap_boundaries().iter().map(|boundary| {
        line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
    }));
    cuts.push(text.len());
    cuts.windows(2).map(|cut| &text[cut[0]..cut[1]]).collect()
}

#[test]
fn a_space_after_a_word_that_fills_a_row_stays_on_it() {
    assert_eq!(
        rows("aaaaaaaaaaaaaaaaaaaa muss bis", 10),
        ["aaaaaaaaaa", "aaaaaaaaaa ", "muss bis"]
    );
}

#[test]
fn a_word_that_just_fits_stays_on_its_row() {
    assert_eq!(rows("xx abc gh", 6), ["xx abc ", "gh"]);
    assert_eq!(rows("abcdef gh", 6), ["abcdef ", "gh"]);
}

#[test]
fn several_spaces_hang_together() {
    assert_eq!(rows("abcdef     gh", 6), ["abcdef     ", "gh"]);
}

#[test]
fn spaces_at_the_end_of_the_text_take_no_row_of_their_own() {
    assert_eq!(rows("abcdef  ", 6), ["abcdef  "]);
}
