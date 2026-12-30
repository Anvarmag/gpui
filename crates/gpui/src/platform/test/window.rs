use crate::{
    AnyWindowHandle, BackdropEffect, Bounds, Capslock, Decorations, DevicePixels, DisplayId,
    DrawOutcome, EffectBuild, EffectState, GpuSpecs, HeadlessAtlas, Modifiers, NativeViewId,
    Pixels, Platform, PlatformAtlas, PlatformDisplay, PlatformHeadlessRenderer, PlatformWindow,
    Point, PromptButton, RequestFrameOptions, Scene, Size, TextInputConfiguration,
    TextInputStateChange, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowCallbacks, WindowInsets, WindowParams, WindowVisibility, platform::test::TestPlatform,
};
use gpui_util::ResultExt as _;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
};

#[cfg(any(test, feature = "test-support"))]
mod simulation;

pub(super) struct TestWindowState {
    a11y_callbacks: Option<crate::A11yCallbacks>,
    a11y_window_bounds: Option<Bounds<Pixels>>,
    #[cfg(any(test, feature = "bench-support"))]
    a11y_tree_updates: usize,
    #[cfg(any(test, feature = "bench-support"))]
    last_a11y_tree_nodes: usize,
    bounds: Bounds<Pixels>,
    handle: AnyWindowHandle,
    display: Rc<dyn PlatformDisplay>,
    #[cfg(test)]
    requested_display_id: Option<DisplayId>,
    #[cfg(test)]
    requested_popup: Option<crate::popup::PopupOptions>,
    #[cfg(test)]
    ime_position: Option<Bounds<Pixels>>,
    #[cfg(test)]
    input_region: Option<Vec<Bounds<Pixels>>>,
    #[cfg(test)]
    client_inset: Option<Pixels>,
    #[cfg(test)]
    min_size: Option<Size<Pixels>>,
    #[cfg(all(
        test,
        any(target_os = "linux", target_os = "freebsd"),
        feature = "wayland"
    ))]
    client_corner_radii: Option<crate::Corners<Pixels>>,
    #[cfg(all(
        test,
        any(target_os = "linux", target_os = "freebsd"),
        feature = "wayland"
    ))]
    exclusive_zone: Option<Pixels>,
    title: Option<String>,
    #[cfg(target_os = "macos")]
    edited: bool,
    #[cfg(any(target_os = "macos", test, feature = "test-support"))]
    document_path: Option<std::path::PathBuf>,
    previewed_file: Option<(std::path::PathBuf, Vec<crate::KeybindingKeystroke>)>,
    platform: Weak<TestPlatform>,
    sprite_atlas: Rc<dyn PlatformAtlas>,
    renderer: Option<Box<dyn PlatformHeadlessRenderer>>,
    #[cfg(any(test, feature = "test-support"))]
    system_layers: bool,
    #[cfg(any(test, feature = "test-support"))]
    target: Option<(crate::SystemLayer, crate::BgraImage)>,
    callbacks: Rc<WindowCallbacks>,
    attached_native_views: Rc<Cell<usize>>,
    focused_native_view: Option<NativeViewId>,
    visibility: WindowVisibility,
    hovered: bool,
    visual_viewport: Option<Bounds<Pixels>>,
    insets: WindowInsets,
    virtual_keyboard_requests: usize,
    virtual_keyboard_dismissals: usize,
    frame_wake_count: Rc<Cell<usize>>,
    frame_scheduled: Rc<Cell<bool>>,
    next_draw_outcome: Option<DrawOutcome>,
    keep_unchanged_frames: bool,
    draw_count: usize,
    text_input_configurations: Vec<TextInputConfiguration>,
    text_input_state_changes: Vec<TextInputStateChange>,
    /// Kept while fullscreen, so that leaving fullscreen returns to the maximized state.
    is_maximized: bool,
    is_fullscreen: bool,
    is_active: bool,
    mouse_position: Point<Pixels>,
    modifiers: Modifiers,
    capslock: Capslock,
    minimize_count: usize,
    window_move_count: usize,
    window_menu_position: Option<Point<Pixels>>,
    scale_factor: f32,
    appearance: WindowAppearance,
    background_appearance: WindowBackgroundAppearance,
    supports_subpixel_rendering: bool,
    decorations: Decorations,
    external_drag_files: Vec<(PathBuf, bool)>,
    external_drag_text: Option<crate::TextDrag>,
    start_external_drag_result: bool,
}

/// A simulated window. Clones and windows from [`TestPlatform::window`] inspect
/// the same state, but don't keep the window open.
pub struct TestWindow {
    pub(super) state: Rc<RefCell<TestWindowState>>,
    /// Only the window that GPUI owns has a registration.
    _registration: Option<WindowRegistration>,
}

impl Clone for TestWindow {
    fn clone(&self) -> Self {
        Self::from_state(self.state.clone())
    }
}

/// Lists a window on its platform until dropped.
struct WindowRegistration {
    platform: Weak<TestPlatform>,
    id: crate::WindowId,
}

impl Drop for WindowRegistration {
    fn drop(&mut self) {
        if let Some(platform) = self.platform.upgrade() {
            platform.remove_window(self.id);
        }
    }
}

// Test windows are not backed by a real platform window, so there is no raw
// handle to report; `NotSupported` is `raw_window_handle`'s variant for exactly this.
impl HasWindowHandle for TestWindow {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl HasDisplayHandle for TestWindow {
    fn display_handle(
        &self,
    ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        Err(raw_window_handle::HandleError::NotSupported)
    }
}

impl TestWindow {
    #[cfg(any(test, feature = "test-support"))]
    #[doc = "Compose an opaque system target in software during headless captures."]
    pub fn simulate_system_layers(&self, enabled: bool) {
        let mut state = self.state.borrow_mut();
        state.system_layers = enabled;
        state.target = None;
    }

    pub(super) fn from_state(state: Rc<RefCell<TestWindowState>>) -> Self {
        Self {
            state,
            _registration: None,
        }
    }

    #[cfg(feature = "bench-support")]
    pub(crate) fn take_gpu_stats(&self) -> anyhow::Result<crate::GpuStats> {
        match self.state.borrow_mut().renderer.as_mut() {
            Some(renderer) => renderer.take_gpu_stats(),
            None => Err(crate::GpuStatsUnsupported.into()),
        }
    }

    pub(crate) fn new(
        handle: AnyWindowHandle,
        params: WindowParams,
        platform: Weak<TestPlatform>,
        display: Rc<dyn PlatformDisplay>,
        appearance: WindowAppearance,
        renderer: Option<Box<dyn PlatformHeadlessRenderer>>,
    ) -> Self {
        let sprite_atlas: Rc<dyn PlatformAtlas> = match &renderer {
            Some(r) => r.sprite_atlas(),
            None => Rc::new(HeadlessAtlas::default()),
        };
        let registration = WindowRegistration {
            platform: platform.clone(),
            id: handle.window_id(),
        };
        let (is_maximized, is_fullscreen) = match params.window_bounds {
            WindowBounds::Windowed(_) => (false, false),
            WindowBounds::Maximized(_) => (true, false),
            WindowBounds::Fullscreen(_) => (false, true),
        };
        let state = TestWindowState {
            a11y_callbacks: None,
            a11y_window_bounds: None,
            #[cfg(any(test, feature = "bench-support"))]
            a11y_tree_updates: 0,
            #[cfg(any(test, feature = "bench-support"))]
            last_a11y_tree_nodes: 0,
            bounds: params.window_bounds.get_bounds(),
            display,
            #[cfg(test)]
            requested_display_id: params.display_id,
            #[cfg(test)]
            requested_popup: match params.kind {
                crate::WindowKind::AnchoredPopup(options) => Some(options),
                _ => None,
            },
            #[cfg(test)]
            ime_position: None,
            #[cfg(test)]
            input_region: None,
            #[cfg(test)]
            client_inset: None,
            #[cfg(test)]
            min_size: params.window_min_size,
            #[cfg(all(
                test,
                any(target_os = "linux", target_os = "freebsd"),
                feature = "wayland"
            ))]
            client_corner_radii: None,
            #[cfg(all(
                test,
                any(target_os = "linux", target_os = "freebsd"),
                feature = "wayland"
            ))]
            exclusive_zone: None,
            platform,
            handle,
            sprite_atlas,
            renderer,
            #[cfg(any(test, feature = "test-support"))]
            system_layers: false,
            #[cfg(any(test, feature = "test-support"))]
            target: None,
            callbacks: Rc::default(),
            title: params
                .titlebar
                .and_then(|bar| bar.title)
                .map(|title| title.to_string()),
            #[cfg(target_os = "macos")]
            edited: false,
            #[cfg(any(target_os = "macos", test, feature = "test-support"))]
            document_path: None,
            previewed_file: None,
            visibility: WindowVisibility::Visible,
            hovered: false,
            visual_viewport: None,
            insets: WindowInsets::default(),
            virtual_keyboard_requests: 0,
            virtual_keyboard_dismissals: 0,
            attached_native_views: Rc::new(Cell::new(0)),
            focused_native_view: None,
            frame_wake_count: Rc::new(Cell::new(0)),
            frame_scheduled: Rc::default(),
            next_draw_outcome: None,
            keep_unchanged_frames: false,
            draw_count: 0,
            text_input_configurations: Vec::new(),
            text_input_state_changes: Vec::new(),
            is_maximized,
            is_fullscreen,
            is_active: false,
            mouse_position: Point::default(),
            modifiers: Modifiers::default(),
            capslock: Capslock::default(),
            minimize_count: 0,
            window_move_count: 0,
            window_menu_position: None,
            // Preserve the test platform's historical 2x default.
            scale_factor: 2.0,
            appearance,
            background_appearance: WindowBackgroundAppearance::Opaque,
            supports_subpixel_rendering: false,
            decorations: Decorations::default(),
            external_drag_files: Vec::new(),
            external_drag_text: None,
            start_external_drag_result: false,
        };
        Self {
            state: Rc::new(RefCell::new(state)),
            _registration: Some(registration),
        }
    }

    #[cfg(feature = "bench-support")]
    pub(crate) fn a11y_tree_update_stats(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.a11y_tree_updates, state.last_a11y_tree_nodes)
    }

    #[cfg(any(test, feature = "test-support", feature = "bench-support"))]
    pub(crate) fn simulate_accessibility_activation(&self) {
        let callbacks = self.state.borrow_mut().a11y_callbacks.take();
        if let Some(callbacks) = callbacks {
            (callbacks.activation)();
            self.state
                .borrow_mut()
                .a11y_callbacks
                .get_or_insert(callbacks);
        }
    }

    /// Deliver a platform tick even without a pending request. Use default
    /// options to exercise normal frame pacing. Call between updates.
    pub fn simulate_frame_request(&self, options: RequestFrameOptions) -> bool {
        let requested = self.callbacks().request_frame.with(|callback| {
            self.state.borrow_mut().frame_scheduled.set(false);
            callback(options);
        });
        requested.is_some()
    }

    /// Returns whether a display tick is pending, even if no redraw is needed.
    pub fn frame_scheduled(&self) -> bool {
        self.state.borrow().frame_scheduled.get()
    }

    /// Resizes the window in logical pixels and notifies the application.
    pub fn simulate_resize(&self, size: Size<Pixels>) {
        let scale_factor = self.scale_factor();
        self.state.borrow_mut().bounds.size = size;
        let callbacks = self.callbacks();
        callbacks
            .resize
            .with(|callback| callback(size, scale_factor));
    }

    pub(crate) fn simulate_active_status_change(&self, active: bool) {
        self.state.borrow_mut().is_active = active;
        let callbacks = self.callbacks();
        callbacks
            .active_status_change
            .with(|callback| callback(active));
    }

    /// Applies the platform's appearance and notifies the application if it changed.
    pub(super) fn set_appearance(&self, appearance: WindowAppearance) {
        let previous = std::mem::replace(&mut self.state.borrow_mut().appearance, appearance);
        if previous != appearance {
            self.callbacks()
                .appearance_changed
                .with(|callback| callback());
        }
    }

    /// Sets the [`DrawOutcome`] returned by the next [`PlatformWindow::draw`] call.
    #[cfg(all(test, feature = "profiler"))]
    pub(crate) fn set_next_draw_outcome(&self, outcome: DrawOutcome) {
        self.state.borrow_mut().next_draw_outcome = Some(outcome);
    }

    /// Makes every scene that isn't required to be presented count as already on screen.
    #[cfg(all(test, feature = "profiler"))]
    pub(crate) fn keep_unchanged_frames(&self, keep: bool) {
        self.state.borrow_mut().keep_unchanged_frames = keep;
    }

    /// Runs an application's request from the foreground executor, as the native
    /// backends do, so that it takes effect after the current update.
    fn request(&self, apply: impl FnOnce(Self) + 'static) {
        let Some(platform) = self.state.borrow().platform.upgrade() else {
            return;
        };
        let state = Rc::downgrade(&self.state);
        platform
            .foreground_executor()
            .spawn(async move {
                if let Some(state) = state.upgrade() {
                    apply(Self::from_state(state));
                }
            })
            .detach();
    }

    /// Changes the window's geometry and notifies the application.
    fn change_bounds(&self, bounds: Bounds<Pixels>, display_changed: bool) {
        let prev = std::mem::replace(&mut self.state.borrow_mut().bounds, bounds);
        if display_changed {
            self.callbacks().display_changed.with(|callback| callback());
        }
        if prev.size != bounds.size {
            self.simulate_resize(bounds.size);
        } else if prev.origin != bounds.origin {
            self.callbacks().moved.with(|callback| callback());
        }
    }

    fn report_size_later(&self) {
        self.request(|window| window.simulate_resize(window.bounds().size));
    }
}

impl PlatformWindow for TestWindow {
    fn a11y_init(&self, callbacks: crate::A11yCallbacks) {
        self.state.borrow_mut().a11y_callbacks = Some(callbacks);
    }

    #[cfg(any(test, feature = "bench-support"))]
    fn a11y_tree_update(&self, tree_update: accesskit::TreeUpdate) {
        let mut state = self.state.borrow_mut();
        state.a11y_tree_updates += 1;
        state.last_a11y_tree_nodes = tree_update.nodes.len();
    }

    fn a11y_update_window_bounds(&self) {
        let mut state = self.state.borrow_mut();
        state.a11y_window_bounds = Some(state.bounds);
    }

    fn visual_viewport_bounds(&self) -> Bounds<Pixels> {
        let state = self.state.borrow();
        state
            .visual_viewport
            .unwrap_or_else(|| Bounds::new(Point::default(), state.bounds.size))
    }

    fn insets(&self) -> WindowInsets {
        self.state.borrow().insets.clone()
    }

    fn show_soft_keyboard(&self) {
        self.state.borrow_mut().virtual_keyboard_requests += 1;
    }

    fn hide_soft_keyboard(&self) {
        self.state.borrow_mut().virtual_keyboard_dismissals += 1;
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.state.borrow().bounds
    }

    fn window_bounds(&self) -> WindowBounds {
        let state = self.state.borrow();
        if state.is_fullscreen {
            WindowBounds::Fullscreen(state.bounds)
        } else if state.is_maximized {
            WindowBounds::Maximized(state.bounds)
        } else {
            WindowBounds::Windowed(state.bounds)
        }
    }

    fn is_maximized(&self) -> bool {
        let state = self.state.borrow();
        state.is_maximized && !state.is_fullscreen
    }

    fn content_size(&self) -> Size<Pixels> {
        self.bounds().size
    }

    fn resize(&mut self, size: Size<Pixels>) {
        self.request(move |window| {
            let origin = window.bounds().origin;
            window.change_bounds(Bounds { origin, size }, false);
        });
    }

    fn set_bounds(&mut self, bounds: Bounds<Pixels>, display_id: Option<DisplayId>) {
        if self.is_fullscreen() || self.is_maximized() {
            return;
        }
        let display_changed = if let Some(display_id) = display_id {
            let platform = self.state.borrow().platform.upgrade();
            let Some(display) =
                platform.and_then(|p| p.displays().into_iter().find(|d| d.id() == display_id))
            else {
                return;
            };
            let previous = std::mem::replace(&mut self.state.borrow_mut().display, display);
            previous.id() != display_id
        } else {
            false
        };
        self.request(move |window| {
            window.change_bounds(bounds, display_changed);
        });
    }

    fn scale_factor(&self) -> f32 {
        self.state.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        self.state.borrow().appearance
    }

    fn display(&self) -> Option<std::rc::Rc<dyn crate::PlatformDisplay>> {
        Some(self.state.borrow().display.clone())
    }

    fn mouse_position(&self) -> Point<Pixels> {
        self.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.state.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        self.state.borrow().capslock
    }

    fn set_text_input_configuration(&mut self, configuration: TextInputConfiguration) {
        self.state
            .borrow_mut()
            .text_input_configurations
            .push(configuration);
    }

    fn text_input_state_changed(&self, change: TextInputStateChange) {
        self.state
            .borrow_mut()
            .text_input_state_changes
            .push(change);
    }

    fn prompt(
        &self,
        _level: crate::PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> Option<futures::channel::oneshot::Receiver<usize>> {
        Some(
            self.state
                .borrow_mut()
                .platform
                .upgrade()
                .expect("platform dropped")
                .prompt(msg, detail, answers),
        )
    }

    fn activate(&self) {
        let state = self.state.borrow();
        if let Some(platform) = state.platform.upgrade()
            && platform.window(state.handle).is_some()
        {
            platform.set_active_window(Some(state.handle));
        }
    }

    fn is_active(&self) -> bool {
        self.state.borrow().is_active
    }

    fn visibility(&self) -> WindowVisibility {
        self.state.borrow().visibility
    }

    fn is_hovered(&self) -> bool {
        self.state.borrow().hovered
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.state.borrow_mut().background_appearance
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        self.state.borrow_mut().supports_subpixel_rendering
    }

    fn get_title(&self) -> String {
        self.state.borrow().title.clone().unwrap_or_default()
    }

    fn set_title(&mut self, title: &str) {
        self.state.borrow_mut().title = Some(title.to_owned());
    }

    fn set_background_appearance(&self, background: WindowBackgroundAppearance) {
        self.state.borrow_mut().background_appearance = background;
    }

    #[cfg(target_os = "macos")]
    fn set_edited(&mut self, edited: bool) {
        self.state.borrow_mut().edited = edited;
    }

    #[cfg(target_os = "macos")]
    fn set_document_path(&self, path: Option<&std::path::Path>) {
        self.state.borrow_mut().document_path = path.map(|p| p.to_path_buf());
    }

    #[cfg(target_os = "macos")]
    fn toggle_simple_fullscreen(&self) {}

    #[cfg(target_os = "macos")]
    fn is_simple_fullscreen(&self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    fn set_traffic_light_position(&self, _position: Point<Pixels>) {}

    #[cfg(target_os = "macos")]
    fn tabbed_windows(&self) -> Option<Vec<crate::SystemWindowTab>> {
        None
    }

    #[cfg(target_os = "macos")]
    fn tab_bar_visible(&self) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    fn merge_all_windows(&self) {}

    #[cfg(target_os = "macos")]
    fn move_tab_to_new_window(&self) {}

    #[cfg(target_os = "macos")]
    fn toggle_window_tab_overview(&self) {}

    #[cfg(target_os = "macos")]
    fn set_tabbing_identifier(&self, _identifier: Option<String>) {}

    fn can_preview_files(&self) -> bool {
        true
    }

    fn preview_file(
        &self,
        path: &std::path::Path,
        dismiss_keystrokes: Vec<crate::KeybindingKeystroke>,
    ) {
        self.state.borrow_mut().previewed_file = Some((path.to_path_buf(), dismiss_keystrokes));
    }

    #[cfg(target_os = "macos")]
    fn show_character_palette(&self) {}

    fn minimize(&self) {
        self.state.borrow_mut().minimize_count += 1;
    }

    /// Like [`Self::toggle_fullscreen`], keeps the bounds and reports a resize later.
    fn zoom(&self) {
        {
            let mut state = self.state.borrow_mut();
            if state.is_fullscreen {
                return;
            }
            state.is_maximized = !state.is_maximized;
        }
        self.report_size_later();
    }

    fn toggle_fullscreen(&self) {
        {
            let mut state = self.state.borrow_mut();
            state.is_fullscreen = !state.is_fullscreen;
        }
        self.report_size_later();
    }

    fn is_fullscreen(&self) -> bool {
        self.state.borrow().is_fullscreen
    }

    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        let state = self.state.borrow();
        let frame_wake_count = state.frame_wake_count.clone();
        let frame_scheduled = state.frame_scheduled.clone();
        Some(Rc::new(move || {
            frame_wake_count.set(frame_wake_count.get() + 1);
            frame_scheduled.set(true);
        }))
    }

    fn callbacks(&self) -> Rc<WindowCallbacks> {
        self.state.borrow().callbacks.clone()
    }

    fn schedule_frame(&self) {
        self.state.borrow().frame_scheduled.set(true);
    }

    /// Counts the view as attached without ever reading `_view`, so tests may
    /// pass a dangling pointer.
    unsafe fn attach_native_view(
        &self,
        _id: NativeViewId,
        _view: std::ptr::NonNull<std::ffi::c_void>,
    ) -> Option<Box<dyn std::any::Any>> {
        struct Attachment(Rc<Cell<usize>>);

        impl Drop for Attachment {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }

        let attached_native_views = self.state.borrow().attached_native_views.clone();
        attached_native_views.set(attached_native_views.get() + 1);
        Some(Box::new(Attachment(attached_native_views)))
    }

    fn set_focused_native_view(&self, id: Option<NativeViewId>) {
        self.state.borrow_mut().focused_native_view = id;
    }

    #[cfg(any(test, feature = "test-support"))]
    fn system_layer_target(&self, layer: &crate::SystemLayer) -> Option<crate::LayerTarget> {
        let state = self.state.borrow();
        if !state.system_layers || !layer.opaque || layer.opacity != 1.0 {
            return None;
        }
        Some(match &state.target {
            Some((old, _))
                if old.id == layer.id
                    && old.revision == layer.revision
                    && old.size == layer.size =>
            {
                crate::LayerTarget::Reuse
            }
            _ => crate::LayerTarget::Draw,
        })
    }

    fn draw_if_changed(&self, scene: &Scene) -> DrawOutcome {
        if self.state.borrow_mut().keep_unchanged_frames {
            return DrawOutcome::Unchanged;
        }
        self.draw(scene)
    }

    fn draw(&self, scene: &Scene) -> DrawOutcome {
        let scale_factor = self.scale_factor();
        let mut state = self.state.borrow_mut();
        state.draw_count += 1;
        if let Some(outcome) = state.next_draw_outcome.take()
            && outcome != DrawOutcome::Presented
        {
            return outcome;
        }
        // A successful presentation is followed by a compositor callback.
        state.frame_scheduled.set(true);
        let device_size: Size<DevicePixels> = state.bounds.size.to_device_pixels(scale_factor);
        if let Some(renderer) = &mut state.renderer {
            renderer.render_scene(scene, device_size).warn_on_err();
        }
        DrawOutcome::Presented
    }

    fn sprite_atlas(&self) -> Rc<dyn PlatformAtlas> {
        self.state.borrow().sprite_atlas.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn render_to_image(&self, scene: &Scene) -> anyhow::Result<crate::BgraImage> {
        let scale_factor = self.scale_factor();
        let mut state = self.state.borrow_mut();
        let size = state.bounds.size;
        let TestWindowState {
            renderer, target, ..
        } = &mut *state;
        if let Some(renderer) = renderer {
            let device_size: Size<DevicePixels> = size.to_device_pixels(scale_factor);
            let image = renderer.render_scene_to_image(scene, device_size)?;
            if scene.system_layers.is_empty() {
                *target = None;
                return Ok(image);
            }
            let [frame] = scene.system_layers.as_slice() else {
                anyhow::bail!("expected one system target");
            };
            let layer = &frame.layer;
            if let Some(content) = &frame.content {
                *target = Some((
                    layer.clone(),
                    renderer.render_scene_to_image(content, layer.size)?,
                ));
            }
            let (_, buffer) = target
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("missing system target"))?;
            let mut bytes = image.into_bytes();
            let visible = Bounds::new(layer.position, layer.crop.size)
                .intersect(&layer.clip)
                .intersect(&Bounds::new(Point::default(), device_size));
            let source = layer.crop.origin + (visible.origin - layer.position);
            for y in 0..visible.size.height.0 {
                let from = ((source.y.0 + y) * layer.size.width.0 + source.x.0) as usize * 4;
                let to = ((visible.origin.y.0 + y) * device_size.width.0 + visible.origin.x.0)
                    as usize
                    * 4;
                let len = visible.size.width.0 as usize * 4;
                bytes[to..to + len].copy_from_slice(&buffer.as_bytes()[from..from + len]);
            }
            crate::BgraImage::from_bgra(
                device_size.width.0 as u32,
                device_size.height.0 as u32,
                bytes,
            )
        } else {
            anyhow::bail!("render_to_image not available: no HeadlessRenderer configured")
        }
    }

    #[cfg(target_os = "windows")]
    fn get_raw_handle(&self) -> windows::Win32::Foundation::HWND {
        unimplemented!()
    }

    fn show_window_menu(&self, position: Point<Pixels>) {
        self.state.borrow_mut().window_menu_position = Some(position);
    }

    fn start_window_move(&self) {
        self.state.borrow_mut().window_move_count += 1;
    }

    fn can_start_external_drag(&self) -> bool {
        true
    }

    fn start_external_drag(&self, payload: &crate::ExternalDragPayload) -> bool {
        let mut state = self.state.borrow_mut();
        match payload {
            crate::ExternalDragPayload::Files(paths) => {
                state.external_drag_files.extend_from_slice(paths.entries());
            }
            crate::ExternalDragPayload::Text(text) => {
                state.external_drag_text = Some(text.clone());
            }
        }
        state.start_external_drag_result
    }

    fn update_ime_position(&self, _bounds: Bounds<Pixels>) {
        #[cfg(test)]
        {
            self.state.borrow_mut().ime_position = Some(_bounds);
        }
    }

    #[cfg(test)]
    fn set_input_region(&self, region: Option<&[Bounds<Pixels>]>) {
        self.state.borrow_mut().input_region = region.map(<[_]>::to_vec);
    }

    #[cfg(test)]
    fn set_client_inset(&self, inset: Pixels) {
        self.state.borrow_mut().client_inset = Some(inset);
    }

    #[cfg(test)]
    fn set_min_size(&mut self, size: Option<Size<Pixels>>) {
        self.state.borrow_mut().min_size = size;
    }

    fn supports_backdrop_effects(&self) -> bool {
        self.state
            .borrow()
            .renderer
            .as_ref()
            .is_some_and(|renderer| renderer.supports_backdrop_effects())
    }

    fn prepare_backdrop_effect(
        &self,
        effect: &BackdropEffect,
    ) -> (EffectState, Option<EffectBuild>) {
        match &self.state.borrow().renderer {
            Some(renderer) => renderer.prepare_backdrop_effect(effect),
            None => (EffectState::unsupported(), None),
        }
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        None
    }

    fn window_decorations(&self) -> Decorations {
        self.state.borrow().decorations
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn request_decorations(&self, _decorations: crate::WindowDecorations) {}

    if_x11! {
        fn map_window(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
    }

    if_wayland! {
        fn set_exclusive_zone(&self, _zone: Pixels) {
            #[cfg(test)]
            {
                self.state.borrow_mut().exclusive_zone = Some(_zone);
            }
        }

        fn set_exclusive_edge(&self, _edge: crate::layer_shell::Anchor) {}

        fn set_client_corner_radii(&self, _radii: crate::Corners<Pixels>) {
            #[cfg(test)]
            {
                self.state.borrow_mut().client_corner_radii = Some(_radii);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        AppContext as _, Bounds, Empty, TestAppContext, WindowBounds, WindowOptions, point, px,
        size,
    };
    use std::{cell::Cell, rc::Rc};

    #[gpui::test]
    fn window_management_requests_do_not_panic(cx: &mut TestAppContext) {
        let cx = &mut cx.add_empty_window();

        cx.update(|window, cx| {
            window.minimize_window();
            window.start_window_move();
            window.show_window_menu(point(px(1.), px(1.)));
            cx.reveal_path(std::path::Path::new("file.txt"));
        });
    }

    #[gpui::test]
    async fn maximized_window_opens_and_restores(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(400.), px(300.)));
        let window = cx
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Maximized(bounds)),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Empty),
                )
            })
            .await
            .unwrap();
        cx.run_until_parked();

        let notifications = Rc::new(Cell::new(0));
        window
            .update(cx, {
                let notifications = notifications.clone();
                |_, window, cx| {
                    cx.observe_window_bounds(window, move |_, _, _| {
                        notifications.set(notifications.get() + 1)
                    })
                    .detach();
                }
            })
            .unwrap();
        let state = |cx: &mut TestAppContext| {
            window
                .update(cx, |_, window, _| {
                    (window.is_maximized(), window.window_bounds())
                })
                .unwrap()
        };
        assert_eq!(state(cx), (true, WindowBounds::Maximized(bounds)));

        window
            .update(cx, |_, window, _| window.zoom_window())
            .unwrap();
        cx.run_until_parked();

        assert_eq!(state(cx), (false, WindowBounds::Windowed(bounds)));
        assert_eq!(notifications.get(), 1);
    }

    #[gpui::test]
    async fn fullscreen_window_reports_fullscreen_bounds(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(400.), px(300.)));
        let window = cx
            .update(|cx| {
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Fullscreen(bounds)),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Empty),
                )
            })
            .await
            .unwrap();
        cx.run_until_parked();
        let window_bounds = |cx: &mut TestAppContext| {
            window
                .update(cx, |_, window, _| window.window_bounds())
                .unwrap()
        };
        assert_eq!(window_bounds(cx), WindowBounds::Fullscreen(bounds));

        window
            .update(cx, |_, window, _| window.toggle_fullscreen())
            .unwrap();
        cx.run_until_parked();

        assert_eq!(window_bounds(cx), WindowBounds::Windowed(bounds));
    }
}

#[cfg(test)]
mod callback_tests {
    use super::*;
    use crate::{Empty, TestAppContext};

    #[gpui::test]
    fn callback_registered_while_it_runs_replaces_it(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        let window = cx.platform_window();
        let calls = Rc::new(RefCell::new(Vec::new()));

        window.on_insets_changed(Box::new({
            let window = window.clone();
            let calls = calls.clone();
            move |_| {
                calls.borrow_mut().push("first");
                let calls = calls.clone();
                window.on_insets_changed(Box::new(move |_| calls.borrow_mut().push("second")));
            }
        }));
        window.simulate_insets_change(WindowInsets::default());
        window.simulate_insets_change(WindowInsets::default());

        assert_eq!(*calls.borrow(), ["first", "second"]);
    }

    #[gpui::test]
    fn only_the_opened_window_keeps_itself_listed(cx: &mut TestAppContext) {
        let (_, mut cx) = cx.add_window_view(|_, _| Empty);
        let platform = cx
            .platform_window()
            .state
            .borrow()
            .platform
            .upgrade()
            .unwrap();
        let window_count = platform.windows().len();
        let clone = cx.platform_window();

        drop(clone.clone());
        assert_eq!(platform.windows().len(), window_count);

        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert_eq!(platform.windows().len(), window_count - 1);
        drop(clone);
    }
}
