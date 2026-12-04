//! Grab for moving or resizing a screencast box over the ocean.
//!
//! The box is the cast's viewport, so as it moves or resizes the stream follows: the remote
//! viewer sees the ocean through the box, and the box's size is the stream resolution.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, GestureHoldBeginEvent, GestureHoldEndEvent,
    GesturePinchBeginEvent, GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
    GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER};

use crate::tethum::State;
use crate::input::AnyStartData;
use crate::layout::monitor::CastBoxHit;
use crate::layout::ocean::CastBox;

pub struct CastBoxGrab {
    start_data: AnyStartData<State>,
    stream_id: u64,
    resize: bool,
    /// The box when the grab started, in ocean units.
    original: Rectangle<f64, Logical>,
    /// The output the grab started on.
    output: Output,
    /// Accumulated and applied in `frame()`.
    new_location: Point<f64, Logical>,
}

impl CastBoxGrab {
    pub fn new(
        start_data: AnyStartData<State>,
        output: Output,
        hit: CastBoxHit,
        original: Rectangle<f64, Logical>,
    ) -> Self {
        let location = start_data.location();
        let (stream_id, resize) = match hit {
            CastBoxHit::Title(id) | CastBoxHit::Outline(id) => (id, false),
            CastBoxHit::Resize(id) => (id, true),
        };

        Self {
            start_data,
            stream_id,
            resize,
            original,
            output,
            new_location: location,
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
        let Some(output_geo) = data.tethum.global_space.output_geometry(&self.output) else {
            return false;
        };

        let Some(zoom) = data
            .tethum
            .layout
            .monitor_for_output(&self.output)
            .map(|mon| mon.view_zoom())
        else {
            return false;
        };

        let pos_within_output = self.new_location - output_geo.loc.to_f64();
        let start_within_output = self.start_data.location() - output_geo.loc.to_f64();
        let delta = (pos_within_output - start_within_output).downscale(zoom);

        let rect = if self.resize {
            CastBox::resized_rect(self.original, delta)
        } else {
            CastBox::moved_rect(self.original, delta)
        };

        data.tethum
            .layout
            .ocean_mut()
            .set_cast_rect(self.stream_id, rect);
        data.tethum.queue_redraw_all();

        true
    }
}

impl PointerGrab<State> for CastBoxGrab {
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
        // While the grab is active, no client has pointer focus, but the pointer must keep
        // following the mouse: `handle.motion` with a `None` focus updates the seat's location
        // without sending motion to any client.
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
            _ => unreachable!("CastBoxGrab is pointer-only"),
        }
    }

    fn unset(&mut self, data: &mut State) {
        self.on_ungrab(data);
    }
}
