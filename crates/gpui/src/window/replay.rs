use crate::app::AccessRecording;
use crate::window::frame_records::{FrameRecordId, FrameRecords, PaintChild};
use crate::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, ElementId, EntityId, GlobalElementId,
    Pixels, SharedString, Size, TextStyle, Window, WindowAppearance,
};

use smallvec::SmallVec;
use std::{
    fmt,
    ops::{Index, IndexMut},
};

/// What [`Window::prepaint_view`] leaves for [`Window::paint_view`].
pub struct PrepaintedView {
    /// `None` when the previous frame's output is reused.
    pub(crate) element: Option<AnyElement>,
    copy: Option<ViewCopy>,
}

impl PrepaintedView {
    pub(crate) fn uncached(element: AnyElement) -> Self {
        Self {
            element: Some(element),
            copy: None,
        }
    }
}
/// The recordings of every cached copy of a view that shares a [`GlobalElementId`], indexed by
/// [`ViewCopy`].
#[derive(Default)]
struct ViewRecordings(SmallVec<[ViewRecording; 1]>);

impl ViewRecordings {
    /// Returns the first copy that hasn't been drawn this frame, and drops the recordings of
    /// copies that are no longer mounted.
    fn next_copy(&mut self, records: &FrameRecords) -> ViewCopy {
        let Self(recordings) = self;
        let next = recordings
            .iter()
            .position(|recording| !records.is_used_this_frame(recording.record))
            .unwrap_or(recordings.len());
        while recordings.len() > next + 1
            && recordings
                .last()
                .is_some_and(|recording| records.get(recording.record).is_none())
        {
            recordings.pop();
        }
        ViewCopy(u32::try_from(next).expect("a view has fewer than 2^32 copies"))
    }

    fn get(&self, copy: ViewCopy) -> Option<&ViewRecording> {
        let Self(recordings) = self;
        recordings.get(copy.index())
    }

    /// Replaces the recording of `copy`, which must come from [`Self::next_copy`].
    fn set(&mut self, copy: ViewCopy, recording: ViewRecording) {
        let Self(recordings) = self;
        match recordings.get_mut(copy.index()) {
            Some(slot) => *slot = recording,
            None => {
                debug_assert_eq!(copy.index(), recordings.len());
                recordings.push(recording);
            }
        }
    }
}

impl Index<ViewCopy> for ViewRecordings {
    type Output = ViewRecording;

    fn index(&self, copy: ViewCopy) -> &ViewRecording {
        let Self(recordings) = self;
        &recordings[copy.index()]
    }
}

impl IndexMut<ViewCopy> for ViewRecordings {
    fn index_mut(&mut self, copy: ViewCopy) -> &mut ViewRecording {
        let Self(recordings) = self;
        &mut recordings[copy.index()]
    }
}

/// Tells apart cached copies of a view with the same [`GlobalElementId`] in one frame, such as an
/// entity mounted twice under one parent. Counts them in prepaint order.
///
/// Only GPUI creates these, so an [`ElementId::ViewCopy`] never collides with an application's ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ViewCopy(u32);

impl ViewCopy {
    fn index(self) -> usize {
        let Self(index) = self;
        index as usize
    }
}

impl fmt::Display for ViewCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(index) = self;
        write!(f, "{index}")
    }
}

struct ViewRecording {
    record: FrameRecordId,
    cache_key: Option<ViewCacheKey>,
    deferred_parent_depth: Option<u32>,
    /// Reads from both phases, restored during prepaint replay so the window stays subscribed.
    accessed_entities: AccessRecording,
    corner_curve: crate::CornerCurve,
    /// A hover style can clip the view in paint and not in prepaint, or the other way round.
    painted_clip: Option<PaintedClip>,
    /// Whether the view was drawn with accessibility active and gave the tree nothing in
    /// either phase. The tree is built anew in every draw, so only such a view can be reused
    /// while accessibility is active.
    a11y_empty: bool,
}

type PaintedClip = (ContentMask<Pixels>, Option<crate::Point<Pixels>>);

#[derive(PartialEq)]
struct ViewCacheKey {
    bounds: Bounds<Pixels>,
    content_mask: ContentMask<Pixels>,
    content_clip_end: Option<crate::Point<Pixels>>,
    text_style: TextStyle,
    appearance: WindowAppearance,
    image_cache_id: Option<EntityId>,
    rem_size: Pixels,
    client_inset: Option<Pixels>,
    /// Stored as bits so that a NaN opacity still matches itself.
    opacity_bits: u32,
    font_generation: usize,
    /// Whether the view is inside the focused element, which decides its `in_focus` styles.
    within_focused: bool,
}

impl Window {
    fn deferred_groups_match(
        &self,
        record: FrameRecordId,
        parent_depth: u32,
        inherited: &dyn Fn(&SharedString) -> Option<bool>,
    ) -> bool {
        let frame = &self.rendered_frame;
        frame.records.deferred_groups_match(record, |id| {
            let draw = &frame.deferred_draws[id];
            let Some(record) = draw.record else {
                return false;
            };
            let lookup = |name: &SharedString| {
                draw.groups
                    .iter()
                    .rev()
                    .find(|group| group.depth > parent_depth && group.name == *name)
                    .map(|group| group.contains_mouse)
                    .or_else(|| inherited(name))
            };
            frame
                .records
                .outer_groups_match(record, 0, &|id| id.is_hovered(self), &|name| {
                    lookup(name).map(|inside| (0, inside))
                })
                && self.deferred_groups_match(record, 0, &lookup)
        })
    }

    #[inline(never)]
    pub(crate) fn prepaint_view(
        &mut self,
        entity_id: EntityId,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Option<AnyElement>,
        cx: &mut App,
        render: &mut dyn FnMut(&mut Window, &mut App) -> AnyElement,
    ) -> PrepaintedView {
        self.set_view_id(entity_id);
        self.with_rendered_view(entity_id, |window| {
            if let Some(mut element) = element.take() {
                element.prepaint(window, cx);
                return PrepaintedView::uncached(element);
            }

            window.with_element_state_mut(global_id.unwrap(), |recordings, window| {
                let recordings: &mut ViewRecordings = recordings.get_or_insert_default();
                let copy = recordings.next_copy(&window.rendered_frame.records);
                let cache_key = ViewCacheKey {
                    bounds,
                    content_mask: window.content_mask(),
                    content_clip_end: window.content_clip_end,
                    text_style: window.text_style(),
                    appearance: window.appearance(),
                    image_cache_id: window
                        .image_cache_stack
                        .last()
                        .map(|cache| cache.entity_id()),
                    rem_size: window.rem_size(),
                    client_inset: window.client_inset(),
                    opacity_bits: window.element_opacity().to_bits(),
                    font_generation: window.text_system().font_generation(),
                    within_focused: window.focus.is_some_and(|focused| {
                        window
                            .rendered_frame
                            .dispatch_tree
                            .active_path_contains_focus(focused)
                    }),
                };

                if let Some(recording) = recordings.get(copy)
                    && window.rendered_frame.records.is_reusable(recording.record)
                    && recording.cache_key.as_ref() == Some(&cache_key)
                    && window.outer_groups_match(recording.record)
                    && !window.refreshing
                    // What the recording deferred must not be drawn.
                    && !window.in_invisible_element
                    // A reused view gives the accessibility tree nothing, and what it
                    // deferred is not prepainted again.
                    && (!window.is_a11y_active()
                        || (recording.a11y_empty && recording.deferred_parent_depth.is_none()))
                    && !window.is_view_dirty(entity_id)
                    && recording.deferred_parent_depth.is_none_or(|depth| {
                        depth == window.rendered_frame.records.depth() as u32
                            && window.deferred_groups_match(recording.record, depth, &|name| {
                                window
                                    .prepaint_group_hover
                                    .iter()
                                    .rev()
                                    .find(|group| group.name == *name)
                                    .map(|group| group.contains_mouse)
                            })
                    })
                {
                    window.reuse_prepaint_record(recording.record);
                    cx.replay_accessed_entities(&recording.accessed_entities);
                    return PrepaintedView {
                        element: None,
                        copy: Some(copy),
                    };
                }

                let first_draw = window.rendered_frame.active_deferred_draws.len();
                let a11y_before = window.a11y.contributions();
                let (record, (element, accessed_entities)) = window.record_prepaint(|window| {
                    cx.detect_accessed_entities(|cx| {
                        window.with_view_copy(copy, |window| {
                            let mut element = render(window, cx);
                            element.layout_as_root(
                                Size::<AvailableSpace>::from(bounds.size),
                                window,
                                cx,
                            );
                            element.prepaint_at(bounds.origin, window, cx);
                            element
                        })
                    })
                });

                if let Some(last) = recordings.get(copy) {
                    let records = &mut window.rendered_frame.records;
                    records.repeat_lines_of(last.record, record);
                }
                recordings.set(
                    copy,
                    ViewRecording {
                        record,
                        cache_key: Some(cache_key),
                        deferred_parent_depth: (window.rendered_frame.active_deferred_draws.len()
                            > first_draw)
                            .then(|| window.rendered_frame.records.depth() as u32),
                        accessed_entities,
                        corner_curve: window.corner_curve,
                        painted_clip: None,
                        a11y_empty: window.a11y.is_active()
                            && window.a11y.contributions() == a11y_before,
                    },
                );
                PrepaintedView {
                    element: Some(element),
                    copy: Some(copy),
                }
            })
        })
    }

    /// Gives elements inside a second or later copy of a cached view their own ids, so that their
    /// state and the recordings of cached views inside them aren't shared with the other copies.
    fn with_view_copy<R>(&mut self, copy: ViewCopy, f: impl FnOnce(&mut Self) -> R) -> R {
        match copy {
            ViewCopy(0) => f(self),
            ViewCopy(1..) => self.with_id(ElementId::ViewCopy(copy), f),
        }
    }

    #[inline(never)]
    pub(crate) fn paint_view(
        &mut self,
        entity_id: EntityId,
        global_id: Option<&GlobalElementId>,
        prepainted: &mut PrepaintedView,
        cx: &mut App,
    ) {
        let PrepaintedView { element, copy } = prepainted;
        self.with_rendered_view(entity_id, |window| {
            let Some(copy) = *copy else {
                element.as_mut().unwrap().paint(window, cx);
                return;
            };

            window.with_element_state_mut::<ViewRecordings, _>(
                global_id.unwrap(),
                |recordings, window| {
                    let recording = &mut recordings.as_mut().unwrap()[copy];
                    let record = recording.record;

                    // Hover and drag-over styles use the current frame's hit test, which isn't
                    // known until prepaint finishes.
                    let opacity_changed = recording
                        .cache_key
                        .as_ref()
                        .is_none_or(|key| key.opacity_bits != window.element_opacity().to_bits());
                    let corner_curve = window.corner_curve;
                    let curve_changed = recording.corner_curve != corner_curve;
                    let clip = (window.content_mask(), window.content_clip_end);
                    let clip_changed = recording.painted_clip.as_ref() != Some(&clip);
                    if let Some(element) = element {
                        let a11y_before = window.a11y.contributions();
                        window.record_paint(record, |window| {
                            cx.extend_accessed_entities(&recording.accessed_entities, |cx| {
                                window.with_view_copy(copy, |window| element.paint(window, cx))
                            });
                        });
                        recording.a11y_empty &= window.a11y.contributions() == a11y_before;
                        recording.corner_curve = corner_curve;
                        recording.painted_clip = Some(clip);
                        if opacity_changed {
                            recording.cache_key = None;
                        }
                    } else {
                        window.reuse_paint_record(record);
                        window.rebind_reused_outer_groups(record, cx);
                        if opacity_changed || curve_changed || clip_changed {
                            window.request_animation_frame();
                        }
                    }
                },
            );
        });
    }
}

pub(super) struct RetainedCanvas {
    view: EntityId,
    record: FrameRecordId,
    paint: fn(&mut Window, &mut App) -> bool,
    font_generation: usize,
    scale: f32,
    viewport: Size<Pixels>,
    child: Option<usize>,
    pub(super) primitives: usize,
}

impl RetainedCanvas {
    pub(super) fn can_repaint(&self, window: &Window, cx: &App) -> bool {
        let frame = &window.rendered_frame;
        let records = &frame.records;
        !window.refreshing
            && window.invalidator.inner.borrow().notified_views.as_slice() == [self.view]
            && window.is_visible()
            && window.scale_factor() == self.scale
            && window.viewport_size() == self.viewport
            && window.text_system().font_generation() == self.font_generation
            && frame.scene.effect_environment == (self.scale, window.appearance)
            && frame.window_active == window.active.get()
            && frame.focus == window.focus
            && frame.active_deferred_draws.is_empty()
            && frame.scene.system_layers.is_empty()
            && frame.scene.native_views.is_empty()
            && window.prompt.is_none()
            && window.tooltip_bounds.is_none()
            && !cx.has_active_drag()
            && !window.drag_drawn
            && !window.is_a11y_active()
            && records
                .paint_child(records.root(), 0)
                .is_some_and(|child| child.record == self.record)
            && records.paint_child(records.root(), 1).is_none()
            && records.is_reusable(self.record)
    }
}

impl Window {
    #[doc = "Reuse layout and event dispatch when the window's sole cached canvas is notified. The canvas must own all drawing. Return false before painting to request normal rendering."]
    pub fn retain_canvas(&mut self, paint: fn(&mut Window, &mut App) -> bool) {
        self.invalidator.debug_assert_paint();
        #[cfg(any(feature = "inspector", debug_assertions))]
        if self.inspector.is_some() {
            return;
        }
        if self.rendered_frame.records.depth() == 1
            && self.rendered_frame.scene.len() == 0
            && self.element_opacity == 1.
            && !self.is_a11y_active()
        {
            self.canvas = Some(RetainedCanvas {
                view: self.current_view(),
                record: self.rendered_frame.records.current_id(),
                paint,
                font_generation: self.text_system().font_generation(),
                scale: self.scale_factor(),
                viewport: self.viewport_size(),
                child: None,
                primitives: 0,
            });
        }
    }

    #[doc = "Keep a cached child at its original position in the canvas paint order."]
    pub fn replay_canvas_child(&mut self) {
        self.invalidator.debug_assert_paint();
        let child = self.next_canvas_child().unwrap();
        self.rendered_frame
            .records
            .current()
            .paint_operations
            .push_child(PaintChild::Still(child));
    }

    fn next_canvas_child(&mut self) -> Option<FrameRecordId> {
        let index = self.canvas.as_mut()?.child.as_mut()?;
        let child = self.rendered_frame.records.current().paint_children[*index].record;
        *index += 1;
        Some(child)
    }

    #[doc = "Record a vertical strip of glyphs, images and solid quads once. Repaint it at a whole-device-pixel offset with the same children in the same order."]
    pub fn paint_scroll_band(
        &mut self,
        viewport: Bounds<Pixels>,
        extent: Bounds<Pixels>,
        offset: Pixels,
        paint: impl FnOnce(&mut Window),
    ) -> bool {
        if self
            .canvas
            .as_ref()
            .is_none_or(|canvas| canvas.record != self.rendered_frame.records.current_id())
        {
            return false;
        }
        let mask = self
            .cover_bounds(viewport)
            .intersect(&self.snapped_content_mask.bounds);
        let down = crate::ScaledPixels((offset.0 * self.scale_factor).round());
        if let Some(child) = self.next_canvas_child() {
            self.rendered_frame
                .records
                .current()
                .paint_operations
                .push_child(PaintChild::Scrolled(child, down, mask.top(), mask.bottom()));
            return true;
        }
        self.rendered_frame
            .records
            .begin_scroll_band(down, mask.top(), mask.bottom());
        self.content_mask_stack.push(ContentMask { bounds: extent });
        let end = self.content_clip_end.replace(extent.bottom_right());
        self.sync_snapped_content_mask();
        paint(self);
        self.content_mask_stack.pop();
        self.content_clip_end = end;
        self.sync_snapped_content_mask();
        self.rendered_frame.records.end_record();
        true
    }

    pub(super) fn repaint_canvas(&mut self, canvas: RetainedCanvas, cx: &mut App) -> bool {
        self.invalidator.set_phase(super::DrawPhase::Paint);
        self.rendered_frame.records.repaint_canvas(canvas.record);
        let RetainedCanvas {
            view,
            record,
            paint,
            ..
        } = canvas;
        self.canvas = Some(RetainedCanvas {
            child: Some(0),
            ..canvas
        });
        let painted = self.with_rendered_view(view, |window| paint(window, cx));
        self.rendered_frame.records.end_record();
        if !painted {
            self.canvas = None;
            self.invalidator.set_phase(super::DrawPhase::None);
            return false;
        }
        let scene = &mut self.rendered_frame.scene;
        scene.clear();
        scene.set_viewport(Bounds::new(
            Default::default(),
            self.viewport_size.scale(self.scale_factor),
        ));
        self.rendered_frame.records.flatten_record(record, scene);
        crate::path::finish_frame();
        self.canvas.as_mut().unwrap().child = None;
        true
    }
}

#[cfg(test)]
mod a11y_reuse_tests;

#[cfg(test)]
mod corner_curve_tests;

#[cfg(test)]
mod hover_clip_tests;

#[cfg(test)]
#[gpui::test]
fn cached_view_follows_client_inset(cx: &mut crate::TestAppContext) {
    use crate::{
        AppContext, Context, Entity, IntoElement, Render, StyleRefinement, Styled, div, px,
    };

    struct Child {
        renders: usize,
        inset: Option<Pixels>,
    }

    impl Render for Child {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            self.inset = window.client_inset();
            div()
        }
    }

    struct Root(Entity<Child>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0
                .clone()
                .cached(StyleRefinement::default().size(px(40.)))
        }
    }

    let child = cx.new(|_| Child {
        renders: 0,
        inset: None,
    });
    let (root, mut cx) = cx.add_window_view(|_, _| Root(child.clone()));
    let cx = &mut cx;
    let mut draw = |inset| {
        cx.update(|window, _| window.set_client_inset(inset));
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked_with_frame();
        child.read_with(cx, |child, _| (child.renders, child.inset))
    };

    let (initial, inset) = draw(px(4.));
    assert_eq!(inset, Some(px(4.)));
    assert_eq!(draw(px(8.)), (initial + 1, Some(px(8.))));
    assert_eq!(draw(px(8.)), (initial + 1, Some(px(8.))));
}

#[cfg(test)]
#[gpui::test]
fn moving_canvas_keeps_layout_and_dispatch_until_invalidated(cx: &mut crate::TestAppContext) {
    use crate::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, StyleRefinement, Styled,
        canvas, div, fill, point, px, red, size,
    };

    struct Page;
    struct Root(Entity<Page>, usize);
    fn strip(window: &mut Window, offset: Pixels) {
        let viewport = Bounds::new(point(px(0.), px(2.)), size(px(10.), px(4.)));
        let extent = Bounds::new(point(px(0.), px(-3.)), size(px(10.), px(12.)));
        assert!(
            window.paint_scroll_band(viewport, extent, offset, |window| {
                assert_eq!(offset, px(0.));
                for y in [-2., 2., 6.] {
                    window.paint_quad(fill(
                        Bounds::new(point(px(1.), px(y)), size(px(4.), px(4.))),
                        red(),
                    ));
                }
            })
        );
    }
    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.1 += 1;
            div().size_full().child(
                self.0
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
        }
    }
    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            canvas(
                |_, _, _| (),
                |_, _, window, _| {
                    window.retain_canvas(moved);
                    strip(window, px(0.));
                },
            )
            .size_full()
        }
    }
    fn moved(window: &mut Window, _: &mut App) -> bool {
        strip(window, px(1.));
        true
    }
    let page = cx.new(|_| Page);
    let (root, mut cx) = cx.add_window_view(|_, _| Root(page.clone(), 0));
    let cx = &mut cx;
    cx.update(|window, _| window.refresh());
    cx.run_until_parked_with_frame();
    let root_id = root.entity_id();
    let initial = root.read_with(cx, |root, _| root.1);
    let record = cx.update(|window, _| window.rendered_frame.records.root());
    for _ in 0..3 {
        cx.update(|_, cx| cx.notify(page.entity_id()));
        cx.run_until_parked_with_frame();
        assert_eq!(root.read_with(cx, |root, _| root.1), initial);
        cx.update(|window, _| {
            assert_eq!(window.rendered_frame.records.root(), record);
            let quads = &window.rendered_frame.scene.quads;
            assert_eq!(quads.len(), 2);
            assert_eq!(quads[0].bounds.origin.y.0, -window.scale_factor());
            assert_eq!(quads[1].bounds.origin.y.0, 3. * window.scale_factor());
            for quad in quads {
                assert_eq!(quad.content_mask.bounds.top().0, 2. * window.scale_factor());
                assert_eq!(
                    quad.content_mask.bounds.bottom().0,
                    6. * window.scale_factor()
                );
            }
        });
    }
    cx.update(|_, cx| {
        cx.notify(page.entity_id());
        cx.notify(root_id);
    });
    cx.run_until_parked_with_frame();
    assert_eq!(root.read_with(cx, |root, _| root.1), initial + 1);
    cx.update(|window, _| {
        assert_eq!(
            window.rendered_frame.scene.quads[0].bounds.origin.y.0,
            2. * window.scale_factor()
        );
    });
}
