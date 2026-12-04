use client::ClientId;
use insta::assert_snapshot;
use smithay::utils::Point;
use wayland_client::protocol::wl_surface::WlSurface;

use super::*;
use crate::layout::LayoutElement as _;

// Sets up a fixture with two outputs and 100×100 window.
fn set_up() -> (Fixture, ClientId, WlSurface) {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_output(2, (1280, 720));

    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(100, 100);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    (f, id, surface)
}

#[test]
fn windowed_fullscreen() {
    let (mut f, id, surface) = set_up();

    let _ = f.client(id).window(&surface).recent_configures();

    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();

    // Enable windowed fullscreen.
    tethum.layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);

    // Should request fullscreen state with the tiled size.
    let window = f.client(id).window(&surface);
    assert_snapshot!(
        window.format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    // Not committed yet.
    assert!(!mapped.is_windowed_fullscreen());

    // Commit in response.
    let window = f.client(id).window(&surface);
    window.ack_last_and_commit();
    f.roundtrip(id);

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    // Now it is committed.
    assert!(mapped.is_windowed_fullscreen());

    // Disable windowed fullscreen.
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);

    // Should request without fullscreen state with the tiled size.
    let window = f.client(id).window(&surface);
    assert_snapshot!(
        window.format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    // Not committed yet.
    assert!(mapped.is_windowed_fullscreen());

    // Commit in response.
    let window = f.client(id).window(&surface);
    window.ack_last_and_commit();
    f.roundtrip(id);

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    // Now it is committed.
    assert!(!mapped.is_windowed_fullscreen());
}

#[test]
fn windowed_fullscreen_chain() {
    let (mut f, id, surface) = set_up();

    let _ = f.client(id).window(&surface).recent_configures();

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();

    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.roundtrip(id);
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.roundtrip(id);
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.roundtrip(id);
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);

    // Should be four configures matching the four requests.
    let window = f.client(id).window(&surface);
    assert_snapshot!(
        window.format_recent_configures(),
        @r"
    size: 100 × 100, bounds: 1920 × 1080, states: [Activated, Fullscreen]
    size: 100 × 100, bounds: 1920 × 1080, states: [Activated]
    size: 100 × 100, bounds: 1920 × 1080, states: [Activated, Fullscreen]
    size: 100 × 100, bounds: 1920 × 1080, states: [Activated]
    "
    );

    let window = f.client(id).window(&surface);
    let serials = Vec::from_iter(
        window.configures_received[window.configures_received.len() - 4..]
            .iter()
            .map(|(s, _c)| *s),
    );

    let get_state = |f: &mut Fixture| {
        let mapped = f.tethum().layout.windows().next().unwrap().1;
        format!(
            "fs {}, wfs {}",
            mapped.sizing_mode().is_fullscreen(),
            mapped.is_windowed_fullscreen()
        )
    };

    let mut states = vec![get_state(&mut f)];
    for serial in serials {
        let window = f.client(id).window(&surface);
        window.xdg_surface.ack_configure(serial);
        window.commit();
        f.roundtrip(id);
        states.push(get_state(&mut f));
    }

    // We expect fs to always be false (because each Fullscreen state request corresponded to a
    // windowed fullscreen), and wfs to toggle on and off.
    assert_snapshot!(
        states.join("\n"),
        @r"
    fs false, wfs false
    fs false, wfs true
    fs false, wfs false
    fs false, wfs true
    fs false, wfs false
    "
    );
}

#[test]
fn unfullscreen_before_fullscreen_ack_keeps_free_size() {
    let (mut f, id, _surface) = set_up();

    let window2 = f.client(id).create_window();
    let surface2 = window2.surface.clone();
    window2.commit();
    f.roundtrip(id);

    let window2 = f.client(id).window(&surface2);
    window2.attach_new_buffer();
    window2.set_size(200, 200);
    window2.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface2).recent_configures();

    let tethum = f.tethum();
    let mapped2 = tethum.layout.windows().next().unwrap().1;
    let window2_id = mapped2.window.clone();

    // Fullscreen window2 and send the configure so we can clear pending.
    tethum.layout.set_fullscreen(&window2_id, true);


    f.double_roundtrip(id);

    // Before acking, unfullscreen again, clearing the pending fullscreen flag.
    f.tethum().layout.set_fullscreen(&window2_id, false);

    // Now, window2 receives the fullscreen configure and resizes in response.
    let window2 = f.client(id).window(&surface2);
    assert_snapshot!(
        window2.format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );
    let (_, configure) = window2.configures_received.last().unwrap();
    window2.set_size(configure.size.0 as u16, configure.size.1 as u16);
    window2.ack_last_and_commit();
    f.double_roundtrip(id);
    f.tethum_complete_animations();

    // Free canvas: no view offsets exist; the window is back to its 200 × 200 free size.
    let window2 = f.client(id).window(&surface2);
    assert_snapshot!(
        window2.format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: [Activated]"
    );
    window2.set_size(200, 200);
    window2.ack_last_and_commit();
    f.roundtrip(id);
    f.tethum_complete_animations();
}

#[test]
fn interactive_move_keeps_fullscreen_and_size_is_restored_after() {
    let (mut f, id, surface) = set_up();

    let _ = f.client(id).window(&surface).recent_configures();

    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    tethum.layout.set_fullscreen(&window, true);
    f.double_roundtrip(id);

    // This should request a fullscreen size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    // An interactive move carries the window as it is: it stays fullscreen.
    let output = f.tethum_output(1);
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    tethum.layout
        .interactive_move_begin(window.clone(), &output, Point::default());
    tethum.layout.interactive_move_update(
        &window,
        Point::from((1000., 0.)),
        output,
        Point::default(),
    );
    f.double_roundtrip(id);

    assert_eq!(f.client(id).window(&surface).format_recent_configures(), "");

    // Leaving fullscreen afterwards requests the size it had before (100 × 100).
    let tethum = f.tethum();
    tethum.layout.interactive_move_end(&window);
    tethum.layout.set_fullscreen(&window, false);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn interactive_move_keeps_maximized_and_size_is_restored_after() {
    let (mut f, id, surface) = set_up();

    let _ = f.client(id).window(&surface).recent_configures();

    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    tethum.layout.set_maximized(&window, true);
    f.double_roundtrip(id);

    // This should request a maximized size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Maximized]"
    );

    // An interactive move carries the window as it is: it stays maximized.
    let output = f.tethum_output(1);
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    tethum.layout
        .interactive_move_begin(window.clone(), &output, Point::default());
    tethum.layout.interactive_move_update(
        &window,
        Point::from((1000., 0.)),
        output,
        Point::default(),
    );
    f.double_roundtrip(id);

    assert_eq!(f.client(id).window(&surface).format_recent_configures(), "");

    // Unmaximizing afterwards requests the size it had before (100 × 100).
    let tethum = f.tethum();
    tethum.layout.interactive_move_end(&window);
    tethum.layout.set_maximized(&window, false);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated]"
    );
}
