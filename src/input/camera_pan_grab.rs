//! Grab for panning a camera over the ocean with a pointer drag.
//!
//! Mod + middle-button press anywhere (island, window or open ocean) grabs the pointer and
//! drags the camera of the output under it. Motion is accumulated and applied per frame, in
//! view units (output pixels divided by the camera's zoom), so the ocean follows the pointer
//! exactly at any zoom level.
//!
//! A press that never moves the pointer is a *click*, not a drag: on release it resets that
//! output's camera — pan back to home and zoom back to 1 — which is the quick way back to a
//! normal view. Mod + middle is the pan gesture, so the reset has to share the button. Any
//! motion or scroll at all, however small, makes it a gesture and suppresses the reset.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, GestureHoldBeginEvent, GestureHoldEndEvent,
    GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
    GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::output::Output;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::tethum::State;
use crate::input::AnyStartData;
use crate::utils::center;

pub struct CameraPanGrab {
    start_data: AnyStartData<State>,

    /// The output whose camera this drag pans: the one under the pointer at press.
    output: Output,

    /// Accumulated and applied in `frame()`.
    new_location: Point<f64, Logical>,

    /// Pointer position within the output at the last frame, for the per-frame delta.
    /// `None` until the first frame, so the drag starts without a jump.
    last_pos: Option<Point<f64, Logical>>,

    /// Accumulated relative motion since the last frame. Relative motion takes precedence over
    /// the absolute delta, like niri's other grabs.
    relative_delta: Option<Point<f64, Logical>>,

    /// Whether anything happened during the press other than a plain click: pointer motion or
    /// a scroll. Only a press released without either resets the camera.
    interacted: bool,
}

impl CameraPanGrab {
    pub fn new(start_data: AnyStartData<State>, output: Output) -> Self {
        let location = start_data.location();

        Self {
            start_data,
            output,
            new_location: location,
            last_pos: None,
            relative_delta: None,
            interacted: false,
        }
    }

    fn on_ungrab(&mut self, state: &mut State) {
        if !self.start_data.is_touch() {
            state
                .tethum
                .cursor_manager
                .set_cursor_image(CursorImageStatus::default_named());
        }
    }

    fn on_frame(&mut self, data: &mut State) -> bool {
        // Keep using the output captured at press time. Looking up the output under the current
        // pointer breaks as soon as a drag crosses an output gap or monitor boundary, then applies
        // coordinates from one camera to another.
        let Some(output_geo) = data.tethum.global_space.output_geometry(&self.output) else {
            return false;
        };
        let pos_within_output = self.new_location - output_geo.loc.to_f64();

        let Some(last_pos) = self.last_pos else {
            self.last_pos = Some(pos_within_output);
            return true;
        };
        // Relative motion takes precedence: it is exact even when a pointer constraint keeps the
        // seat's location from following the events.
        let delta = match self.relative_delta.take() {
            Some(delta) => delta,
            None => pos_within_output - last_pos,
        };
        self.last_pos = Some(pos_within_output);

        let Some(zoom) = data.tethum.layout.camera_zoom(&self.output) else {
            return false;
        };

        // Divide out the zoom so the ocean tracks the pointer at any zoom, and negate: pan is
        // the view's offset from home, so moving the view left moves the content right.
        let pan = Point::from((-delta.x / zoom, -delta.y / zoom));

        // Any motion at all makes this a drag: only a press released without moving or
        // scrolling resets the camera.
        if delta.x != 0. || delta.y != 0. {
            self.interacted = true;
        }

        if data.tethum.layout.pan_camera(&self.output, pan) {
            data.tethum.queue_redraw_all();
        }

        true
    }
}

impl PointerGrab<State> for CameraPanGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(
            smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
            Point<f64, Logical>,
        )>,
        event: &MotionEvent,
    ) {
        // While the grab is active, no client has pointer focus, but the pointer itself must keep
        // following the mouse: `handle.motion` with a `None` focus updates the seat's location
        // (which is what gets rendered and fed back to us as `event.location`) without sending
        // motion to any client. Skipping it freezes the cursor and leaves the deltas stale.
        handle.motion(data, None, event);

        self.new_location = event.location;
    }

    fn relative_motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(
            smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
            Point<f64, Logical>,
        )>,
        event: &RelativeMotionEvent,
    ) {
        // While the grab is active, no client has pointer focus.
        handle.relative_motion(data, None, event);

        *self.relative_delta.get_or_insert_default() += event.delta;
    }

    fn button(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);

        if !handle.current_pressed().contains(&event.button) {
            // A middle-button click resets zoom and keeps the ocean point under the pointer centered.
            // Any motion or scroll during the press suppresses the reset.
            let mut warp_to = None;
            if !self.interacted {
                if let Some(output_geo) = data.tethum.global_space.output_geometry(&self.output) {
                    let cursor = self.new_location - output_geo.loc.to_f64();
                    if data.tethum.layout.reset_camera_at_cursor(&self.output, cursor) {
                        // The clicked ocean point is now in the middle of the screen, so the
                        // pointer follows it there instead of being left behind at the press
                        // position. Warp after the grab is released: a warp inside the grab is
                        // read as pointer motion and would pan the camera straight back off.
                        warp_to = Some(center(output_geo).to_f64());
                        data.tethum.queue_redraw_all();
                    }
                }
            }

            handle.unset_grab(self, data, event.serial, event.time, true);

            // Never move the pointer from inside a grab: this runs with the pointer state held.
            // The event loop applies the warp on the next refresh.
            if let Some(location) = warp_to {
                data.pending_pointer_warp = Some(location);
            }
        }
    }

    fn axis(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        frame: AxisFrame,
    ) {
        // Scrolling during the press is a camera gesture too (wheel binds zoom), so it also
        // suppresses the click reset even if the pointer never moved.
        self.interacted = true;
        handle.axis(data, frame);
    }

    fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        if !self.on_frame(data) {
            handle.unset_grab(
                self,
                data,
                SERIAL_COUNTER.next_serial(),
                smithay::backend::input::InputTime::from_micros(0),
                true,
            );
        }
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<State> {
        match &self.start_data {
            AnyStartData::Pointer(data) => data,
            _ => unreachable!("CameraPanGrab is pointer-only"),
        }
    }

    fn unset(&mut self, data: &mut State) {
        self.on_ungrab(data);
    }
}
