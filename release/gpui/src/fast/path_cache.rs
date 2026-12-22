// Modified by Longbridge for gpui-fast.
//! Paths kept from one frame to the next.
//!
//! Upstream builds a path's outline (stroking it with tiny-skia) and bins its
//! curves into tiles every time it is painted, which for a sparkline in every
//! row of a table, a chart or a window-sized ground with holes is most of
//! what painting them costs, though most are the same shape as the frame
//! before.
//!
//! [`build`] keeps a built [`Path`] keyed by the builder's events and style,
//! so the same shape built again shares its curves; [`bin`] keeps the tiles
//! a path's curves were binned into at a scale, keyed by those shared curves,
//! so a path painted again unchanged is not binned again. Both give exactly
//! what building and binning again would.

use std::{borrow::Borrow, cell::RefCell, hash::Hash, rc::Rc, sync::Arc};

use anyhow::Error;
use collections::FxHashMap;
use lyon_path::Event;

use crate::{Path, PathBuilder, PathCurve, PathStyle, PathTiles};

/// How many shapes a generation holds before, at the end of a frame, the
/// older one is let go.
const KEPT: usize = 2048;

/// How many bytes of curves and tiles a generation holds before, at the end
/// of a frame, the older one is let go. A thread keeps two generations of
/// each cache.
///
/// The older generation is mostly shapes no frame asks for again: a
/// sparkline or chart that changes adds a shape a frame. At 8 MiB the caches
/// held some 27 MiB in `gpui_perf`'s workspace for the same hits. A frame
/// whose paths take more still finds them all the next frame: generations
/// turn only between frames.
const KEPT_BYTES: usize = 2 * 1024 * 1024;

/// How many frames a generation spans at least. Frames end once per window
/// drawn, so in this many every window drawing in turn asks for its shapes
/// again before the generation it found them in is let go.
const TURN_FRAMES: u32 = 8;

/// Two generations of entries: those used since the last turn, and those
/// used before it. A hit in the older moves the entry to the newer; once a
/// frame ends with the newer past the limits, it becomes the older and the
/// older is let go, so an entry not used for a whole generation goes.
struct Generations<K, V> {
    newer: FxHashMap<K, (V, usize)>,
    older: FxHashMap<K, (V, usize)>,
    bytes: usize,
    /// Frames ended since the generations last turned.
    frames: u32,
    /// Whether a frame has ended on this thread. Where none does (another
    /// thread, no window drawing), the generations turn as they are filled.
    framed: bool,
}

impl<K: Hash + Eq, V: Clone> Generations<K, V> {
    fn new() -> Self {
        Self {
            newer: FxHashMap::default(),
            older: FxHashMap::default(),
            bytes: 0,
            frames: 0,
            framed: false,
        }
    }

    fn get<Q: Hash + Eq + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        if let Some((value, _)) = self.newer.get(key) {
            return Some(value.clone());
        }
        let (key, (value, bytes)) = self.older.remove_entry(key)?;
        self.insert(key, value.clone(), bytes);
        Some(value)
    }

    fn insert(&mut self, key: K, value: V, bytes: usize) {
        // A shape bigger than four generations' worth is not kept at all.
        if bytes > 4 * KEPT_BYTES {
            return;
        }
        // Where no frame ends, nothing else would ever turn the generations.
        if !self.framed && (self.newer.len() >= 4 * KEPT || self.bytes + bytes > 4 * KEPT_BYTES) {
            self.turn();
        }
        self.bytes += bytes;
        self.newer.insert(key, (value, bytes));
    }

    fn turn(&mut self) {
        self.older = std::mem::take(&mut self.newer);
        self.bytes = 0;
        self.frames = 0;
    }

    /// Turns the generations if the newer is past the limits and spans
    /// [`TURN_FRAMES`], or sooner past four times the limits, which frames
    /// drawing new shapes every frame reach. Never within a frame: one that
    /// turned mid-frame would let go of the shapes the frame had yet to ask
    /// for again.
    fn end_frame(&mut self) {
        self.framed = true;
        self.frames += 1;
        let past =
            |times: usize| self.newer.len() >= times * KEPT || self.bytes > times * KEPT_BYTES;
        if past(4) || (self.frames >= TURN_FRAMES && past(1)) {
            self.turn();
        }
    }

    fn clear(&mut self) {
        self.newer.clear();
        self.older.clear();
        self.bytes = 0;
    }
}

/// A path's curves, compared by identity: [`build`] shares the curves of
/// every path of one shape, so the same shape has the same curves.
#[derive(Clone)]
struct CurvesKey(Arc<[PathCurve]>);

impl PartialEq for CurvesKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CurvesKey {}

impl Hash for CurvesKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (Arc::as_ptr(&self.0) as *const PathCurve as usize).hash(state)
    }
}

thread_local! {
    static BUILT: RefCell<Generations<Rc<[u32]>, Path>> = RefCell::new(Generations::new());
    static BINNED: RefCell<Generations<(CurvesKey, bool, u32), Rc<PathTiles>>> =
        RefCell::new(Generations::new());
    static MOVED: RefCell<Generations<Rc<[u32]>, (Rc<PathTiles>, crate::Point<f32>)>> =
        RefCell::new(Generations::new());
    /// Where keys are put together, so a path found by its key costs no allocation.
    static KEY: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Builds `builder` as [`PathBuilder::build`] does, sharing the curves of the
/// path last built of the same shape.
pub(crate) fn build(builder: PathBuilder) -> Result<Path, Error> {
    let (lyon, style, dash_array) = builder.fast_into_parts();
    let found = with_key(|key| {
        shape_key(key, &lyon, &style, dash_array.as_deref());
        BUILT
            .with_borrow_mut(|built| built.get(&key[..]))
            .ok_or_else(|| Rc::<[u32]>::from(&key[..]))
    });
    let key = match found {
        Ok(path) => return Ok(path),
        Err(key) => key,
    };
    let (curves, fill_rule) = PathBuilder::fast_from_parts(&lyon, style, dash_array).outline()?;
    let path = Path::from_curves(curves, fill_rule);
    let bytes = key.len() * 4 + std::mem::size_of_val(&**PathBuilder::fast_curves(&path));
    BUILT.with_borrow_mut(|built| built.insert(key, path.clone(), bytes));
    Ok(path)
}

/// `path`'s curves binned into tiles at `scale`, as [`Path::bin`] gives
/// them, shared with the last time the same curves were binned at it.
pub(crate) fn bin(path: &Path, scale: f32) -> Rc<PathTiles> {
    let key = (
        CurvesKey(PathBuilder::fast_curves(&path).clone()),
        path.even_odd(),
        scale.to_bits(),
    );
    if let Some(tiles) = BINNED.with_borrow_mut(|binned| binned.get(&key)) {
        return tiles;
    }
    let moved = with_key(|moved| {
        let at = moved_key(moved, &key.0.0, key.1, scale)?;
        Some(match MOVED.with_borrow_mut(|kept| kept.get(&moved[..])) {
            Some(kept) => (Ok(kept), at),
            None => (Err(Rc::<[u32]>::from(&moved[..])), at),
        })
    });
    let tiles = match moved {
        Some((moved, at)) => match moved {
            // The same shape at another whole device pixel: its tiles moved.
            Ok((tiles, was)) => Rc::new(tiles.translated(crate::point(at.x - was.x, at.y - was.y))),
            Err(moved) => {
                let tiles = Rc::new(path.bin(scale));
                let bytes = moved.len() * 4 + tiles_bytes(&tiles);
                MOVED.with_borrow_mut(|kept| kept.insert(moved, (tiles.clone(), at), bytes));
                tiles
            }
        },
        None => Rc::new(path.bin(scale)),
    };
    let bytes = tiles_bytes(&tiles);
    BINNED.with_borrow_mut(|binned| binned.insert(key, tiles.clone(), bytes));
    tiles
}

/// Runs `f` with the key buffer, which lets go of what one huge path made it hold.
fn with_key<R>(f: impl FnOnce(&mut Vec<u32>) -> R) -> R {
    KEY.with_borrow_mut(|key| {
        let result = f(key);
        if key.capacity() > 1 << 16 {
            *key = Vec::new();
        }
        result
    })
}

fn tiles_bytes(tiles: &PathTiles) -> usize {
    std::mem::size_of_val(tiles.tiles()) + std::mem::size_of_val(tiles.curves())
}

/// The key a path's curves are kept by wherever they lie, with the whole
/// device pixel their first point lies in: the curves relative to that
/// point, the point's offset within its pixel, the fill rule and the scale.
/// Paths of one key bin into tiles that differ only by the move between
/// their pixels, as a scrolled sparkline or chart does every frame.
fn moved_key(
    key: &mut Vec<u32>,
    curves: &[PathCurve],
    even_odd: bool,
    scale: f32,
) -> Option<crate::Point<f32>> {
    let first = curves.first()?.p0;
    let device = crate::point(first.x * scale, first.y * scale);
    let at = crate::point(device.x.floor(), device.y.floor());
    // Far from the origin a move is no longer exact in f32.
    if !(at.x.abs() < 65536. && at.y.abs() < 65536.) {
        return None;
    }
    // On the 1/256 grid the binner snaps end points to.
    let within = |v: f32| ((v * 256.).round() as i32) as u32;
    key.clear();
    key.reserve(curves.len() * 9 + 4);
    key.extend([
        within(device.x - at.x),
        within(device.y - at.y),
        even_odd as u32,
        scale.to_bits(),
    ]);
    for curve in curves {
        key.extend([
            (curve.p0.x - first.x).to_bits(),
            (curve.p0.y - first.y).to_bits(),
            (curve.p1.x - first.x).to_bits(),
            (curve.p1.y - first.y).to_bits(),
            curve.a.x.to_bits(),
            curve.a.y.to_bits(),
            curve.b.x.to_bits(),
            curve.b.y.to_bits(),
            curve.sign.to_bits(),
        ]);
    }
    Some(at)
}

/// `tiles` without those lying entirely outside `mask`, shared when none do.
pub(crate) fn visible(
    tiles: Rc<PathTiles>,
    mask: crate::Bounds<crate::ScaledPixels>,
) -> Rc<PathTiles> {
    let visible = |tile: &crate::PathTile| {
        tile.top_left.x < mask.right().0
            && tile.top_left.y < mask.bottom().0
            && tile.bottom_right.x > mask.origin.x.0
            && tile.bottom_right.y > mask.origin.y.0
    };
    if tiles.tiles().iter().all(visible) {
        return tiles;
    }
    // A copy: moving by nothing keeps every coordinate.
    let mut tiles = tiles.translated(crate::point(0., 0.));
    tiles.retain_visible(mask);
    Rc::new(tiles)
}

#[cfg(test)]
thread_local! {
    /// How many frames [`end_frame`] ended on this thread.
    pub(crate) static FRAMES_ENDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Ends a frame for every cache: see [`Generations::end_frame`].
pub(crate) fn end_frame() {
    #[cfg(test)]
    FRAMES_ENDED.with(|ended| ended.set(ended.get() + 1));
    BUILT.with_borrow_mut(Generations::end_frame);
    BINNED.with_borrow_mut(Generations::end_frame);
    MOVED.with_borrow_mut(Generations::end_frame);
}

/// Lets go of every kept path on this thread.
pub(crate) fn clear() {
    BUILT.with_borrow_mut(Generations::clear);
    BINNED.with_borrow_mut(Generations::clear);
    MOVED.with_borrow_mut(Generations::clear);
}

/// The key a shape is kept by: its transformed events and how it is stroked
/// or filled, as bits, so that only the same shape matches.
fn shape_key(
    key: &mut Vec<u32>,
    path: &lyon_path::Path,
    style: &PathStyle,
    dash_array: Option<&[crate::Pixels]>,
) {
    key.clear();
    let point = |key: &mut Vec<u32>, point: lyon_path::math::Point| {
        key.push(point.x.to_bits());
        key.push(point.y.to_bits());
    };
    for event in path.iter() {
        match event {
            Event::Begin { at } => {
                key.push(0);
                point(key, at);
            }
            Event::Line { to, .. } => {
                key.push(1);
                point(key, to);
            }
            Event::Quadratic { ctrl, to, .. } => {
                key.push(2);
                point(key, ctrl);
                point(key, to);
            }
            Event::Cubic {
                ctrl1, ctrl2, to, ..
            } => {
                key.push(3);
                point(key, ctrl1);
                point(key, ctrl2);
                point(key, to);
            }
            Event::End { close, .. } => key.push(4 + close as u32),
        }
    }
    key.push(u32::MAX);
    match style {
        PathStyle::Stroke(options) => {
            key.push(0);
            key.push(options.line_width.to_bits());
            key.push(options.line_cap as u32);
            key.push(options.line_join as u32);
            key.push(options.miter_limit.to_bits());
        }
        PathStyle::Fill(options) => {
            key.push(1);
            key.push(options.fill_rule as u32);
        }
    }
    if let Some(dash_array) = dash_array {
        key.push(u32::MAX - 2);
        key.extend(dash_array.iter().map(|dash| dash.0.to_bits()));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Generations, KEPT, KEPT_BYTES, Path, PathBuilder, Rc, TURN_FRAMES, bin, build, clear,
    };
    use crate::{point, px};

    fn sparkline(x: f32) -> PathBuilder {
        let mut builder = PathBuilder::stroke(px(1.5));
        builder.move_to(point(px(x), px(10.)));
        for step in 1..20 {
            builder.line_to(point(
                px(x + step as f32 * 1.5),
                px(10. + ((step * 7) % 11) as f32),
            ));
        }
        builder
    }

    #[test]
    fn the_same_shape_shares_its_curves_and_tiles() {
        clear();
        let a = build(sparkline(3.)).unwrap();
        let b = build(sparkline(3.)).unwrap();
        assert!(Arc::ptr_eq(
            PathBuilder::fast_curves(&a),
            PathBuilder::fast_curves(&b)
        ));
        assert!(Rc::ptr_eq(&bin(&a, 2.), &bin(&b, 2.)));
        assert!(!Rc::ptr_eq(&bin(&a, 2.), &bin(&b, 1.)));
        let c = build(sparkline(4.)).unwrap();
        assert!(!Arc::ptr_eq(
            PathBuilder::fast_curves(&a),
            PathBuilder::fast_curves(&c)
        ));
    }

    #[test]
    fn kept_paths_bin_as_paths_built_again_do() {
        clear();
        build(sparkline(3.25)).unwrap();
        let kept = build(sparkline(3.25)).unwrap();
        let fresh = sparkline(3.25).outline().unwrap();
        let fresh = Path::from_curves(fresh.0, fresh.1);
        let (kept, fresh) = (bin(&kept, 1.5), fresh.bin(1.5));
        assert_eq!(kept.tiles(), fresh.tiles());
        assert_eq!(kept.curves(), fresh.curves());
    }

    /// A shape moved by whole device pixels reuses the tiles it was binned
    /// into, moved; they match binning it again where it now lies.
    #[test]
    fn moved_shapes_bin_as_shapes_binned_where_they_lie() {
        clear();
        for (scale, step) in [(1.0, 1.0), (2.0, 0.5), (1.5, 2.0)] {
            for i in 0..4 {
                let x = 3.25 + i as f32 * step * 7.;
                let kept = bin(&build(sparkline(x)).unwrap(), scale);
                let fresh = sparkline(x).outline().unwrap();
                let fresh = Path::from_curves(fresh.0, fresh.1).bin(scale);
                assert_eq!(kept.tiles().len(), fresh.tiles().len());
                let near = |a: crate::Point<f32>, b: crate::Point<f32>| {
                    (a.x - b.x).abs() <= 1. / 128. && (a.y - b.y).abs() <= 1. / 128.
                };
                for (k, f) in kept.tiles().iter().zip(fresh.tiles()) {
                    assert!(near(k.top_left, f.top_left) && near(k.reference, f.reference));
                    assert_eq!(
                        (k.curve_start, k.curve_count, k.backdrop),
                        (f.curve_start, f.curve_count, f.backdrop)
                    );
                }
                for (k, f) in kept.curves().iter().zip(fresh.curves()) {
                    assert!(near(k.p0, f.p0) && near(k.p1, f.p1));
                }
            }
        }
    }

    #[test]
    fn generations_let_go_of_what_was_not_used_for_a_whole_generation() {
        let mut kept = Generations::<u32, u32>::new();
        let end_frames = |kept: &mut Generations<u32, u32>| {
            for _ in 0..TURN_FRAMES {
                kept.end_frame();
            }
        };
        for i in 0..KEPT as u32 {
            kept.insert(i, i, 1);
        }
        end_frames(&mut kept);
        // The next frames use one of them, and as many others.
        assert_eq!(kept.get(&1), Some(1));
        for i in 0..KEPT as u32 {
            kept.insert(KEPT as u32 + i, i, 1);
        }
        end_frames(&mut kept);
        assert_eq!(kept.get(&1), Some(1), "used the frame before");
        assert_eq!(kept.get(&2), None, "not used for a whole generation");
    }

    #[test]
    fn paths_built_where_no_frame_ends_stay_bounded() {
        let mut kept = Generations::<u32, u32>::new();
        for i in 0..10 * KEPT as u32 {
            kept.insert(i, i, 1);
        }
        assert!(
            kept.newer.len() + kept.older.len() <= 8 * KEPT,
            "{} kept",
            kept.newer.len() + kept.older.len()
        );
        let mut kept = Generations::<u32, u32>::new();
        for i in 0..100 {
            kept.insert(i, i, KEPT_BYTES / 4);
        }
        assert!(kept.newer.len() + kept.older.len() <= 32);
    }

    #[test]
    fn a_quiet_window_finds_its_paths_after_another_churned_for_a_few_frames() {
        let mut kept = Generations::<u32, u32>::new();
        let chunk = KEPT_BYTES / 8;
        for i in 0..9 {
            kept.insert(i, i, chunk);
        }
        for _ in 0..TURN_FRAMES {
            kept.end_frame();
        }
        // Another window draws new shapes, three quarters of a generation a
        // frame, for fewer frames than a generation spans.
        for frame in 0..5u32 {
            for j in 0..6u32 {
                let key = 100 + frame * 6 + j;
                kept.insert(key, key, chunk);
            }
            kept.end_frame();
        }
        let hits = (0..9).filter(|key| kept.get(key).is_some()).count();
        assert_eq!(hits, 9);
    }

    #[test]
    fn one_oversized_path_leaves_the_others_kept() {
        let mut kept = Generations::<u32, u32>::new();
        kept.insert(0, 0, 4 * KEPT_BYTES + 1);
        for i in 1..=100 {
            kept.insert(i, i, 1024);
        }
        kept.end_frame();
        let _ = kept.get(&0);
        let hits = (1..=100).filter(|key| kept.get(key).is_some()).count();
        assert_eq!(hits, 100);
    }

    #[test]
    fn windows_drawing_in_turn_each_find_their_paths_again() {
        let mut kept = Generations::<u32, u32>::new();
        // Two windows, each with a generation and a half's worth of bytes,
        // each frame ending once one of them is drawn.
        for frame in 0..40 {
            let window = frame % 2;
            let mut hits = 0;
            for i in 0..15 {
                let key = window * 100 + i;
                match kept.get(&key) {
                    Some(_) => hits += 1,
                    None => kept.insert(key, key, KEPT_BYTES / 10),
                }
            }
            kept.end_frame();
            if frame > 1 {
                assert_eq!(hits, 15, "frame {frame}");
            }
        }
    }

    #[test]
    fn a_frame_bigger_than_a_generation_finds_its_paths_again_the_next_frame() {
        let mut kept = Generations::<u32, u32>::new();
        // Two and a half generations' worth of bytes, drawn every frame.
        for frame in 0..3 {
            let mut hits = 0;
            for i in 0..25 {
                match kept.get(&i) {
                    Some(_) => hits += 1,
                    None => kept.insert(i, i, KEPT_BYTES / 10),
                }
            }
            kept.end_frame();
            if frame > 0 {
                assert_eq!(hits, 25, "frame {frame}");
            }
        }
    }
}
