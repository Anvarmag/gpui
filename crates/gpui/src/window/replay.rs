use crate::app::AccessRecording;
use crate::window::frame_records::{FrameRecordId, FrameRecords};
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
