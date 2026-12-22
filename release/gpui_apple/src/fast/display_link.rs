// Modified by Longbridge for gpui-fast.
//! Invalidating a window's `CAMetalDisplayLink` while CoreAnimation may be dispatching
//! display link updates.
//!
//! A window closed while it draws drops its frame source from inside one of its link's
//! updates. Invalidating the link there frees the item CoreAnimation is still dispatching,
//! which it reads again once the update returns
//! (`CA::Display::MetalLinkItem::needs_update_link`, `EXC_BAD_ACCESS`): every app that closed
//! a window from a frame crashed on macOS 14+. CoreAnimation dispatches every link's items
//! in one pass, so this holds for a window closed from another window's update too.

use std::cell::Cell;

use objc2::{msg_send, runtime::AnyObject, sel};
use objc2_quartz_core::CAMetalDisplayLink;

thread_local! {
    /// How many display link updates are running on this thread.
    static UPDATING: Cell<u32> = const { Cell::new(0) };
}

/// Runs a display link update, noting that one is running.
pub(crate) fn run_update(update: impl FnOnce()) {
    UPDATING.set(UPDATING.get() + 1);
    update();
    UPDATING.set(UPDATING.get() - 1);
}

/// Invalidates `link` at once, or, during a display link update, pauses it and invalidates it
/// on the run loop's next pass. `performSelector` keeps it alive until then, and with its
/// delegate gone it updates nothing meanwhile. Outside an update the link leaves its layer at
/// once, so a synchronous draw right after still gets the layer's drawables.
pub(crate) fn invalidate(link: &CAMetalDisplayLink) {
    if UPDATING.get() == 0 {
        link.invalidate();
        return;
    }
    link.setPaused(true);
    // SAFETY: `invalidate` takes no argument and returns nothing; the run loop retains
    // `link` until it performs it.
    unsafe {
        let _: () = msg_send![
            link,
            performSelector: sel!(invalidate),
            withObject: std::ptr::null::<AnyObject>(),
            afterDelay: 0.0f64
        ];
    }
}
