//! The control arm retains Vello scene fragments. @ref LLP 1149 D4, D15.
use super::*;
use std::{collections::HashMap, rc::Rc};

pub(super) enum Op {
    Scene(vello::Scene),
    Push(backdrop::Layer),
    Pop,
    Mask(Shape, Result<GradientPaint, [u8; 4]>, Transform),
    Backdrop(Shape, exact_kernel::style::BackdropFilter, Transform),
    BlendIsland(ImageBrush, Rect4, Transform, u8),
    Pixelated {
        image: Arc<Bitmap>,
        dst: Rect4,
        clips: Vec<Shape>,
        ts: Transform,
        tint: Option<[u8; 4]>,
    },
    Slot(u32),
    Layer(Rc<Drawing>, Affine, f32),
}

pub(super) struct Drawing {
    ops: Vec<Op>,
    _images: Vec<Arc<Bitmap>>,
    /// Whether it draws a blended island, itself or in a layer it holds.
    raster_blend: bool,
}

impl Drawing {
    fn new(ops: Vec<Op>, images: Vec<Arc<Bitmap>>) -> Rc<Self> {
        let raster_blend = ops.iter().any(|op| match op {
            Op::BlendIsland(..) => true,
            Op::Layer(drawing, ..) => drawing.raster_blend,
            _ => false,
        });
        Rc::new(Self {
            ops,
            _images: images,
            raster_blend,
        })
    }
}

enum Kind {
    Row(u32),
    Slot(u32, Option<u32>),
    Layer(Affine, f32),
}

pub(super) struct Capture {
    kind: Kind,
    origin: (f32, f32),
    parent: vello::Scene,
    layers: Vec<backdrop::Layer>,
    ops: Vec<Op>,
    pub(super) images: Vec<Arc<Bitmap>>,
    slots: HashMap<u32, Slot>,
}

struct Slot {
    drawing: Rc<Drawing>,
    origin: (f32, f32),
}

pub(super) struct Row {
    origin: (f32, f32),
    drawing: Rc<Drawing>,
    slots: HashMap<u32, Slot>,
}

#[derive(Default)]
pub(super) struct Rows {
    pub(super) kept: HashMap<u32, Rc<Row>>,
    pub(super) capture: Vec<Capture>,
}

impl Rows {
    pub(super) fn origin(&self) -> (f32, f32) {
        self.capture.last().map_or((0., 0.), |c| c.origin)
    }
}

impl Gpu {
    fn fragment(&mut self) {
        self.rows
            .capture
            .last_mut()
            .expect("recording")
            .ops
            .push(Op::Scene(std::mem::take(&mut self.scene)));
    }

    pub(super) fn record(&mut self, op: Op) -> bool {
        if self.rows.capture.is_empty() {
            return false;
        }
        self.fragment();
        self.rows.capture.last_mut().unwrap().ops.push(op);
        true
    }

    pub(super) fn record_transform(&self, ts: Transform) -> Transform {
        let origin = self.rows.origin();
        ts.post_translate(-origin.0, -origin.1)
    }

    fn capture(&mut self, kind: Kind, origin: (f32, f32)) {
        self.rows.capture.push(Capture {
            kind,
            origin,
            parent: std::mem::take(&mut self.scene),
            layers: std::mem::take(&mut self.layers),
            ops: Vec::new(),
            images: Vec::new(),
            slots: HashMap::new(),
        });
    }

    fn end_capture(&mut self) -> Capture {
        self.fragment();
        let mut c = self.rows.capture.pop().expect("recording");
        self.scene = std::mem::take(&mut c.parent);
        self.layers = std::mem::take(&mut c.layers);
        c
    }

    pub(super) fn record_row(&mut self, id: u32, origin: (f32, f32)) {
        assert!(self.rows.capture.is_empty(), "rows do not nest");
        self.capture(Kind::Row(id), origin);
    }

    pub(super) fn keep_row(&mut self) -> u32 {
        let c = self.end_capture();
        let Kind::Row(id) = c.kind else {
            panic!("row balanced")
        };
        if self.image_refused {
            self.rows.kept.remove(&id);
            return id;
        }
        self.rows.kept.insert(
            id,
            Rc::new(Row {
                origin: c.origin,
                drawing: Drawing::new(c.ops, c.images),
                slots: c.slots,
            }),
        );
        id
    }

    pub(super) fn record_slot(&mut self, id: u32) {
        if !self
            .rows
            .capture
            .iter()
            .any(|c| matches!(c.kind, Kind::Row(_)))
        {
            return;
        }
        if self.rows.capture.is_empty() {
            return;
        }
        let origin = self.rows.origin();
        self.record(Op::Slot(id));
        self.capture(Kind::Slot(id, None), origin);
    }

    pub(super) fn keep_slot(&mut self) {
        if !matches!(
            self.rows.capture.last().map(|c| &c.kind),
            Some(Kind::Slot(..))
        ) {
            return;
        }
        let c = self.end_capture();
        let Kind::Slot(id, row) = c.kind else {
            unreachable!()
        };
        if self.image_refused {
            if let Some(row) = row {
                self.rows.kept.remove(&row);
            }
            return;
        }
        let slot = Slot {
            drawing: Drawing::new(c.ops, c.images),
            origin: c.origin,
        };
        if let Some(row) = row {
            Rc::get_mut(self.rows.kept.get_mut(&row).expect("kept row"))
                .expect("not replaying while replacing")
                .slots
                .insert(id, slot);
        } else {
            self.rows
                .capture
                .iter_mut()
                .find(|c| matches!(c.kind, Kind::Row(_)))
                .expect("slot belongs to row")
                .slots
                .insert(id, slot);
        }
    }

    pub(super) fn replace_slot(&mut self, row: u32, id: u32) -> bool {
        if !self.rows.capture.is_empty() {
            return false;
        }
        let Some(slot) = self.rows.kept.get(&row).and_then(|r| r.slots.get(&id)) else {
            return false;
        };
        let origin = slot.origin;
        self.capture(Kind::Slot(id, Some(row)), origin);
        true
    }

    pub(super) fn culled(&self, (x, y, w, h): Rect4) -> bool {
        let scale = self.scale as f64;
        let mut bounds = Rect::new(
            0.,
            0.,
            self.width as f64 * scale,
            self.height as f64 * scale,
        );
        for layer in &self.layers {
            if let Some(clip) = layer.bounds() {
                bounds = bounds.intersect(clip);
            }
        }
        let row = Rect::new(
            x as f64 * scale,
            y as f64 * scale,
            (x + w) as f64 * scale,
            (y + h) as f64 * scale,
        );
        let intersection = bounds.intersect(row);
        intersection.width() <= 0. || intersection.height() <= 0.
    }

    pub(super) fn reusable(&self, id: u32, origin: (f32, f32)) -> bool {
        self.rows.kept.get(&id).is_some_and(|row| {
            // A blended island holds its edges' coverage at the phase it was
            // recorded at. Moved by a fraction of a device pixel it is
            // resampled, and an edge that now falls between two pixels keeps
            // its old coverage as a seam.
            let same_phase = ((origin.0 - row.origin.0) * self.scale).fract() == 0.
                && ((origin.1 - row.origin.1) * self.scale).fract() == 0.;
            same_phase
                || (!row.drawing.raster_blend
                    && row.slots.values().all(|slot| !slot.drawing.raster_blend))
        })
    }

    pub(super) fn draw_row(&mut self, id: u32, origin: (f32, f32)) {
        let Some(row) = self.rows.kept.get(&id).cloned() else {
            self.image_refused = true;
            return;
        };
        let offset = Affine::translate((
            origin.0 as f64 * self.scale as f64,
            origin.1 as f64 * self.scale as f64,
        ));
        self.replay(&row.drawing, &row.slots, offset);
    }

    pub(super) fn draw_row_through(&mut self, id: u32, ts: Transform) {
        let Some(row) = self.rows.kept.get(&id).cloned() else {
            self.image_refused = true;
            return;
        };
        let s = self.scale as f64;
        let [a, b, c, d, e, f] = [ts.sx, ts.ky, ts.kx, ts.sy, ts.tx, ts.ty].map(f64::from);
        let device = Affine::new([a, b, c, d, e * s, f * s]);
        self.replay(&row.drawing, &row.slots, device);
    }

    fn replay(&mut self, drawing: &Drawing, slots: &HashMap<u32, Slot>, offset: Affine) {
        let point_ts =
            Affine::scale(1. / self.scale as f64) * offset * Affine::scale(self.scale as f64);
        let a = point_ts.as_coeffs();
        let ts = Transform::from_row(
            a[0] as f32,
            a[1] as f32,
            a[2] as f32,
            a[3] as f32,
            a[4] as f32,
            a[5] as f32,
        );
        for op in &drawing.ops {
            match op {
                Op::Scene(scene) => append_scene(&mut self.scene, scene, offset),
                Op::Push(layer) => self.push_recorded(match layer {
                    backdrop::Layer::Clip(rule, t, p) => {
                        backdrop::Layer::Clip(*rule, offset * *t, p.clone())
                    }
                    backdrop::Layer::Union(t, paths, bounds) => {
                        backdrop::Layer::Union(offset * *t, paths.clone(), *bounds)
                    }
                    backdrop::Layer::Group(t, p) => backdrop::Layer::Group(offset * *t, p.clone()),
                    backdrop::Layer::Opacity(alpha) => backdrop::Layer::Opacity(*alpha),
                }),
                Op::Pop => self.pop_recorded(),
                Op::Mask(shape, mask, own) => self.pop_masked(shape, mask, ts.pre_concat(*own)),
                Op::Backdrop(shape, filter, own) => {
                    self.filter_backdrop(shape, filter, ts.pre_concat(*own))
                }
                Op::BlendIsland(brush, dst, own, mode) => {
                    self.draw_island(brush, *dst, ts.pre_concat(*own), *mode)
                }
                Op::Pixelated {
                    image,
                    dst,
                    clips,
                    ts: own,
                    tint,
                } => self.image(
                    image,
                    *dst,
                    clips,
                    ts.pre_concat(*own),
                    *tint,
                    exact_kernel::ImageRendering::Pixelated,
                ),
                Op::Slot(id) => {
                    if let Some(slot) = slots.get(id) {
                        self.replay(&slot.drawing, slots, offset);
                    }
                }
                Op::Layer(drawing, transform, alpha) => {
                    self.push_recorded(backdrop::Layer::Opacity(*alpha));
                    self.replay(drawing, slots, offset * *transform);
                    self.pop_recorded();
                }
            }
        }
    }

    pub(super) fn record_layer(
        &mut self,
        _key: u64,
        ts: Transform,
        pivot: (f32, f32),
        base: [f32; 8],
    ) {
        let origin = self.rows.origin();
        let space = self.affine(ts);
        let own = Affine::translate(((pivot.0 + base[0]) as f64, (pivot.1 + base[1]) as f64))
            * Affine::rotate((base[3] as f64).to_radians())
            * Affine::scale_non_uniform(base[2] as f64, base[7] as f64)
            * Affine::translate((-pivot.0 as f64, -pivot.1 as f64));
        if !self.rows.capture.is_empty() {
            self.fragment();
        }
        self.capture(Kind::Layer(space * own * space.inverse(), base[4]), origin);
    }

    pub(super) fn keep_layer(&mut self) {
        let c = self.end_capture();
        let Kind::Layer(ts, alpha) = c.kind else {
            panic!("layer balanced")
        };
        if self.image_refused {
            return;
        }
        let drawing = Drawing::new(c.ops, c.images);
        if !self.record(Op::Layer(drawing.clone(), ts, alpha)) {
            self.push_recorded(backdrop::Layer::Opacity(alpha));
            self.replay(&drawing, &c.slots, ts);
            self.pop_recorded();
        }
    }
}

#[cfg(test)]
#[test]
fn a_kept_blended_island_keeps_its_phase_and_image_identity() {
    use vello::low_level::vello_encoding::Patch;

    let Some(mut gpu) = crate::test_device(Gpu::new()) else {
        return;
    };
    let origin = (1.25, 2.25);
    let rect = (0., 0., 4., 4.);
    let mut red = Pixmap::new(8, 8).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    gpu.begin(8., 8., 2.);
    gpu.row_begin(1, origin, None);
    gpu.island_image(
        Arc::new(red),
        rect,
        Transform::from_translate(origin.0, origin.1),
        1,
    );
    gpu.row_end(rect);
    gpu.row_begin(2, origin, None);
    gpu.fill(&Shape::rect(rect), [255, 0, 0, 255], Transform::identity());
    gpu.row_end(rect);
    assert!(gpu.reusable(1, origin));
    assert!(gpu.reusable(1, (origin.0 + 0.5, origin.1 - 0.5)));
    assert!(!gpu.reusable(1, (origin.0 + 0.25, origin.1)));
    assert!(!gpu.reusable(1, (origin.0, origin.1 - 0.25)));
    assert!(gpu.reusable(2, (3.125, 4.375)));

    let mut draw = |recapture| {
        gpu.begin(8., 8., 2.);
        if recapture {
            gpu.row_begin(3, origin, None);
            gpu.row_draw(1, origin, rect);
            gpu.row_end(rect);
        }
        gpu.row_draw(if recapture { 3 } else { 1 }, origin, rect);
        let [Patch::Image { image, .. }] = gpu.scene.encoding().resources.patches.as_slice() else {
            panic!("expected one image in the frame");
        };
        let id = image.data.id();
        gpu.finish().unwrap();
        id
    };
    let id = draw(false);
    assert_eq!(draw(false), id, "replayed image");
    assert_eq!(draw(true), id, "recaptured image");
}

#[cfg(test)]
#[test]
fn refused_images_do_not_publish_rows_slots_or_layers() {
    let Some(mut gpu) = crate::test_device(Gpu::new()) else {
        return;
    };
    for failure in 0..3 {
        gpu.begin(32., 32., 1.);
        gpu.row_begin(1, (0., 0.), None);
        gpu.fill(
            &Shape::rect((0., 0., 16., 32.)),
            [255, 0, 0, 255],
            Transform::identity(),
        );
        if failure == 1 {
            gpu.slot_begin(7);
        }
        if failure == 2 {
            gpu.layer_begin(
                9,
                Transform::identity(),
                (0., 0.),
                (0., 0.),
                [0., 0., 1., 0., 1., 0., 0., 1.],
            );
        }
        gpu.image_refused = true;
        if failure == 1 {
            gpu.slot_end();
        }
        if failure == 2 {
            gpu.layer_end();
        }
        gpu.row_end((0., 0., 32., 32.));
        assert!(!gpu.rows.kept.contains_key(&1));
        assert!(gpu.finish().is_err());
        gpu.begin(32., 32., 1.);
        gpu.row_begin(2, (0., 0.), None);
        gpu.fill(
            &Shape::rect((0., 0., 32., 32.)),
            [255, 0, 0, 255],
            Transform::identity(),
        );
        gpu.row_end((0., 0., 32., 32.));
        gpu.row_draw(2, (0., 0.), (0., 0., 32., 32.));
        assert!(gpu
            .finish()
            .unwrap()
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [255, 0, 0, 255]));
        gpu.row_free(2);
    }
}

/// A kept row drawn through a scale replays into the scene as it was
/// recorded, in no layer of its own, so a blend in it still reads what is
/// under it: a red row multiplied over green is black.
#[cfg(test)]
#[test]
fn a_row_drawn_through_a_scale_blends_with_what_is_under_it() {
    let Some(mut gpu) = crate::test_device(Gpu::new()) else {
        return;
    };
    let mut red = Pixmap::new(100, 100).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    gpu.begin(100., 100., 1.);
    gpu.row_begin(1, (0., 0.), None);
    gpu.island_image(
        std::sync::Arc::new(red),
        (0., 0., 100., 100.),
        Transform::identity(),
        1,
    );
    gpu.row_end((0., 0., 100., 100.));
    gpu.finish().unwrap();
    gpu.begin(100., 100., 1.);
    let page = Shape::rect((0., 0., 100., 100.));
    gpu.fill(&page, [0, 255, 0, 255], Transform::identity());
    let ts = Transform::from_row(0.8, 0., 0., 0.8, 10., 10.);
    gpu.row_draw_through(1, ts, (0., 0., 100., 100.));
    let frame = gpu.finish().unwrap();
    let px = |x, y| {
        let p = frame.pixel(x, y).unwrap();
        [p.red(), p.green(), p.blue()]
    };
    assert_eq!(px(50, 50), [0, 0, 0], "the row, multiplied");
    assert_eq!(px(95, 95), [0, 255, 0], "the page past it");
}

/// vello's `append` replaces the scene's flags with the fragment's.
/// A glyph run leaves its transform and style state current and sets the flags
/// that make the next draw re-emit its own. An empty fragment after it would
/// clear those flags, and the next clip or draw would inherit the glyphs'
/// transform or style.
fn append_scene(target: &mut vello::Scene, fragment: &vello::Scene, offset: Affine) {
    let flags = target.encoding().flags;
    target.append(fragment, Some(offset));
    target.encoding_mut().flags |= flags;
}
