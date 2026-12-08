//! A memory budget for the images `img` loads without an image cache.
//!
//! Upstream keeps every image such an `img` loads, decoded, in the app's asset
//! cache and in each window's sprite atlas until something calls
//! `remove_asset` for it, which nothing in GPUI does. An app that scrolls
//! through thousands of images holds every one it has shown. This keeps the
//! images loaded that way under [`BUDGET_BYTES`]: past it, the ones used
//! longest ago go, down to three quarters of the budget.
//!
//! An image only goes when nothing draws it any more. Views replay what they
//! painted the frame before without painting their images again, and scroll
//! layers keep what their rows painted, so an image can be on screen long
//! after its element last asked for it: one whose atlas tile any retained
//! scene still draws stays, as does one asked for within [`RECENT`], which a
//! frame may not have drawn yet. An image that goes is loaded again the next
//! time an element asks for it.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use collections::{FxHashMap, FxHashSet};

use crate::{
    App, AtlasKey, ImageCacheError, ImgResourceLoader, PlatformAtlas, Primitive, RenderImage,
    RenderImageParams, Resource, Scene, Window,
};

/// How many bytes of decoded images loaded without an image cache are kept.
// ponytail: one budget for the app; per-window or configurable when an app needs it.
pub(crate) const BUDGET_BYTES: usize = 256 << 20;

/// How long after an element last asked for an image it is kept regardless.
pub(crate) const RECENT: Duration = Duration::from_secs(2);

/// The images loaded without an image cache, by the resource they came from.
pub(crate) struct ImageBudget {
    entries: FxHashMap<Resource, Entry>,
    bytes: usize,
    tick: u64,
    /// [`BUDGET_BYTES`], or less in tests.
    pub(crate) budget: usize,
}

impl Default for ImageBudget {
    fn default() -> Self {
        Self {
            entries: FxHashMap::default(),
            bytes: 0,
            tick: 0,
            budget: BUDGET_BYTES,
        }
    }
}

struct Entry {
    image: Arc<RenderImage>,
    bytes: usize,
    /// Orders uses: the entry used longest ago has the lowest.
    last_use: u64,
    used_at: Instant,
}

impl ImageBudget {
    /// Notes that an element asked for `image`, loaded from `resource`, at
    /// `now`. Returns whether the images kept are now over `budget`.
    pub(crate) fn note(
        &mut self,
        resource: &Resource,
        image: &Arc<RenderImage>,
        now: Instant,
        budget: usize,
    ) -> bool {
        self.tick += 1;
        match self.entries.get_mut(resource) {
            Some(entry) if Arc::ptr_eq(&entry.image, image) => {
                entry.last_use = self.tick;
                entry.used_at = now;
            }
            _ => {
                let bytes = image_bytes(image);
                let entry = Entry {
                    image: image.clone(),
                    bytes,
                    last_use: self.tick,
                    used_at: now,
                };
                if let Some(replaced) = self.entries.insert(resource.clone(), entry) {
                    self.bytes -= replaced.bytes;
                }
                self.bytes += bytes;
            }
        }
        self.bytes > budget
    }

    /// Takes out the images used longest ago, until those kept fit in three
    /// quarters of `budget`, passing over any used since `now - RECENT` or
    /// that `in_use` says something still draws.
    pub(crate) fn take_victims(
        &mut self,
        budget: usize,
        now: Instant,
        mut in_use: impl FnMut(&RenderImage) -> bool,
    ) -> Vec<(Resource, Arc<RenderImage>)> {
        let target = budget / 4 * 3;
        let mut by_age: Vec<(u64, &Resource)> = self
            .entries
            .iter()
            .map(|(resource, entry)| (entry.last_use, resource))
            .collect();
        by_age.sort_unstable_by_key(|(last_use, _)| *last_use);
        let mut chosen = Vec::new();
        let mut bytes = self.bytes;
        for (_, resource) in by_age {
            if bytes <= target {
                break;
            }
            let entry = &self.entries[resource];
            if now.duration_since(entry.used_at) < RECENT || in_use(&entry.image) {
                continue;
            }
            bytes -= entry.bytes;
            chosen.push(resource.clone());
        }
        chosen
            .into_iter()
            .map(|resource| {
                let entry = self.entries.remove(&resource).expect("chosen from entries");
                self.bytes -= entry.bytes;
                (resource, entry.image)
            })
            .collect()
    }

    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.bytes
    }
}

fn image_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|frame| image.as_bytes(frame))
        .map(<[u8]>::len)
        .sum()
}

/// Loads `resource` as `img` does without an image cache (`use_asset` when
/// `subscribe`, else `get_asset`), keeping what such images hold under the budget.
pub(crate) fn load(
    resource: &Resource,
    subscribe: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    let result = if subscribe {
        window.use_asset::<ImgResourceLoader>(resource, cx)
    } else {
        window.get_asset::<ImgResourceLoader>(resource, cx)
    };
    if let Some(Ok(image)) = &result {
        let now = cx.background_executor().now();
        let budget = cx.fast_images.budget;
        if cx.fast_images.note(resource, image, now, budget) {
            evict(now, budget, window, cx);
        }
    }
    result
}

fn evict(now: Instant, budget: usize, window: &mut Window, cx: &mut App) {
    // What each window's retained scenes draw from its atlas. The window being
    // drawn is out of `cx.windows` while it is.
    let mut drawn = vec![(window.sprite_atlas.clone(), tiles_drawn(window))];
    drawn.extend(
        cx.windows
            .values()
            .flatten()
            .map(|other| (other.sprite_atlas.clone(), tiles_drawn(other))),
    );
    let victims = cx
        .fast_images
        .take_victims(budget, now, |image| drawn_anywhere(image, &drawn));
    for (resource, image) in victims {
        cx.remove_asset::<ImgResourceLoader>(&resource);
        cx.drop_image(image, Some(window));
    }
}

/// An atlas tile: its texture's index and its id in it.
type TileKey = (u32, u32);

fn drawn_anywhere(image: &RenderImage, drawn: &[(Arc<dyn PlatformAtlas>, FxHashSet<TileKey>)]) -> bool {
    drawn.iter().any(|(atlas, tiles)| {
        (0..image.frame_count()).any(|frame_index| {
            let key: AtlasKey = RenderImageParams {
                image_id: image.id,
                frame_index,
            }
            .into();
            // A builder that builds nothing looks the tile up without adding one.
            matches!(
                atlas.get_or_insert_with(key, &mut || Ok(None)),
                Ok(Some(tile)) if tiles.contains(&(tile.texture_id.index, tile.tile_id.0))
            )
        })
    })
}

/// The polychrome tiles every scene `window` keeps may draw: both frames', and
/// what its scroll layers hold.
fn tiles_drawn(window: &Window) -> FxHashSet<TileKey> {
    let mut tiles = FxHashSet::default();
    collect_tiles(&window.rendered_frame.scene, &mut tiles);
    collect_tiles(&window.next_frame.scene, &mut tiles);
    for layer in window.fast_layers.layers.values() {
        if let Some(record) = &layer.record {
            for scene in record.content.part_scenes() {
                collect_tiles(scene, &mut tiles);
            }
        }
        layer.rows.for_each_drawn(&mut |scene, overlay| {
            if let Some(scene) = scene {
                collect_tiles(scene, &mut tiles);
            }
            collect_primitive_tiles(overlay, &mut tiles);
        });
    }
    tiles
}

pub(crate) fn collect_tiles(scene: &Scene, tiles: &mut FxHashSet<TileKey>) {
    tiles.extend(
        scene
            .polychrome_sprites
            .iter()
            .map(|sprite| (sprite.tile.texture_id.index, sprite.tile.tile_id.0)),
    );
    for frame in &scene.layers.frames {
        for part in frame.content.part_scenes() {
            collect_tiles(part, tiles);
        }
    }
}

fn collect_primitive_tiles(primitives: &[Primitive], tiles: &mut FxHashSet<TileKey>) {
    for primitive in primitives {
        if let Primitive::PolychromeSprite(sprite) = primitive {
            tiles.insert((sprite.tile.texture_id.index, sprite.tile.tile_id.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ImageBudget, RECENT};
    use crate::{RenderImage, Resource};
    use image::{Frame, RgbaImage};
    use std::{sync::Arc, time::Instant};

    /// An image of `kib` KiB of pixels.
    fn image(kib: u32) -> Arc<RenderImage> {
        Arc::new(RenderImage::new([Frame::new(RgbaImage::new(16, kib * 16))]))
    }

    fn resource(name: &str) -> Resource {
        Resource::Embedded(name.to_string().into())
    }

    #[test]
    fn images_used_longest_ago_go_first_down_to_three_quarters_of_the_budget() {
        let mut budget = ImageBudget::default();
        let then = Instant::now();
        let later = then + RECENT * 2;
        for name in ["a", "b", "c", "d"] {
            assert!(!budget.note(&resource(name), &image(1), then, 4096));
        }
        // "a" is used again, so "b" is now the one used longest ago.
        let a = budget.entries[&resource("a")].image.clone();
        budget.note(&resource("a"), &a, then, 4096);
        assert!(budget.note(&resource("e"), &image(1), later, 4096));

        let victims = budget.take_victims(4096, later, |_| false);
        let names: Vec<_> = victims.iter().map(|(resource, _)| resource.clone()).collect();
        assert_eq!(names, vec![resource("b"), resource("c")]);
        assert_eq!(budget.bytes(), 3 * 1024);
    }

    #[test]
    fn images_drawn_or_asked_for_recently_stay() {
        let mut budget = ImageBudget::default();
        let then = Instant::now();
        let later = then + RECENT * 2;
        budget.note(&resource("drawn"), &image(2), then, 4096);
        budget.note(&resource("old"), &image(2), then, 4096);
        budget.note(&resource("new"), &image(2), later, 4096);
        let drawn = budget.entries[&resource("drawn")].image.id;

        let victims = budget.take_victims(4096, later, |image| image.id == drawn);
        let names: Vec<_> = victims.iter().map(|(resource, _)| resource.clone()).collect();
        assert_eq!(names, vec![resource("old")]);
    }

    #[test]
    fn tiles_drawn_inside_rounded_clips_are_found() {
        use crate::fast::rounded_clip::{ClipOperation, Shape, record};
        use crate::{
            AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, Corners, Overflow,
            PolychromeSprite, Scene, Style, TileId, point, px, size,
        };
        let sprite = |tile: u32| PolychromeSprite {
            order: 0,
            pad: 0,
            tile: AtlasTile {
                texture_id: AtlasTextureId {
                    index: 3,
                    kind: AtlasTextureKind::Polychrome,
                },
                tile_id: TileId(tile),
                padding: 0,
                bounds: Default::default(),
            },
            grayscale: false.into(),
            opacity: 1.,
            bounds: Bounds::new(point(8.0.into(), 8.0.into()), size(16.0.into(), 16.0.into())),
            content_mask: ContentMask {
                bounds: Bounds::new(point(0.0.into(), 0.0.into()), size(64.0.into(), 64.0.into())),
            },
            corner_radii: Corners::default(),
        };
        let style = Style {
            overflow: point(Overflow::Hidden, Overflow::Hidden),
            corner_radii: Corners::all(px(12.)).map(|radius| (*radius).into()),
            ..Default::default()
        };
        let shape = Shape::for_style(
            &style,
            Bounds::new(point(px(0.), px(0.)), size(px(64.), px(64.))),
            px(16.),
            1.,
        )
        .unwrap();
        let mut scene = Scene::default();
        scene.insert_primitive(sprite(1));
        record(&mut scene, ClipOperation::Begin(shape));
        scene.insert_primitive(sprite(2));
        record(&mut scene, ClipOperation::End);
        scene.finish();

        let mut tiles = collections::FxHashSet::default();
        super::collect_tiles(&scene, &mut tiles);
        assert!(tiles.contains(&(3, 1)));
        assert!(tiles.contains(&(3, 2)), "the sprite inside the clip, in the clip's scene");
    }

    #[crate::test]
    fn images_past_the_budget_go_unless_a_frame_still_draws_them(cx: &mut crate::TestAppContext) {
        use crate::{
            AppContext, Context, Entity, ImageSource, IntoElement, ParentElement, Render, Styled,
            Window, div, img, px,
        };
        use std::{path::PathBuf, time::Duration};

        /// A view nothing notifies: the frames after its first replay what it
        /// painted, without its `img` asking for the image again.
        struct Pinned(PathBuf);
        impl Render for Pinned {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                img(self.0.clone()).size(px(64.))
            }
        }
        struct Gallery {
            pinned: Entity<Pinned>,
            shown: PathBuf,
        }
        impl Render for Gallery {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .child(self.pinned.clone())
                    .child(img(self.shown.clone()).size(px(64.)))
            }
        }

        let dir = std::env::temp_dir().join(format!("gpui-image-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Seven 64×64 images, 16 KiB each decoded, against a 40 KiB budget.
        let paths: Vec<PathBuf> = (0..7u8)
            .map(|i| {
                let path = dir.join(format!("{i}.png"));
                image::RgbaImage::from_pixel(64, 64, image::Rgba([i * 30, 0, 0, 255]))
                    .save(&path)
                    .unwrap();
                path
            })
            .collect();
        cx.update(|cx| cx.fast_images.budget = 40 * 1024);
        let pinned = cx.new(|_| Pinned(paths[0].clone()));
        let (gallery, cx) = cx.add_window_view(|_, _| Gallery {
            pinned,
            shown: paths[1].clone(),
        });
        let draw = |cx: &mut crate::VisualTestContext| {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            })
        };
        let cached = |cx: &mut crate::VisualTestContext| -> Vec<usize> {
            (0..7)
                .filter(|&i| {
                    cx.update(|_, cx| ImageSource::from(paths[i].clone()).is_asset_cached(cx))
                })
                .collect()
        };
        for shown in 1..7 {
            gallery.update(cx, |gallery, cx| {
                gallery.shown = paths[shown].clone();
                cx.notify();
            });
            draw(cx);
            cx.run_until_parked();
            draw(cx);
            cx.executor().advance_clock(Duration::from_secs(3));
            assert!(
                cached(cx).contains(&0),
                "the pinned image, still drawn, stays (after showing {shown})"
            );
        }
        // Besides the pinned image, only the one shown last: the others went.
        assert_eq!(cached(cx), vec![0, 6]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_reloaded_image_replaces_the_one_kept_for_its_resource() {
        let mut budget = ImageBudget::default();
        let now = Instant::now();
        budget.note(&resource("a"), &image(1), now, 4096);
        budget.note(&resource("a"), &image(2), now, 4096);
        assert_eq!(budget.bytes(), 2 * 1024);
    }
}
