//! Grab for dragging a whole island over the ocean.
//!
//! Islands are shared ocean objects: grabbing an island's background (with the modifier held)
//! and dragging moves the island itself, snapping to other islands' edges.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, GestureHoldBeginEvent, GestureHoldEndEvent,
    GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
    GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::europa::State;
use crate::input::AnyStartData;

pub struct IslandGrab {
    start_data: AnyStartData<State>,

    /// Accumulated and applied in `frame()`.
    new_location: Point<f64, Logical>,
}

impl IslandGrab {
    pub fn new(start_data: AnyStartData<State>) -> Self {
        let location = start_data.location();

        Self {
            start_data,
            new_location: location,
        }
    }

    fn on_ungrab(&mut self, state: &mut State) {
        state.europa.layout.island_drag_end();

        if !self.start_data.is_touch() {
            state
                .europa
                .cursor_manager
                .set_cursor_image(CursorImageStatus::default_named());
        }
    }

    fn on_frame(&mut self, data: &mut State) -> bool {
        let Some((_, pos_within_output)) = data.europa.output_under(self.new_location) else {
            return true;
        };

        let moved = data.europa.layout.island_drag_update(pos_within_output);

        if moved {
            data.europa.queue_redraw_all();
        }

        true
    }
}

impl PointerGrab<State> for IslandGrab {
    fn motion(
        &mut self,
        data: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        self.new_location = event.location;
    }

    fn relative_motion(
        &mut self,
        _data: &mut State,
        _handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        self.new_location += event.delta;
    }

    fn button(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);

        if !handle.current_pressed().contains(&event.button) {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        frame: AxisFrame,
    ) {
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
            _ => unreachable!("IslandGrab is pointer-only"),
        }
    }

    fn unset(&mut self, data: &mut State) {
        self.on_ungrab(data);
    }
}
