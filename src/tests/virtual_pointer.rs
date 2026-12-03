use wayland_client::protocol::wl_pointer;

use super::*;

#[test]
fn axis_discrete_overflow() {
    let mut f = Fixture::new();
    let id = f.add_client();

    let client = f.client(id);
    let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
    let pointer = manager.create_virtual_pointer(None, &client.qh, ());
    pointer.axis_discrete(0, wl_pointer::Axis::VerticalScroll, 0., i32::MAX);
    f.roundtrip(id);
}

/// Mod+right-press in the middle of a free window starts a resize instead of falling through to
/// the client, at any camera zoom.
#[test]
fn mod_right_click_resizes_a_free_window() {
    use crate::input::resize_grab::ResizeGrab;
    use smithay::backend::input::{InputEvent, InputTime, KeyState};
    use test_input_backend::{TestInputBackend, TestKeyboardKeyEvent};

    for zoom in [1., 2., 0.5] {
        let mut f = Fixture::new();
        f.add_output(1, (1920, 1080));

        let id = f.add_client();
        let window = f.client(id).create_window();
        let surface = window.surface.clone();
        window.commit();
        f.roundtrip(id);
        let window = f.client(id).window(&surface);
        window.attach_new_buffer();
        window.set_size(400, 300);
        window.ack_last_and_commit();
        f.double_roundtrip(id);

        let output = f.europa_output(1);
        {
            let europa = f.europa();
            europa.layout.reset_camera(&output);
            assert!(europa.layout.zoom_camera(&output, zoom, None));
        }
        let centre = {
            let europa = f.europa();
            let free = europa.layout.ocean().free();
            let mapped = europa.layout.windows().next().unwrap().1;
            let pos = free.position(&mapped.window).unwrap();
            let tile_size = free.tile(&mapped.window).unwrap().tile_size();
            let mon = europa.layout.monitor_for_output(&output).unwrap();
            let geo = mon.free_window_output_geo(europa.layout.ocean(), pos, tile_size);
            geo.loc + geo.size.to_point().downscale(2.)
        };

        // Hold the mod key.
        let code = {
            let state = f.europa_state();
            let keyboard = state.europa.seat.get_keyboard().unwrap();
            keyboard.with_xkb_state(state, |xkb| {
                let xkb = xkb.xkb().lock().unwrap();
                let keymap = unsafe { xkb.keymap() };
                keymap.key_by_name("LWIN").unwrap()
            })
        };
        let state = f.europa_state();
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(0),
                code,
                state: KeyState::Pressed,
                count: 1,
            },
        });

        {
            let client = f.client(id);
            let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
            let pointer = manager.create_virtual_pointer(None, &client.qh, ());
            pointer.motion_absolute(0, centre.x as u32, centre.y as u32, 1920, 1080);
        }
        f.roundtrip(id);

        {
            let client = f.client(id);
            let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
            let pointer = manager.create_virtual_pointer(None, &client.qh, ());
            pointer.button(0, 0x111, wl_pointer::ButtonState::Pressed);
        }
        f.roundtrip(id);

        let pointer = f.europa_state().europa.seat.get_pointer().unwrap();
        let resizing = pointer
            .with_grab(|_, grab| grab.as_any().is::<ResizeGrab>())
            .unwrap_or(false);
        assert!(
            resizing,
            "zoom {zoom}: Mod+right-click did not start a resize grab"
        );

        // Dragging bottom-right grows the window by the pointer delta in view units.
        {
            let client = f.client(id);
            let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
            let pointer = manager.create_virtual_pointer(None, &client.qh, ());
            pointer.motion_absolute(
                1,
                (centre.x + 100.) as u32,
                (centre.y + 100.) as u32,
                1920,
                1080,
            );
        }
        f.double_roundtrip(id);
        let configures = f.client(id).window(&surface).format_recent_configures();
        let delta = (100. / zoom).round();
        let expected = format!("size: {} × {}", 400 + delta as i32, 300 + delta as i32);
        assert!(configures.contains(&expected), "zoom {zoom}: {configures}");
    }
}

/// Mod+right-drag still resizes when the focused client locks the pointer (games, VMs, pages
/// using the Pointer Lock API). The compositor grab owns the pointer, so the constraint must not
/// divert motion to relative_motion() only.
#[test]
fn mod_right_click_resizes_with_a_locked_pointer() {
    use smithay::backend::input::{InputEvent, InputTime, KeyState};
    use smithay::utils::Point;
    use test_input_backend::{TestInputBackend, TestKeyboardKeyEvent, TestPointerMotionEvent};

    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));

    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(400, 300);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _locked = f.client(id).state.lock_pointer(&surface);
    f.roundtrip(id);

    let output = f.europa_output(1);
    let centre = {
        let europa = f.europa();
        let free = europa.layout.ocean().free();
        let mapped = europa.layout.windows().next().unwrap().1;
        let pos = free.position(&mapped.window).unwrap();
        let tile_size = free.tile(&mapped.window).unwrap().tile_size();
        let mon = europa.layout.monitor_for_output(&output).unwrap();
        let geo = mon.free_window_output_geo(europa.layout.ocean(), pos, tile_size);
        geo.loc + geo.size.to_point().downscale(2.)
    };

    // Move over the window so the constraint becomes active.
    {
        let client = f.client(id);
        let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
        let pointer = manager.create_virtual_pointer(None, &client.qh, ());
        pointer.motion_absolute(0, centre.x as u32, centre.y as u32, 1920, 1080);
    }
    f.double_roundtrip(id);
    assert!(
        f.client(id).state.pointer_locked,
        "the client's locked pointer did not activate"
    );

    // Hold the mod key, then Mod+right-press in the middle of the window.
    let code = {
        let state = f.europa_state();
        let keyboard = state.europa.seat.get_keyboard().unwrap();
        keyboard.with_xkb_state(state, |xkb| {
            let xkb = xkb.xkb().lock().unwrap();
            let keymap = unsafe { xkb.keymap() };
            keymap.key_by_name("LWIN").unwrap()
        })
    };
    let state = f.europa_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(0),
            code,
            state: KeyState::Pressed,
            count: 1,
        },
    });
    {
        let client = f.client(id);
        let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
        let pointer = manager.create_virtual_pointer(None, &client.qh, ());
        pointer.button(0, 0x111, wl_pointer::ButtonState::Pressed);
    }
    f.roundtrip(id);

    // Drag bottom-right. With the constraint still governing motion this never reached the
    // ResizeGrab.
    let state = f.europa_state();
    state.process_input_event(InputEvent::<TestInputBackend>::PointerMotion {
        event: TestPointerMotionEvent {
            time: InputTime::from_micros(1),
            delta: Point::from((100., 100.)),
        },
    });
    f.double_roundtrip(id);

    let configures = f.client(id).window(&surface).format_recent_configures();
    assert!(configures.contains("size: 500 × 400"), "{configures}");
}

/// The tie action starts a tether from the window under the pointer; a left click on another
/// window ties the two, and the same again unties them. Escape and a click on nothing cancel.
#[test]
fn tie_action_then_click_ties_and_unties_two_windows() {
    use crate::input::tie_grab::TieGrab;
    use europa_config::Action;
    use smithay::backend::input::{InputEvent, InputTime, KeyState};
    use smithay::desktop::Window;
    use smithay::utils::{Logical, Point};
    use test_input_backend::{TestInputBackend, TestKeyboardKeyEvent};

    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let output = f.europa_output(1);
    let id = f.add_client();

    let mut windows: Vec<Window> = Vec::new();
    for _ in 0..2 {
        let window = f.client(id).create_window();
        let surface = window.surface.clone();
        window.commit();
        f.roundtrip(id);
        let window = f.client(id).window(&surface);
        window.attach_new_buffer();
        window.set_size(400, 300);
        window.ack_last_and_commit();
        f.double_roundtrip(id);

        let europa = f.europa();
        let new = europa
            .layout
            .windows()
            .map(|(_, mapped)| mapped.window.clone())
            .find(|window| !windows.contains(window))
            .unwrap();
        windows.push(new);
    }
    let (first, second) = (windows[0].clone(), windows[1].clone());

    // Put them apart on the screen, at known places.
    {
        let europa = f.europa();
        europa.layout.reset_camera(&output);
        let free = europa.layout.ocean_mut().free_mut();
        free.set_position(&first, Point::from((100., 200.)));
        free.set_position(&second, Point::from((1100., 500.)));
    }
    let center_of = |f: &mut Fixture, window: &Window| -> Point<f64, Logical> {
        let europa = f.europa();
        let center = europa.layout.window_center_in_ocean(window).unwrap();
        let mon = europa.layout.monitor_for_output(&output).unwrap();
        mon.ocean_to_output(europa.layout.ocean(), center)
    };
    let move_pointer = |f: &mut Fixture, to: Point<f64, Logical>| {
        let client = f.client(id);
        let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
        let pointer = manager.create_virtual_pointer(None, &client.qh, ());
        pointer.motion_absolute(0, to.x as u32, to.y as u32, 1920, 1080);
        f.roundtrip(id);
    };
    let left_click = |f: &mut Fixture| {
        let client = f.client(id);
        let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
        let pointer = manager.create_virtual_pointer(None, &client.qh, ());
        pointer.button(0, 0x110, wl_pointer::ButtonState::Pressed);
        pointer.button(1, 0x110, wl_pointer::ButtonState::Released);
        f.roundtrip(id);
    };
    let is_picking = |f: &mut Fixture| {
        let state = f.europa_state();
        let pointer = state.europa.seat.get_pointer().unwrap();
        let grabbed = pointer
            .with_grab(|_, grab| grab.as_any().is::<TieGrab>())
            .unwrap_or(false);
        assert_eq!(grabbed, state.europa.tie_source.is_some());
        grabbed
    };

    let on_first = center_of(&mut f, &first);
    let on_second = center_of(&mut f, &second);

    // The tether starts from the window under the pointer, whatever has the focus.
    move_pointer(&mut f, on_first);
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    assert!(is_picking(&mut f));
    assert_eq!(f.europa().tie_source.as_ref(), Some(&first));

    // Clicking the other window ties the two and ends the pick.
    move_pointer(&mut f, on_second);
    left_click(&mut f);
    assert!(!is_picking(&mut f));
    assert!(f.europa().layout.are_tied(&first, &second));

    // The same again, from the other window, unties them.
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    assert_eq!(f.europa().tie_source.as_ref(), Some(&second));
    move_pointer(&mut f, on_first);
    left_click(&mut f);
    assert!(!is_picking(&mut f));
    assert!(!f.europa().layout.are_tied(&first, &second));

    // The action a second time cancels the pick.
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    assert!(is_picking(&mut f));
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    assert!(!is_picking(&mut f));

    // So does Escape.
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    assert!(is_picking(&mut f));
    let escape = {
        let state = f.europa_state();
        let keyboard = state.europa.seat.get_keyboard().unwrap();
        keyboard.with_xkb_state(state, |xkb| {
            let xkb = xkb.xkb().lock().unwrap();
            let keymap = unsafe { xkb.keymap() };
            keymap.key_by_name("ESC").unwrap()
        })
    };
    f.europa_state()
        .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(0),
                code: escape,
                state: KeyState::Pressed,
                count: 1,
            },
        });
    assert!(!is_picking(&mut f));

    // And a click on the window the tether started from, or on nothing: no tie either way.
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    left_click(&mut f);
    assert!(!is_picking(&mut f));
    move_pointer(&mut f, Point::from((1800., 100.)));
    f.europa_state().do_action(Action::ToggleWindowTie, false);
    left_click(&mut f);
    assert!(!is_picking(&mut f));
    assert!(!f.europa().layout.are_tied(&first, &second));
}
