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

#[cfg(test)]
mod tests {
    use super::release_unused_chunks;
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
