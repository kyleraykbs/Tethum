use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::mem;
use std::time::Duration;

use anyhow::Context as _;
use calloop::LoopHandle;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::gbm::Modifier;
use smithay::utils::{DeviceFd, Logical, Physical, Point, Rectangle, Scale, Size};
use zbus::object_server::SignalEmitter;

use crate::dbus::mutter_screen_cast::{self, CursorMode, ScreenCastToTethum, StreamTargetId};
use crate::tethum::{CastTarget, Tethum, OutputRenderElements, PointerRenderElements, State};
use crate::tethum_render_elements;
use crate::layout::monitor::MonitorInnerRenderElement;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::{RenderCtx, RenderTarget};
use smithay::backend::renderer::Color32F;
use crate::utils::{get_monotonic_time, CastSessionId, CastStreamId};
use crate::window::mapped::{MappedId, WindowCastRenderElements};

mod pw_utils;
use pw_utils::{Cast, CastSizeChange, CursorData, PipeWire, PwToTethum};

pub struct Screencasting {
    pub casts: Vec<Cast>,
    /// Counter for the human-readable "screencast N" box titles.
    pub next_cast_number: u64,

    /// Dynamic-target casts waiting for their first target to start.
    pub pending_dynamic_casts: Vec<PendingCast>,

    pub pw_to_tethum: calloop::channel::Sender<PwToTethum>,

    /// Screencast output for each mapped window.
    pub mapped_cast_output: HashMap<Window, Output>,

    /// Window ID for the "dynamic cast" special window for the xdp-gnome picker.
    pub dynamic_cast_id_for_portal: MappedId,

    // Drop PipeWire last, and specifically after casts, to prevent a double-free (yay).
    pub pipewire: Option<PipeWire>,
}

/// A screencast request that hasn't been started yet.
pub struct PendingCast {
    pub session_id: CastSessionId,
    pub stream_id: CastStreamId,
    pub cursor_mode: CursorMode,
    pub signal_ctx: SignalEmitter<'static>,
}

/// The resolution a box cast asks the consumer for when it starts, in stream pixels (width,
/// height).
///
/// Fixed on purpose: one size per cast, asked for once, so moving or resizing a box can never
/// renegotiate the stream mid-flight. (Before this, each box resize asked the consumer for a new
/// size; a consumer that kept its own size left the stream stuck on the last frame it had painted,
/// at the old size, inside the new frame.) If a consumer insists on its own size instead, that
/// size is adopted once and the box is fitted into it — see `Cast::negotiated_size` and
/// [`fit_capture_in_frame`].
pub const CAST_RESOLUTION: (i32, i32) = (1280, 720);

/// Smallest and largest stream side the picker may ask for, in stream pixels.
const MIN_CAST_SIDE: i32 = 16;
const MAX_CAST_SIDE: i32 = 16384;

/// Converts the picker's human Hz value to the milli-Hz convention used by PipeWire and output
/// modes (`60` → `60_000`).
fn frame_rate_to_pipewire(frame_rate_hz: u32) -> u32 {
    frame_rate_hz.saturating_mul(1000).clamp(1_000, 500_000)
}

/// Clamps a requested cast resolution to something a consumer can encode.
///
/// Takes raw integers because the request comes from a D-Bus property: negative or absurd sides
/// must be clamped before a `Size` is constructed (smithay panics on negative sizes). Encoders want
/// even dimensions, and SPA wants sizes that fit a rectangle.
pub(crate) fn clamp_cast_resolution(width: i32, height: i32) -> Size<i32, Physical> {
    let clamp = |side: i32| side.clamp(MIN_CAST_SIDE, MAX_CAST_SIDE) & !1;
    Size::from((clamp(width), clamp(height)))
}

/// Fits a box's capture rectangle into the stream's frame (normally [`CAST_RESOLUTION`]).
///
/// The content's long axis fills the frame and the result is centred, so the short axis leaves a
/// flat band on both sides. Returns the stream pixels per ocean unit, and the content's top-left
/// corner in stream pixels.
fn fit_capture_in_frame(
    frame: Size<i32, Physical>,
    capture: Size<f64, Logical>,
) -> Option<(f64, Point<f64, Logical>)> {
    if capture.w <= 0. || capture.h <= 0. {
        return None;
    }

    let frame = Size::<f64, Logical>::from((frame.w as f64, frame.h as f64));
    let scale = (frame.w / capture.w).min(frame.h / capture.h);
    let content = capture.upscale(scale);
    let offset = Point::from(((frame.w - content.w) / 2., (frame.h - content.h) / 2.));

    Some((scale, offset))
}

impl Screencasting {
    pub fn new(event_loop: &LoopHandle<'static, State>) -> Self {
        let pw_to_tethum = {
            let (pw_to_tethum, from_pipewire) = calloop::channel::channel();
            event_loop
                .insert_source(from_pipewire, move |event, _, state| match event {
                    calloop::channel::Event::Msg(msg) => state.on_pw_msg(msg),
                    calloop::channel::Event::Closed => (),
                })
                .unwrap();
            pw_to_tethum
        };

        Self {
            casts: vec![],
            next_cast_number: 1,
            pending_dynamic_casts: vec![],
            pw_to_tethum,
            mapped_cast_output: HashMap::new(),
            dynamic_cast_id_for_portal: MappedId::next(),
            pipewire: None,
        }
    }
}

impl State {
    /// The frame rate to fall back to: the active monitor's output refresh, else 60.
    fn default_cast_refresh(&self) -> u32 {
        self.tethum
            .layout
            .active_monitor_ref()
            .and_then(|mon| mon.output().current_mode())
            .map(|mode| mode.refresh as u32)
            .unwrap_or(60)
    }

    fn prepare_pw_cast(&mut self) -> anyhow::Result<Option<(GbmDevice<DeviceFd>, FormatSet)>> {
        // Ensure PipeWire is initialized.
        if self.tethum.casting.pipewire.is_none() {
            let pw = PipeWire::new(
                self.tethum.event_loop.clone(),
                self.tethum.casting.pw_to_tethum.clone(),
            )
            .context("error initializing PipeWire")?;
            self.tethum.casting.pipewire = Some(pw);
        }

        if self.tethum.config.borrow().debug.disable_pipewire_dmabuf {
            return Ok(None);
        }

        let Some(gbm) = self.backend.gbm_device() else {
            // We will offer shm only.
            return Ok(None);
        };

        let mut render_formats = self
            .backend
            .with_primary_renderer(|renderer| {
                renderer.egl_context().dmabuf_render_formats().clone()
            })
            .unwrap_or_default();

        {
            let config = self.tethum.config.borrow();
            if config.debug.force_pipewire_invalid_modifier {
                render_formats = render_formats
                    .into_iter()
                    .filter(|f| f.modifier == Modifier::Invalid)
                    .collect();
            }
        }

        Ok(Some((gbm, render_formats)))
    }

    pub fn on_pw_msg(&mut self, msg: PwToTethum) {
        match msg {
            PwToTethum::StopCast { session_id } => self.tethum.stop_cast(session_id),
            PwToTethum::Redraw { stream_id } => self.redraw_cast(stream_id),
            PwToTethum::FatalError => {
                warn!("stopping PipeWire due to fatal error");
                let casting = &mut self.tethum.casting;
                if let Some(pw) = casting.pipewire.take() {
                    let mut ids = HashSet::new();
                    for cast in &casting.pending_dynamic_casts {
                        ids.insert(cast.session_id);
                    }
                    for cast in &casting.casts {
                        ids.insert(cast.session_id);
                    }
                    for id in ids {
                        self.tethum.stop_cast(id);
                    }
                    self.tethum.event_loop.remove(pw.token);
                }
            }
        }
    }

    fn redraw_cast(&mut self, stream_id: CastStreamId) {
        let _span = tracy_client::span!("State::redraw_cast");

        let casts = &mut self.tethum.casting.casts;
        let Some(idx) = casts.iter().position(|cast| cast.stream_id == stream_id) else {
            warn!("cast to redraw is missing");
            return;
        };
        let cast = &mut casts[idx];

        let id = match &cast.target {
            CastTarget::Nothing => {
                self.backend.with_primary_renderer(|renderer| {
                    if cast.dequeue_buffer_and_clear(renderer) {
                        cast.record_frame_time(get_monotonic_time());
                    }
                });
                return;
            }
            CastTarget::Output { output, .. } => {
                if let Some(output) = output.upgrade() {
                    self.tethum.queue_redraw(&output);
                }
                return;
            }
            CastTarget::Virtual => {
                let output = self
                    .tethum
                    .layout
                    .active_monitor_ref()
                    .map(|mon| mon.output().clone());
                if let Some(output) = output {
                    self.tethum.queue_redraw(&output);
                }
                return;
            }
            CastTarget::Window { id } => *id,
        };

        // Lack of partial borrowing strikes again...
        let mut casts = mem::take(&mut self.tethum.casting.casts);
        let cast = &mut casts[idx];
        let mut stop = false;
        // Use a loop {} so we can break instead of early-return.
        #[allow(clippy::never_loop)]
        loop {
            let mut windows = self.tethum.layout.windows();
            let Some((_, mapped)) = windows.find(|(_, mapped)| mapped.id().get() == id) else {
                break;
            };

            // Use the cached output since it will be present even if the output was
            // currently disconnected.
            let Some(output) = self.tethum.casting.mapped_cast_output.get(&mapped.window) else {
                break;
            };

            let scale = Scale::from(output.current_scale().fractional_scale());
            let bbox = mapped
                .window
                .bbox_with_popups()
                .to_physical_precise_up(scale);

            match cast.ensure_size(bbox.size) {
                Ok(CastSizeChange::Ready) => (),
                Ok(CastSizeChange::Pending) => break,
                Err(err) => {
                    warn!("error updating stream size, stopping screencast: {err:?}");
                    stop = true;
                    break;
                }
            }

            self.backend.with_primary_renderer(|renderer| {
                let mut elements = Vec::new();
                let mut pointer_location = Point::default();

                if self.tethum.pointer_visibility.is_visible() {
                    if let Some((pointer_pos, win_pos)) =
                        self.tethum.pointer_pos_for_window_cast(mapped)
                    {
                        // Pointer location must be relative to the screencast buffer.
                        // - win_pos is the position of the main window surface in output-local
                        //   coordinates
                        // - bbox.loc moves us relative to the screencast buffer
                        let buf_pos = win_pos + bbox.loc.to_f64().to_logical(scale);
                        let output_pos =
                            self.tethum.global_space.output_geometry(output).unwrap().loc;
                        pointer_location = pointer_pos - output_pos.to_f64() - buf_pos;

                        let pos = buf_pos.to_physical_precise_round(scale).upscale(-1);
                        self.tethum.render_pointer(renderer, output, &mut |elem| {
                            let elem =
                                RelocateRenderElement::from_element(elem, pos, Relocate::Relative);
                            elements.push(CastRenderElement::from(elem));
                        });
                    }
                }

                let main_start = elements.len();
                mapped.render_for_screen_cast(renderer, scale, &mut |elem| {
                    elements.push(CastRenderElement::from(elem))
                });

                let cursor_data =
                    CursorData::compute(&elements, main_start, pointer_location, scale);

                if cast.dequeue_buffer_and_render(
                    renderer,
                    &elements,
                    Some(&cursor_data),
                    bbox.size,
                    scale,
                ) {
                    cast.record_frame_time(get_monotonic_time());
                }
            });

            break;
        }
        let session_id = cast.session_id;
        self.tethum.casting.casts = casts;

        if stop {
            self.tethum.stop_cast(session_id);
        }
    }

    /// Gives a cast its box, seeded at the target's view (or removes it for `Nothing`).
    fn seed_cast_box(&mut self, stream_id: CastStreamId, target: &CastTarget, title: String) {
        let stream_id = stream_id.get();

        let seeded = match target {
            CastTarget::Nothing => {
                self.tethum.layout.ocean_mut().remove_cast(stream_id);
                return;
            }
            // A virtual cast has no target of its own: start it where the user is looking.
            CastTarget::Virtual => self
                .tethum
                .layout
                .active_monitor_ref()
                .map(|mon| mon.ocean_view_rect(self.tethum.layout.ocean())),
            // Monitor/window casts use their native compositor render paths. Remove a box left
            // by a previous Virtual target before returning to those paths.
            CastTarget::Output { .. } | CastTarget::Window { .. } => {
                self.tethum.layout.ocean_mut().remove_cast(stream_id);
                return;
            }
        };

        let Some(seeded) = seeded else {
            return;
        };

        // A box belongs to the user once created: re-announces do not snap it back.
        self.tethum
            .layout
            .ocean_mut()
            .upsert_cast(stream_id, title, seeded);
    }

    pub fn set_dynamic_cast_target(&mut self, target: CastTarget) {
        let _span = tracy_client::span!("State::set_dynamic_cast_target");

        let mut refresh = None;
        match &target {
            // Leave refresh as is when clearing. Chances are, the next refresh will match it,
            // then we'll avoid reconfiguring.
            CastTarget::Nothing => (),
            CastTarget::Output { output, .. } => {
                if let Some(output) = output.upgrade() {
                    refresh = Some(output.current_mode().unwrap().refresh as u32);
                }
            }
            // Virtual casts are not dynamic targets; take the active monitor's refresh.
            CastTarget::Virtual => refresh = Some(self.default_cast_refresh()),
            CastTarget::Window { id } => {
                let mut windows = self.tethum.layout.windows();
                if let Some((_, mapped)) = windows.find(|(_, mapped)| mapped.id().get() == *id) {
                    if let Some(output) = self.tethum.casting.mapped_cast_output.get(&mapped.window) {
                        refresh = Some(output.current_mode().unwrap().refresh as u32);
                    }
                }
            }
        }

        let mut to_redraw = Vec::new();
        let mut to_stop = Vec::new();
        let mut to_seed = Vec::new();
        for cast in &mut self.tethum.casting.casts {
            if !cast.dynamic_target {
                continue;
            }

            if let Some(refresh) = refresh {
                if let Err(err) = cast.set_refresh(refresh) {
                    warn!("error changing cast FPS: {err:?}");
                    to_stop.push(cast.session_id);
                    continue;
                }
            }

            cast.target = target.clone();
            to_seed.push(cast.stream_id);
            to_redraw.push(cast.stream_id);
        }

        for stream_id in to_seed {
            let title = format!("screencast {}", self.tethum.casting.next_cast_number);
            self.tethum.casting.next_cast_number += 1;
            self.seed_cast_box(stream_id, &target, title);
        }

        for id in to_redraw {
            self.redraw_cast(id);
        }

        // Start any pending dynamic casts if we have a real target.
        if !matches!(target, CastTarget::Nothing) {
            self.start_pending_dynamic_casts(&target);
        }
    }

    fn start_pending_dynamic_casts(&mut self, target: &CastTarget) {
        let pending = &self.tethum.casting.pending_dynamic_casts;
        if pending.is_empty() {
            return;
        }
        debug!("starting {} pending dynamic cast(s)", pending.len());

        let _span = tracy_client::span!("State::start_pending_dynamic_casts");

        // We don't stop dynamic casts on missing output/window.
        let (size, refresh) = match target {
            CastTarget::Nothing => panic!("dynamic cast starting target must not be Nothing"),
            CastTarget::Output { output, .. } => {
                let Some(output) = output.upgrade() else {
                    return;
                };
                cast_params_for_output(&output)
            }
            CastTarget::Window { id } => {
                let Some(params) = self.tethum.cast_params_for_window(*id) else {
                    return;
                };
                params
            }
            CastTarget::Virtual => (
                Size::from(CAST_RESOLUTION),
                self.default_cast_refresh(),
            ),
        };

        let gbm = match self.prepare_pw_cast() {
            Ok(x) => x,
            Err(err) => {
                warn!("error starting pending screencasts: {err:?}");
                let mut ids = HashSet::new();
                for pending in self.tethum.casting.pending_dynamic_casts.drain(..) {
                    ids.insert(pending.session_id);
                }
                for id in ids {
                    self.tethum.stop_cast(id);
                }
                return;
            }
        };
        let pw = self.tethum.casting.pipewire.as_ref().unwrap();

        // Alpha is always true since the dynamic target can change between window & output.
        let alpha = true;

        // Start each pending cast.
        let mut to_stop = HashSet::new();
        let mut to_seed = Vec::new();
        for pending in self.tethum.casting.pending_dynamic_casts.drain(..) {
            let res = pw.start_cast(
                gbm.clone(),
                pending.session_id,
                pending.stream_id,
                target.clone(),
                size,
                refresh,
                alpha,
                pending.cursor_mode,
                pending.signal_ctx,
            );
            match res {
                Ok(mut cast) => {
                    cast.dynamic_target = true;
                    let stream_id = cast.stream_id;
                    self.tethum.casting.casts.push(cast);
                    to_seed.push(stream_id);
                }
                Err(err) => {
                    warn!("error starting pending screencast: {err:?}");
                    to_stop.insert(pending.session_id);
                }
            }
        }

        for stream_id in to_seed {
            let title = format!("screencast {}", self.tethum.casting.next_cast_number);
            self.tethum.casting.next_cast_number += 1;
            self.seed_cast_box(stream_id, target, title);
        }

        for session_id in to_stop {
            self.tethum.stop_cast(session_id);
        }
    }

    pub fn on_screen_cast_msg(&mut self, msg: ScreenCastToTethum) {
        match msg {
            ScreenCastToTethum::StartCast {
                session_id,
                stream_id,
                target,
                cursor_mode,
                signal_ctx,
            } => {
                let (target, size, refresh, alpha) = match target {
                    StreamTargetId::Output { name } => {
                        let global_space = &self.tethum.global_space;
                        let output = global_space.outputs().find(|out| out.name() == name);
                        let Some(output) = output else {
                            warn!("error starting screencast: requested output is missing");
                            self.tethum.stop_cast(session_id);
                            return;
                        };

                        let (size, refresh) = cast_params_for_output(output);
                        (CastTarget::output(output), size, refresh, false)
                    }
                    StreamTargetId::Window { id }
                        if id == self.tethum.casting.dynamic_cast_id_for_portal.get() =>
                    {
                        debug!("delaying dynamic cast until target is set");
                        self.tethum.casting.pending_dynamic_casts.push(PendingCast {
                            session_id,
                            stream_id,
                            cursor_mode,
                            signal_ctx,
                        });
                        return;
                    }
                    StreamTargetId::Window { id } => {
                        let Some((size, refresh)) = self.tethum.cast_params_for_window(id) else {
                            warn!("error starting screencast: requested window is missing");
                            self.tethum.stop_cast(session_id);
                            return;
                        };
                        (CastTarget::Window { id }, size, refresh, true)
                    }
                    StreamTargetId::Virtual { size, frame_rate } => {
                        let (width, height) = size.unwrap_or(CAST_RESOLUTION);
                        let size = clamp_cast_resolution(width, height);
                        let refresh = frame_rate
                            .map(frame_rate_to_pipewire)
                            .unwrap_or_else(|| self.default_cast_refresh());
                        (CastTarget::Virtual, size, refresh, false)
                    }
                };

                let gbm = match self.prepare_pw_cast() {
                    Ok(x) => x,
                    Err(err) => {
                        warn!("error starting screencast: {err:?}");
                        self.tethum.stop_cast(session_id);
                        return;
                    }
                };
                let pw = self.tethum.casting.pipewire.as_ref().unwrap();

                let res = pw.start_cast(
                    gbm,
                    session_id,
                    stream_id,
                    target,
                    size,
                    refresh,
                    alpha,
                    cursor_mode,
                    signal_ctx,
                );
                match res {
                    Ok(cast) => {
                        let title = format!(
                            "screencast {}",
                            self.tethum.casting.next_cast_number
                        );
                        self.tethum.casting.next_cast_number += 1;
                        let stream_id = cast.stream_id;
                        let target = cast.target.clone();
                        self.tethum.casting.casts.push(cast);
                        self.seed_cast_box(stream_id, &target, title);
                    }
                    Err(err) => {
                        warn!("error starting screencast: {err:?}");
                        self.tethum.stop_cast(session_id);
                    }
                }
            }
            ScreenCastToTethum::StopCast { session_id } => self.tethum.stop_cast(session_id),
        }
    }
}

impl Tethum {
    pub fn refresh_mapped_cast_window_rules(&mut self) {
        // O(N^2) but should be fine since there aren't many casts usually.
        self.layout.with_windows_mut(|mapped, _| {
            let id = mapped.id().get();
            // Find regardless of cast.is_active.
            let value = self
                .casting
                .casts
                .iter()
                .any(|cast| cast.target == (CastTarget::Window { id }));
            mapped.set_is_window_cast_target(value);
        });
    }

    pub fn refresh_mapped_cast_outputs(&mut self) {
        let mut seen = HashSet::new();
        let mut output_changed = vec![];

        self.layout.with_windows(|mapped, output, _, _| {
            seen.insert(mapped.window.clone());

            let Some(output) = output else {
                return;
            };

            match self.casting.mapped_cast_output.entry(mapped.window.clone()) {
                Entry::Occupied(mut entry) => {
                    if entry.get() != output {
                        entry.insert(output.clone());
                        output_changed.push((mapped.id(), output.clone()));
                    }
                }
                Entry::Vacant(entry) => {
                    entry.insert(output.clone());
                }
            }
        });

        self.casting
            .mapped_cast_output
            .retain(|win, _| seen.contains(win));

        let mut to_stop = vec![];
        for (id, out) in output_changed {
            let refresh = out.current_mode().unwrap().refresh as u32;
            let target = CastTarget::Window { id: id.get() };
            for cast in self
                .casting
                .casts
                .iter_mut()
                .filter(|cast| cast.target == target)
            {
                if let Err(err) = cast.set_refresh(refresh) {
                    warn!("error changing cast FPS: {err:?}");
                    to_stop.push(cast.session_id);
                };
            }
        }

        for session_id in to_stop {
            self.stop_cast(session_id);
        }
    }

    pub fn render_for_screen_cast(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let _span = tracy_client::span!("Tethum::render_for_screen_cast");

        let weak = output.downgrade();
        let size = output.current_mode().unwrap().size;
        let transform = output.current_transform();
        let size = transform.transform_size(size);

        // Casts with a box draw the ocean through their own viewport, independent of any output.
        // Run them once per frame from the first output's pass.
        if self
            .sorted_outputs
            .first()
            .is_some_and(|first| first == output)
        {
            self.render_box_casts(renderer, output, target_presentation_time);
        }

        let scale = Scale::from(output.current_scale().fractional_scale());

        let mut elements = Vec::new();
        let mut cursor_data = None;

        let mut casts_to_stop = vec![];

        let mut casts = mem::take(&mut self.casting.casts);
        for cast in &mut casts {
            if !cast.is_active() {
                continue;
            }

            // Box casts are handled above.
            if self.layout.ocean().cast(cast.stream_id.get()).is_some() {
                continue;
            }

            if !cast.target.matches_output(&weak) {
                continue;
            }

            match cast.ensure_size(size) {
                Ok(CastSizeChange::Ready) => (),
                Ok(CastSizeChange::Pending) => continue,
                Err(err) => {
                    warn!("error updating stream size, stopping screencast: {err:?}");
                    casts_to_stop.push(cast.session_id);
                }
            }

            if cast.check_time_and_schedule(output, target_presentation_time) {
                continue;
            }

            if cursor_data.is_none() {
                let mut pointer_pos = Point::default();
                if self.pointer_visibility.is_visible() {
                    let output_geo = self.global_space.output_geometry(output).unwrap().to_f64();
                    let pointer_loc = self
                        .tablet_cursor_location
                        .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());
                    // Only render when the pointer is within the output. Otherwise, it will
                    // happily appear anywhere outside the output video source in OBS.
                    if output_geo.contains(pointer_loc) {
                        pointer_pos = pointer_loc - output_geo.loc;
                        self.render_pointer(renderer, output, &mut |elem| {
                            elements.push(elem.into())
                        });
                    }
                }

                let main_start = elements.len();
                let ctx = RenderCtx {
                    renderer,
                    target: RenderTarget::Screencast,
                    xray: None,
                    zoom: 1.,
                };
                self.render(ctx, output, false, &mut |elem| elements.push(elem.into()));

                cursor_data = Some(CursorData::compute(
                    &elements,
                    main_start,
                    pointer_pos,
                    scale,
                ));
            }
            let cursor_data = cursor_data.as_ref().unwrap();

            if cast.dequeue_buffer_and_render(renderer, &elements, Some(cursor_data), size, scale) {
                cast.record_frame_time(target_presentation_time);
            }
        }
        self.casting.casts = casts;

        for id in casts_to_stop {
            self.stop_cast(id);
        }
    }

    /// Renders every box cast: the ocean seen through the box's own camera, fitted into the
    /// stream's negotiated size.
    ///
    /// The box is independent of every monitor camera. Its rect is the ocean region it captures;
    /// that region is scaled to fit the stream frame (long axis filling the frame, centred), so
    /// the stream size — [`CAST_RESOLUTION`] unless a consumer imposed its own — is settled once
    /// at cast start and resizing a box only changes what the stream shows. Element order is
    /// top-to-bottom (the damage tracker reverses it), so the backdrop goes last.
    fn render_box_casts(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let _span = tracy_client::span!("Tethum::render_box_casts");

        let render_scale = Scale::from(1.);
        // Flat background behind everything: the band the fitted content does not reach is
        // `casts { band-color }`, falling back to the compositor's backdrop colour.
        let backdrop = {
            let config = self.config.borrow();
            let color = config
                .casts
                .band_color
                .unwrap_or(config.overview.backdrop_color);
            Color32F::from(color.to_array_unpremul())
        };

        let mut casts = mem::take(&mut self.casting.casts);

        for cast in &mut casts {
            if !cast.is_active() {
                continue;
            }

            let Some(cast_box) = self.layout.ocean().cast(cast.stream_id.get()).cloned() else {
                continue;
            };

            // The box rectangle is the capture area: dragging pans it, resizing enlarges it. It is
            // fitted into the stream's size, so both only change what the stream shows.
            let view = cast_box.rect;
            let Some(frame) = cast.negotiated_size() else {
                // Still negotiating the stream size with the consumer.
                continue;
            };
            let frame_size = Size::<f64, Logical>::from((frame.w as f64, frame.h as f64));
            let Some((scale, offset)) = fit_capture_in_frame(frame, view.size) else {
                continue;
            };
            let content = view.size.upscale(scale);
            let offset_px = offset.to_physical_precise_round(render_scale);

            if cast.check_time_and_schedule(output, target_presentation_time) {
                continue;
            }

            let mut elements = Vec::new();

            // A Box is an ocean viewport, so include the pointer whenever it lies inside the
            // captured rect, regardless of which monitor currently contains it. The pointer
            // element is built in that monitor's physical pixels and then transformed into the
            // Box camera's stream pixels.
            if self.pointer_visibility.is_visible() {
                let pointer_global = self
                    .tablet_cursor_location
                    .unwrap_or_else(|| self.seat.get_pointer().unwrap().current_location());
                if let Some((pointer_output, pointer_pos)) = self.output_under(pointer_global) {
                    let pointer_output = pointer_output.clone();
                    let pointer_scale = pointer_output.current_scale().fractional_scale();
                    let pointer_ocean = self
                        .layout
                        .output_to_ocean(&pointer_output, pointer_pos);
                    if view.contains(pointer_ocean) {
                        let pointer_origin =
                            pointer_pos.to_physical_precise_round(pointer_scale);
                        let target = (pointer_ocean - view.loc).upscale(scale) + offset;
                        let target = target.to_physical_precise_round(render_scale);
                        let pointer_scale = scale / pointer_scale;
                        self.render_pointer(renderer, &pointer_output, &mut |elem| {
                            let elem = RelocateRenderElement::from_element(
                                elem,
                                pointer_origin.upscale(-1),
                                Relocate::Relative,
                            );
                            let elem = RescaleRenderElement::from_element(
                                elem,
                                Point::from((0, 0)),
                                pointer_scale,
                            );
                            let elem = RelocateRenderElement::from_element(
                                elem,
                                target,
                                Relocate::Relative,
                            );
                            elements.push(CastRenderElement::from(elem));
                        });
                    }
                }
            }
 
            let mut ctx = RenderCtx {
                renderer,
                target: RenderTarget::Screencast,
                xray: None,
                    zoom: 1.,
            };

            for (tile, pos) in self.layout.ocean().free().tiles_with_render_positions() {
                let tile_rect = Rectangle::new(pos, tile.tile_size());
                if tile_rect.intersection(view).is_none() {
                    continue;
                }

                let tile_pos = pos - view.loc;
                let xray_pos = XrayPos::new(tile_pos, 1.);
                let view_bounds =
                    Rectangle::from_size(view.size).to_physical_precise_round(render_scale);
                tile.render(ctx.r(), tile_pos, xray_pos, false, &mut |elem| {
                    let Some(elem) =
                        CropRenderElement::from_element(elem, render_scale, view_bounds)
                    else {
                        return;
                    };
                    let elem = MonitorInnerRenderElement::FreeWindow(elem);
                    let elem = RescaleRenderElement::from_element(
                        elem,
                        Point::from((0, 0)),
                        scale,
                    );
                    let elem = RelocateRenderElement::from_element(
                        elem,
                        offset_px,
                        Relocate::Relative,
                    );
                    elements.push(CastRenderElement::from(OutputRenderElements::from(elem)));
                });
            }

            // The monitor's wallpaper pinned to the box's fitted content: it fills the capture
            // area with the monitor's background and, unlike the ocean windows, never pans. The
            // band around the content stays flat background.
            if let Some(source) = self
                .layout
                .active_monitor_ref()
                .map(|mon| mon.output().clone())
            {
                let out_size = match self.layout.monitor_for_output(&source) {
                    Some(mon) => mon.view_size(),
                    None => content,
                };
                // Stream pixels per output logical unit: cover the content in both axes.
                let wall_scale = (content.w / out_size.w).max(content.h / out_size.h);
                let wall_offset = (offset
                    + Point::from((
                        (content.w - out_size.w * wall_scale) / 2.,
                        (content.h - out_size.h * wall_scale) / 2.,
                    )))
                .to_physical_precise_round(render_scale);

                // Covering the content overflows on one axis (the background is 16:9 like the
                // monitor); that overflow must not paint over the band, which keeps band-color.
                let content_bounds = Rectangle::new(
                    offset_px,
                    content.to_physical_precise_round(render_scale),
                );

                let mut background = Vec::new();
                let mut ctx_bg = RenderCtx {
                    renderer,
                    target: RenderTarget::Screencast,
                    xray: None,
                    zoom: 1.,
                };
                self.render_background_for_cast(
                    ctx_bg.r(),
                    &source,
                    &mut |elem| background.push(elem),
                );
                for elem in background {
                    let elem = RescaleRenderElement::from_element(
                        elem,
                        Point::from((0, 0)),
                        wall_scale,
                    );
                    let elem = RelocateRenderElement::from_element(
                        elem,
                        wall_offset,
                        Relocate::Relative,
                    );
                    let Some(elem) =
                        CropRenderElement::from_element(elem, render_scale, content_bounds)
                    else {
                        continue;
                    };
                    elements.push(CastRenderElement::from(elem));
                }
            }

            // Flat backdrop beneath everything, covering the whole frame.
            let backdrop_buffer = SolidColorBuffer::new(frame_size, backdrop);
            let elem = SolidColorRenderElement::from_buffer(
                &backdrop_buffer,
                Point::from((0., 0.)),
                1.,
                Kind::Unspecified,
            );
            elements.push(CastRenderElement::from(OutputRenderElements::from(elem)));

            // The pointer is screen chrome, not ocean content, so a box cast has no cursor
            // elements: no embedded cursor, and no metadata cursor either (passing the elements
            // here used to classify all of them as cursor elements, which in metadata mode left
            // the frame itself empty).
            if cast.dequeue_buffer_and_render(renderer, &elements, None, frame, render_scale) {
                cast.record_frame_time(target_presentation_time);
            }
        }

        self.casting.casts = casts;
    }

    pub fn render_windows_for_screen_cast(
        &mut self,
        renderer: &mut GlesRenderer,
        output: &Output,
        target_presentation_time: Duration,
    ) {
        let _span = tracy_client::span!("Tethum::render_windows_for_screen_cast");

        let scale = Scale::from(output.current_scale().fractional_scale());

        let mut casts_to_stop = vec![];

        let mut casts = mem::take(&mut self.casting.casts);
        for cast in &mut casts {
            if !cast.is_active() {
                continue;
            }

            // Box casts are handled by render_box_casts.
            if self.layout.ocean().cast(cast.stream_id.get()).is_some() {
                continue;
            }

            let CastTarget::Window { id } = cast.target else {
                continue;
            };

            let mut windows = self.layout.windows_for_output(output);
            let Some(mapped) = windows.find(|win| win.id().get() == id) else {
                continue;
            };

            let bbox = mapped
                .window
                .bbox_with_popups()
                .to_physical_precise_up(scale);

            match cast.ensure_size(bbox.size) {
                Ok(CastSizeChange::Ready) => (),
                Ok(CastSizeChange::Pending) => continue,
                Err(err) => {
                    warn!("error updating stream size, stopping screencast: {err:?}");
                    casts_to_stop.push(cast.session_id);
                }
            }

            if cast.check_time_and_schedule(output, target_presentation_time) {
                continue;
            }

            let mut elements = Vec::new();
            let mut pointer_location = Point::default();

            if self.pointer_visibility.is_visible() {
                if let Some((pointer_pos, win_pos)) = self.pointer_pos_for_window_cast(mapped) {
                    // Pointer location must be relative to the screencast buffer.
                    // - win_pos is the position of the main window surface in output-local
                    //   coordinates
                    // - bbox.loc moves us relative to the screencast buffer
                    let buf_pos = win_pos + bbox.loc.to_f64().to_logical(scale);
                    let output_pos = self.global_space.output_geometry(output).unwrap().loc;
                    pointer_location = pointer_pos - output_pos.to_f64() - buf_pos;

                    let pos = buf_pos.to_physical_precise_round(scale).upscale(-1);
                    self.render_pointer(renderer, output, &mut |elem| {
                        let elem =
                            RelocateRenderElement::from_element(elem, pos, Relocate::Relative);
                        elements.push(CastRenderElement::from(elem));
                    });
                }
            }

            let main_start = elements.len();
            mapped.render_for_screen_cast(renderer, scale, &mut |elem| {
                elements.push(CastRenderElement::from(elem))
            });

            let cursor_data = CursorData::compute(&elements, main_start, pointer_location, scale);

            if cast.dequeue_buffer_and_render(
                renderer,
                &elements,
                Some(&cursor_data),
                bbox.size,
                scale,
            ) {
                cast.record_frame_time(target_presentation_time);
            }
        }
        self.casting.casts = casts;

        for id in casts_to_stop {
            self.stop_cast(id);
        }
    }

    pub fn stop_cast(&mut self, session_id: CastSessionId) {
        let _span = tracy_client::span!("Tethum::stop_cast");
        let _span = debug_span!("stop_cast", %session_id).entered();

        self.casting
            .pending_dynamic_casts
            .retain(|p| p.session_id != session_id);

        for i in (0..self.casting.casts.len()).rev() {
            let cast = &self.casting.casts[i];
            if cast.session_id != session_id {
                continue;
            }

            let cast = self.casting.casts.swap_remove(i);
            self.layout.ocean_mut().remove_cast(cast.stream_id.get());
            if let Err(err) = cast.stream.disconnect() {
                warn!("error disconnecting stream: {err:?}");
            }
        }

        let dbus = &self.dbus.as_ref().unwrap();
        let server = dbus.conn_screen_cast.as_ref().unwrap().object_server();
        let path = format!("/org/gnome/Mutter/ScreenCast/Session/u{}", session_id.get());
        if let Ok(iface) = server.interface::<_, mutter_screen_cast::Session>(path) {
            let _span = tracy_client::span!("invoking Session::stop");

            async_io::block_on(async move {
                iface
                    .get()
                    .stop(server.inner(), iface.signal_emitter().clone())
                    .await
            });
        }
    }

    pub fn stop_casts_for_target(&mut self, target: CastTarget) {
        let _span = tracy_client::span!("Tethum::stop_casts_for_target");

        // This is O(N^2) but it shouldn't be a problem I think.
        let mut saw_dynamic = false;
        let mut ids = Vec::new();
        for cast in &self.casting.casts {
            if cast.target != target {
                continue;
            }

            if cast.dynamic_target {
                saw_dynamic = true;
                continue;
            }

            ids.push(cast.session_id);
        }

        for id in ids {
            self.stop_cast(id);
        }

        // We don't stop dynamic casts, instead we switch them to Nothing.
        if saw_dynamic {
            self.event_loop
                .insert_idle(|state| state.set_dynamic_cast_target(CastTarget::Nothing));
        }
    }

    fn cast_params_for_window(&self, window_id: u64) -> Option<(Size<i32, Physical>, u32)> {
        let (_, mapped) = self
            .layout
            .windows()
            .find(|(_, m)| m.id().get() == window_id)?;
        let output = self.casting.mapped_cast_output.get(&mapped.window)?;
        let scale = Scale::from(output.current_scale().fractional_scale());
        let bbox = mapped
            .window
            .bbox_with_popups()
            .to_physical_precise_up(scale);
        Some((bbox.size, output.current_mode().unwrap().refresh as u32))
    }
}

/// The native stream size and refresh rate of an output cast.
fn cast_params_for_output(output: &Output) -> (Size<i32, Physical>, u32) {
    let mode = output.current_mode().unwrap();
    let size = output.current_transform().transform_size(mode.size);
    (size, mode.refresh as u32)
}

tethum_render_elements! {
    CastRenderElement<R> => {
        Output = OutputRenderElements<R>,
        Window = WindowCastRenderElements<R>,
        Pointer = PointerRenderElements<R>,
        RelocatedPointer = RelocateRenderElement<PointerRenderElements<R>>,
        BoxPointer = RelocateRenderElement<
            RescaleRenderElement<RelocateRenderElement<PointerRenderElements<R>>>,
        >,
        // Background pinned to the fitted content, clipped to it so the band stays band-color.
        CroppedPinnedOutput = CropRenderElement<
            RelocateRenderElement<RescaleRenderElement<OutputRenderElements<R>>>,
        >,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// A virtual cast keeps its identity through the IPC target round-trip, and never claims to
    /// be an output cast (that flag drives the per-output render paths).
    #[test]
    fn virtual_casts_round_trip_through_ipc() {
        let target = CastTarget::Virtual;
        assert!(target.matches(&tethum_ipc::CastTarget::Virtual {}));
        assert_eq!(target.make_ipc(), tethum_ipc::CastTarget::Virtual {});
        assert!(!target.matches(&tethum_ipc::CastTarget::Nothing {}));
        assert!(!target.matches(&tethum_ipc::CastTarget::Window { id: 0 }));
    }

    /// The picker can ask for any resolution; tethum clamps it to encodable sizes.
    #[test]
    fn cast_resolution_is_clamped_to_encodable_sizes() {
        let size = |w, h| Size::from((w, h));

        assert_eq!(clamp_cast_resolution(1920, 1080), size(1920, 1080));
        assert_eq!(
            clamp_cast_resolution(1281, 721),
            size(1280, 720),
            "odd sides round down"
        );
        assert_eq!(
            clamp_cast_resolution(0, -5),
            size(MIN_CAST_SIDE, MIN_CAST_SIDE),
            "garbage sides clamp to the minimum instead of panicking"
        );
        assert_eq!(
            clamp_cast_resolution(99_999, i32::MIN),
            size(MAX_CAST_SIDE, MIN_CAST_SIDE),
            "absurd sides clamp, per axis"
        );
    }
    #[test]
    fn picker_frame_rate_converts_to_pipewire_units() {
        assert_eq!(frame_rate_to_pipewire(30), 30_000);
        assert_eq!(frame_rate_to_pipewire(60), 60_000);
        assert_eq!(frame_rate_to_pipewire(500), 500_000);
    }

    /// A capture with the frame's aspect fills it exactly; anything else fills the long axis and
    /// is centred, leaving even bands on the short axis.
    #[test]
    fn cast_capture_fits_the_resolution() {
        let frame = Size::from(CAST_RESOLUTION);

        let (scale, offset) = fit_capture_in_frame(frame, Size::from((1600., 900.))).unwrap();
        assert!(close(scale, 0.8), "scale {scale}");
        assert!(
            close(offset.x, 0.) && close(offset.y, 0.),
            "16:9 capture covers the frame exactly, got {offset:?}"
        );

        // Square capture: the short (vertical) axis fills the frame, bands on the sides.
        let (scale, offset) = fit_capture_in_frame(frame, Size::from((512., 512.))).unwrap();
        assert!(close(scale, 720. / 512.), "scale {scale}");
        assert!(
            close(offset.x, 280.) && close(offset.y, 0.),
            "square capture is centred horizontally, got {offset:?}"
        );

        // Very wide capture: the long (horizontal) axis fills the frame, bands top and bottom.
        let (scale, offset) = fit_capture_in_frame(frame, Size::from((2560., 720.))).unwrap();
        assert!(close(scale, 0.5), "scale {scale}");
        assert!(
            close(offset.x, 0.) && close(offset.y, 180.),
            "wide capture is centred vertically, got {offset:?}"
        );

        assert_eq!(
            fit_capture_in_frame(frame, Size::from((0., 100.))),
            None,
            "a collapsed capture has nothing to fit"
        );
    }
}
