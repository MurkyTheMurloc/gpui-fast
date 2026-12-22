// Modified by Longbridge for gpui-fast.
//! What a window lets go of once it has gone idle.
//!
//! A window keeps the room its busiest frame needed: arena chunks, the
//! vectors a scene is built in, its scroll layers' painted content, and the
//! paths it stroked. [`release`] runs where the window already releases its
//! renderer's idle GPU memory (`Window::arm_idle_gpu_release`, a few seconds
//! after its last present), and frees what the next frame can build again.

use crate::{App, Arena, Scene, Window};

/// Frees what `window` keeps only to draw its next frame faster: the first
/// frame after costs a little more, as each is built again.
pub(crate) fn release(window: &mut Window, cx: &mut App) {
    crate::fast::rounded_clip_scene::release_spares(&mut window.next_frame.scene);
    crate::fast::rounded_clip_scene::release_spares(&mut window.rendered_frame.scene);
    shrink_cleared_scene(&mut window.next_frame.scene);
    // As a resize does: the next frame paints the scroll containers afresh.
    // A layer whose content scrolled since it was painted stays: the frame
    // holds its listeners where they were then, for the next press to
    // rebuild (`fast::layers::input::before_dispatch`).
    window
        .fast_layers
        .layers
        .retain(|_, layer| layer.input.stale != crate::Point::default());
    // ponytail: the path cache is the thread's, shared by every window; per window if an app
    // keeps one window drawing charts while another sits idle.
    crate::fast::path_cache::clear();
    if let Ok(mut arena) = cx.element_arena.try_borrow_mut() {
        release_unused_chunks(&mut arena);
    }
    release_unused_chunks(&mut cx.event_arena);
}

/// Frees the vectors of `scene`, which the window cleared after drawing its
/// last frame, keeping what the next frame orders its primitives by.
fn shrink_cleared_scene(scene: &mut Scene) {
    fn free<T>(items: &mut Vec<T>) {
        if items.is_empty() {
            *items = Vec::new();
        }
    }
    free(&mut scene.paint_operations);
    free(&mut scene.shadows);
    free(&mut scene.backdrops);
    free(&mut scene.effects);
    free(&mut scene.quads);
    free(&mut scene.shaders);
    free(&mut scene.paths);
    free(&mut scene.underlines);
    free(&mut scene.monochrome_sprites);
    free(&mut scene.subpixel_sprites);
    free(&mut scene.polychrome_sprites);
    free(&mut scene.surfaces);
    free(&mut scene.native_views);
    free(&mut scene.animations);
    crate::fast::scene::SortScratch::release(&mut scene.sort_scratch);
}

/// Frees the chunks past the one `arena` allocates in, which a frame bigger
/// than the arena's first chunk added and every frame since has left unused.
fn release_unused_chunks(arena: &mut Arena) {
    arena.chunks.truncate(arena.current_chunk_index + 1);
}

/// How many frames an element arena keeps the chunks its biggest frame among
/// them needed: a window drawing every frame never goes idle.
const ARENA_FRAMES: u32 = 120;

/// The most chunks a frame used since an element arena last let go of
/// chunks, and how many frames that was.
#[derive(Default)]
pub(crate) struct ArenaPeak {
    chunks: usize,
    frames: u32,
}

/// Clears the element arena after a frame, as `Arena::clear` does, and ends
/// the frame for what keeps state across frames: the path caches turn their
/// generations, and every [`ARENA_FRAMES`] frames the arena frees the chunks
/// none of them used, which one big frame (the first, which builds every
/// view) added and the frames since have not needed.
pub(crate) fn clear_element_arena(arena: &mut Arena) {
    if arena.scope_depth > 0 {
        // Deferred: an enclosing draw still holds the arena, and ends the frame.
        arena.clear();
        return;
    }
    let used = arena.current_chunk_index + 1;
    arena.clear();
    // Another App's draw on this thread may enclose this one; its frame, and
    // the path caches' (the thread's), end when it does.
    if !crate::window::draw_in_progress() {
        crate::fast::path_cache::end_frame();
    }
    let peak = &mut arena.fast_peak;
    peak.chunks = peak.chunks.max(used);
    peak.frames += 1;
    if peak.frames >= ARENA_FRAMES {
        let keep = peak.chunks;
        arena.fast_peak = ArenaPeak::default();
        arena.chunks.truncate(keep);
    }
}

#[cfg(test)]
mod tests {
    use super::{ARENA_FRAMES, clear_element_arena, release_unused_chunks};
    use crate::{Arena, Context, IntoElement, ParentElement, Render, Styled, Window, div, px};

    #[test]
    fn a_cleared_arena_lets_go_of_the_chunks_a_big_frame_added() {
        let mut arena = Arena::new(1024);
        for _ in 0..64 {
            arena.alloc(|| [0u8; 256]);
        }
        assert!(arena.capacity() > 1024);
        arena.clear();
        release_unused_chunks(&mut arena);
        assert_eq!(arena.capacity(), 1024);
        // It grows again for the next big frame.
        for _ in 0..64 {
            arena.alloc(|| [0u8; 256]);
        }
        assert!(arena.capacity() > 1024);
    }

    /// Allocates `kib` KiB in `arena` as a frame would, then clears it.
    fn frame(arena: &mut Arena, kib: usize) {
        for _ in 0..kib * 4 {
            arena.alloc(|| [0u8; 256]);
        }
        clear_element_arena(arena);
    }

    #[test]
    fn a_busy_arena_lets_go_of_the_chunks_only_its_first_frame_needed() {
        let mut arena = Arena::new(1024);
        frame(&mut arena, 16);
        let grown = arena.capacity();
        // The big frame counts among the first frames: the chunks go once
        // a whole run of frames has not needed them.
        for _ in 0..2 * ARENA_FRAMES {
            frame(&mut arena, 3);
        }
        assert!(
            arena.capacity() < grown / 2,
            "{} of {grown}",
            arena.capacity()
        );
        assert!(arena.capacity() >= 3 * 1024, "keeps what the frames use");
    }

    #[test]
    fn an_arena_keeps_the_chunks_a_frame_every_so_often_needs() {
        let mut arena = Arena::new(1024);
        frame(&mut arena, 16);
        let grown = arena.capacity();
        for i in 0..3 * ARENA_FRAMES {
            frame(&mut arena, if i % 12 == 0 { 16 } else { 1 });
        }
        assert_eq!(arena.capacity(), grown);
    }

    #[test]
    fn each_arena_counts_its_own_frames() {
        let (mut a, mut b) = (Arena::new(1024), Arena::new(1024));
        frame(&mut a, 16);
        let grown = a.capacity();
        // Frames of the two arenas in turn: every ARENA_FRAMES-th is b's.
        for _ in 0..4 * ARENA_FRAMES {
            frame(&mut b, 1);
            frame(&mut a, 1);
        }
        assert!(a.capacity() < grown, "{} of {grown}", a.capacity());
    }

    #[test]
    fn a_clear_deferred_by_an_enclosing_draw_is_no_frame() {
        let mut arena = Arena::new(1024);
        frame(&mut arena, 8);
        let grown = arena.capacity();
        // A run that ends having needed every chunk, then one short of a run
        // of small frames.
        for _ in 0..ARENA_FRAMES - 1 {
            frame(&mut arena, 1);
        }
        for _ in 0..ARENA_FRAMES - 1 {
            frame(&mut arena, 1);
        }
        arena.begin_scope();
        arena.alloc(|| [0u8; 256]);
        clear_element_arena(&mut arena);
        assert_eq!(
            arena.capacity(),
            grown,
            "an enclosing draw still holds the arena"
        );
        arena.end_scope();
    }

    /// Another App's draw nested in this one's ends no frame: the path caches
    /// are the thread's, and this draw has yet to ask for its shapes.
    #[test]
    fn a_draw_nested_in_another_ends_no_frame() {
        let outer = std::cell::RefCell::new(Arena::new(1024));
        let mut inner = Arena::new(1024);
        let ended = || crate::fast::path_cache::FRAMES_ENDED.with(|ended| ended.get());
        let before = ended();
        let drawing = crate::window::ElementArenaScope::enter(&outer);
        frame(&mut inner, 1);
        assert_eq!(ended(), before, "the outer draw is not over");
        // The outer draw's own clear would follow; this test has no App.
        let _ = drawing.exit(&outer);
        frame(&mut inner, 1);
        assert_eq!(ended(), before + 1);
    }

    #[crate::test]
    fn an_idle_window_frees_its_frame_buffers_and_draws_the_same_after(
        cx: &mut crate::TestAppContext,
    ) {
        struct Grid;
        impl Render for Grid {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .flex_wrap()
                    .children((0..200).map(|i| div().size(px(4.)).bg(crate::rgb(i as u32 * 997))))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Grid);
        let draw = |cx: &mut crate::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.painted_quads().len()
            })
        };
        let before = draw(cx);
        assert_eq!(before, 200);
        cx.update(|window, cx| {
            assert!(
                window.next_frame.scene.quads.is_empty(),
                "the window cleared it"
            );
            assert!(window.next_frame.scene.quads.capacity() > 0);
            super::release(window, cx);
            assert_eq!(window.next_frame.scene.quads.capacity(), 0);
            assert!(window.fast_layers.layers.is_empty());
        });
        cx.update(|window, _| window.refresh());
        assert_eq!(draw(cx), before);
    }
}
