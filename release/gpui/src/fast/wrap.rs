// Modified by Longbridge for gpui-fast.
//! Where a row of shaped text ends when a space does not fit on it.

use crate::LineLayout;

/// Whether a space that does not fit on its row of `layout` hangs past the
/// row's end, as in CSS (`white-space: normal`). Upstream wraps at it, which
/// begins the next row with a space, so that row looks indented, and moves a
/// word that just fits down a row for the sake of the space after it.
///
/// Text holding right-to-left runs keeps upstream's wrapping: the space at the
/// end of such a row sits at its left, where hanging would push the words out
/// at the right.
pub(crate) fn spaces_hang(layout: &LineLayout) -> bool {
    layout.reads_left_to_right()
}
