use client::ClientId;
use insta::assert_snapshot;
use tethum_config::Config;
use tethum_ipc::SizeChange;
use smithay::utils::{Logical, Point, Size};
use wayland_client::protocol::wl_surface::WlSurface;

use super::*;
use crate::layout::{HitType, LayoutElement as _};

// Sets up a fixture with two outputs and 100×100 window.
fn set_up() -> (Fixture, ClientId, WlSurface) {
    set_up_with_config(Config::default())
}

fn set_up_with_config(config: Config) -> (Fixture, ClientId, WlSurface) {
    let mut f = Fixture::with_config(config);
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

/// Drops the Activated state of the focused free window.
///
/// A free window belongs to no monitor, so focusing another output does nothing to it: what
/// activates it is the active camera showing it, so pan that camera away.
fn unfocus_free_window(f: &mut Fixture) {
    let output = f
        .tethum()
        .layout
        .active_monitor_ref()
        .unwrap()
        .output()
        .clone();

    f.tethum()
        .layout
        .pan_camera(&output, Point::from((0., -1_000_000.)));
}

/// Brings the Activated state back by panning the active camera onto the free window.
fn refocus_free_window(f: &mut Fixture) {
    let (output, pan) = {
        let layout = &f.tethum().layout;
        let mon = layout.active_monitor_ref().unwrap();
        let view = mon.ocean_view_rect(layout.ocean());
        let win_pos = layout
            .ocean()
            .free()
            .tiles_with_positions()
            .next()
            .unwrap()
            .1;

        (mon.output().clone(), win_pos - view.loc)
    };

    f.tethum().layout.pan_camera(&output, pan);
}

#[test]
fn unfocus_preserves_current_size() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.roundtrip(id);

    // Change window size while it's floating.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Pan the camera off the free window, which should drop the Activated state.
    unfocus_free_window(&mut f);

    f.double_roundtrip(id);

    // This should request 200 × 200 because that's the current window size.
    let window = f.client(id).window(&surface);
    assert_snapshot!(
        window.format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: []"
    );

    // Change window size again.
    let window = f.client(id).window(&surface);
    window.set_size(300, 300);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Pan the active camera onto the free window, which should add back the Activated state.
    // (Focusing an output or switching islands would not: free windows belong to no monitor,
    // so what activates them is the active camera showing them.)
    {
        let layout = &f.tethum().layout;
        let mon = layout.active_monitor_ref().unwrap();
        let output = mon.output().clone();
        let view = mon.ocean_view_rect(layout.ocean());
        let win_pos = layout
            .ocean()
            .free()
            .tiles_with_positions()
            .next()
            .unwrap()
            .1;

        f.tethum().layout.pan_camera(&output, win_pos - view.loc);
    }

    f.double_roundtrip(id);

    // This should request 300 × 300 because that's the current window size.
    let window = f.client(id).window(&surface);
    assert_snapshot!(
        window.format_recent_configures(),
        @"size: 300 × 300, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn resize_to_different_size() {
    let (mut f, id, surface) = set_up();
    let _ = f.client(id).window(&surface).recent_configures();

    // Commit in response to the Activated state change configure.
    f.client(id).window(&surface).ack_last_and_commit();
    f.double_roundtrip(id);

    f.tethum().layout.toggle_window_floating(None);
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));
    f.double_roundtrip(id);

    // This should request the new size, 500 × 100.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Drop the Activated state (and with it, force a configure).
    unfocus_free_window(&mut f);
    f.double_roundtrip(id);
    // This should request the new size since the window hasn't committed yet.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: []"
    );

    // Ack but don't commit yet.
    let window = f.client(id).window(&surface);
    window.ack_last();
    f.roundtrip(id);
    // Bring the Activated state back.
    refocus_free_window(&mut f);
    f.double_roundtrip(id);
    // This should request the new size since the window hasn't committed yet.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Commit but with some different size.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.commit();
    f.double_roundtrip(id);
    // This shouldn't request anything.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Drop the Activated state.
    unfocus_free_window(&mut f);
    f.double_roundtrip(id);
    // This should request the current window size rather than keep requesting 500 × 100.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: []"
    );
}

#[test]
fn set_window_width_uses_current_height() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Resize to something different on both axes.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Request a width change.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));

    f.double_roundtrip(id);

    // This should use the current window height (200), rather than the initial window height (100).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 200, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn set_window_height_uses_current_width() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Resize to something different on both axes.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Request a width change.
    f.tethum()
        .layout
        .set_window_height(None, SizeChange::SetFixed(500));

    f.double_roundtrip(id);

    // This should use the current window width (200), rather than the initial window width (100).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 500, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn resize_to_same_size() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Resize to something different.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Request a size change to the same size.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(200));

    f.double_roundtrip(id);

    // This needn't request anything because we're already that size; the size in the current
    // server state matches the requested size.
    //
    // FIXME: However, currently it will request the size anyway because the code checks the
    // current server state, and the last size tethum requested of the window was 100×100 (even if
    // the window already acked and committed in response).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn resize_to_different_then_same() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Commit in response to any configure from the floating change.
    let window = f.client(id).window(&surface);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Request a size change to a different size.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));

    f.double_roundtrip(id);

    // This should request the new size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Before the window has a chance to respond, request a size change to the same, new size.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));

    // And also drop the Activated state to have some pending change.
    unfocus_free_window(&mut f);

    f.double_roundtrip(id);

    // This should keep requesting the new size (500 × 100) since the window has not responded to
    // it yet.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: []"
    );

    // Commit in response to the size change request.
    let window = f.client(id).window(&surface);
    window.set_size(300, 300);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // And also add the Activated state to have some pending change.
    refocus_free_window(&mut f);

    f.double_roundtrip(id);

    // This should request the current window size (300 × 300) since the window has committed in
    // response to the size change.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 300 × 300, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn restore_floating_size() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit in response to the floating configure.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Change back to tiling.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: no tiling strip exists, and the size already settled at 200 × 200,
    // so the toggle requests nothing.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Commit the settled size (no new configure arrived, so ack the last one again
    // would be a protocol error; just commit).
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.commit();
    f.roundtrip(id);

    // Change back to floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the size never left 200 × 200, so there is nothing new to request.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn moving_across_workspaces_doesnt_cancel_resize() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit in response to the floating configure.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Request a size change to a different size.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));
    f.double_roundtrip(id);

    // This should request the new size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 200, bounds: 1920 × 1080, states: [Activated]"
    );

    // Free canvas: no workspaces exist to move between. Drop the Activated state to
    // force a configure.
    unfocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should request the new size again (500 × 200) since the window hasn't responded to it.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 200, bounds: 1920 × 1080, states: []"
    );

    // Respond to the resize with a different size.
    let window = f.client(id).window(&surface);
    window.set_size(300, 300);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Add Activated back.
    refocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should request the current size (300 × 300) since the window responded to the change.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 300 × 300, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn moving_to_floating_doesnt_cancel_resize() {
    let (mut f, id, surface) = set_up();
    let _ = f.client(id).window(&surface).recent_configures();

    // Request a size change to a different size. Free canvas: the window is 100 × 100.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));
    f.double_roundtrip(id);

    // This should request the new size (500 × 100).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Before the window has a chance to respond, toggle. Free canvas: the window is
    // already free, and the uncommitted resize is still pending.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // The toggle must not cancel the outstanding resize: committing to it sticks.
    let window = f.client(id).window(&surface);
    window.set_size(500, 100);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
    assert_eq!(
        f.tethum().layout.focus().map(|w| w.size()),
        Some(Size::<i32, Logical>::from((500, 100)))
    );
}

#[test]
fn interactive_move_keeps_fullscreen_and_floating_size_is_restored_after() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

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

    // Leaving fullscreen afterwards requests the size it had before (200 × 200).
    let tethum = f.tethum();
    tethum.layout.interactive_move_end(&window);
    tethum.layout.set_fullscreen(&window, false);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn interactive_move_keeps_maximized_and_floating_size_is_restored_after() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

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

    // Unmaximizing afterwards requests the size it had before (200 × 200).
    let tethum = f.tethum();
    tethum.layout.interactive_move_end(&window);
    tethum.layout.set_maximized(&window, false);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 200, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn resize_during_interactive_move_propagates_to_floating() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Start an interactive move.
    let output = f.tethum_output(1);
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();
    tethum.layout
        .interactive_move_begin(window_id.clone(), &output, Point::default());
    tethum.layout.interactive_move_update(
        &window_id,
        Point::from((1000., 0.)),
        output,
        Point::default(),
    );
    f.double_roundtrip(id);

    // This shouldn't request any new size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Change size while we're being interactively moved.
    let window = f.client(id).window(&surface);
    window.set_size(300, 300);
    window.commit();
    f.double_roundtrip(id);

    // This shouldn't request any new size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // End the interactive move. Free canvas: no islands exist to join, so the window
    // stays free at the client-chosen 300 × 300 with nothing new requested.
    f.tethum().layout.interactive_move_end(&window_id);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn resize_in_steps() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Commit in response to the floating bounds state change configure.
    f.client(id).window(&surface).ack_last_and_commit();
    f.double_roundtrip(id);

    // Request a size change to a different size in two steps.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));
    f.tethum()
        .layout
        .set_window_height(None, SizeChange::SetFixed(500));
    f.double_roundtrip(id);

    // This should request the full new size (500 × 500) once.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 500, bounds: 1920 × 1080, states: [Activated]"
    );

    let window = f.client(id).window(&surface);
    let serial = window.configures_received.last().unwrap().0;

    // Request a size change now that the previous one is pending-but-not-acked.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(600));
    // Drop Activated to work around resize throttling.
    unfocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should request the new size (600 × 500) once.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 600 × 500, bounds: 1920 × 1080, states: []"
    );

    // Commit in response to the previous configure.
    let window = f.client(id).window(&surface);
    window.xdg_surface.ack_configure(serial);
    window.set_size(500, 500);
    window.commit();

    f.double_roundtrip(id);

    // This shouldn't request anything.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Request a height change now that the first one is committed-to, but the second isn't.
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    f.tethum()
        .layout
        .set_window_height(Some(&window), SizeChange::SetFixed(600));
    // Add Activated to work around resize throttling.
    refocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should request the latest sizes (600 × 600).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 600 × 600, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn state_change_doesnt_break_use_window_size() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Commit in response to the bounds change that comes with toggling floating.
    f.client(id).window(&surface).ack_last_and_commit();
    f.roundtrip(id);

    // Request a size change to a different size.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(500));
    f.double_roundtrip(id);

    // This should request the new size (500 × 100).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    let window = f.client(id).window(&surface);
    let serial = window.configures_received.last().unwrap().0;

    // Request a state change by dropping Activated.
    unfocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should request the new size (500 × 100).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 500 × 100, bounds: 1920 × 1080, states: []"
    );

    // Commit in response to the previous configure with a different size.
    let window = f.client(id).window(&surface);
    window.xdg_surface.ack_configure(serial);
    window.set_size(300, 300);
    window.commit();

    f.double_roundtrip(id);

    // This shouldn't request anything.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Request a height change now that the first one is committed-to, but the second isn't.
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();
    f.tethum()
        .layout
        .set_window_height(Some(&window), SizeChange::SetFixed(600));
    // Add Activated state to force a configure.
    refocus_free_window(&mut f);
    f.double_roundtrip(id);

    // This should already request the current width (300 × 600) rather than the pending previous
    // width (500 × 600) from the state change configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 300 × 600, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn interactive_move_restores_floating_size_when_set_to_floating() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size while we're floating and commit to make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Change back to tiling.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: no tiling exists and the size settled at 200 × 200, so nothing new.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Commit the settled size.
    let window = f.client(id).window(&surface);
    window.set_size(200, 200);
    window.commit();
    f.roundtrip(id);

    // Start an interactive move.
    let output = f.tethum_output(1);
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();
    tethum.layout
        .interactive_move_begin(window_id.clone(), &output, Point::default());
    tethum.layout.interactive_move_update(
        &window_id,
        Point::from((1000., 0.)),
        output,
        Point::default(),
    );
    f.double_roundtrip(id);

    // Free canvas: interactive move targets the ocean; no new size is requested.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Change interactive move to target floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the size stayed 200 × 200 throughout, so nothing new is requested.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // End the interactive move, placing the window into floating.
    f.tethum().layout.interactive_move_end(&window_id);
    f.double_roundtrip(id);

    // This should keep the floating window size (200 × 200).
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn floating_doesnt_store_fullscreen_size() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_output(2, (1280, 720));

    // Open a window fullscreen.
    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.set_fullscreen(None);
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // This should request 0 × 0 to unfullscreen.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 0 × 0, bounds: 1920 × 1080, states: [Activated]"
    );

    // Without committing, toggle again. Free canvas: no tiling exists, and the size
    // never left its commit, so there is nothing new to request.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // This should request nothing.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Commit in response.
    let window = f.client(id).window(&surface);
    window.set_size(100, 100);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Make the window floating again.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the size settled at 100 × 100, so nothing new is requested —
    // particularly not the fullscreen size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn floating_doesnt_store_maximized_size() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_output(2, (1280, 720));

    // Open a window maximized.
    let id = f.add_client();
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.set_maximized();
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // This should request 0 × 0 to unmaximize.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 0 × 0, bounds: 1920 × 1080, states: [Activated]"
    );

    // Without committing, toggle again. Free canvas: no tiling exists, and the size
    // never left its commit, so there is nothing new to request.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // This should request nothing.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Commit in response.
    let window = f.client(id).window(&surface);
    window.set_size(100, 100);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Make the window floating again.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the size settled at 100 × 100, so nothing new is requested —
    // particularly not the maximized size.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn floating_respects_non_fixed_min_max_rule() {
    let config = r##"
window-rule {
    min-width 200
    max-width 300
}
"##;
    let config = Config::parse_mem(config).unwrap();
    let (mut f, id, surface) = set_up_with_config(config);

    // Commit to the Activated state configure.
    f.client(id).window(&surface).ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // This should clamp to min-width and request 200 × 100.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Commit with a bigger width than max.
    let window = f.client(id).window(&surface);
    window.set_size(400, 100);
    window.ack_last_and_commit();
    f.roundtrip(id);

    // Make it tiling.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    f.client(id).window(&surface).ack_last_and_commit();
    f.roundtrip(id);

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the window already committed 400 × 100 and the toggle keeps its
    // size (clamped to max-width 300 only when a configure fires); with the size
    // already settled there is nothing new to request.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}

#[test]
fn unmap_from_floating() {
    let (mut f, id, surface) = set_up();

    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    // Resize to something different on both axes.
    let window = f.client(id).window(&surface);
    window.attach_null();
    window.commit();

    // Shouldn't panic.
    f.double_roundtrip(id);
}

#[test]
fn unfullscreen_to_floating_doesnt_send_extra_configure() {
    let (mut f, id, surface) = set_up();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.roundtrip(id);

    // Fullscreen.
    let window = f.client(id).window(&surface);
    window.set_fullscreen(None);
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Unfullscreen via the window request which requires a configure response.
    let window = f.client(id).window(&surface);
    window.unset_fullscreen();
    f.double_roundtrip(id);

    // This should configure only once and not twice. The window keeps its own size: no
    // resizing it to a floating default on the way out of fullscreen.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn unmaximize_to_floating_doesnt_send_extra_configure() {
    let (mut f, id, surface) = set_up();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.roundtrip(id);

    // Maximize.
    let window = f.client(id).window(&surface);
    window.set_maximized();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Unmaximzie via the window request which requires a configure response.
    let window = f.client(id).window(&surface);
    window.unset_maximized();
    f.double_roundtrip(id);

    // This should configure only once and not twice. The window keeps its own size: no
    // resizing it to a floating default on the way out of fullscreen.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 100 × 100, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn unfullscreen_to_same_size_floating() {
    let (mut f, id, surface) = set_up();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as fullscreen, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Fullscreen.
    let window = f.client(id).window(&surface);
    window.set_fullscreen(None);
    f.double_roundtrip(id);

    // The fullscreen configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    // Unfullscreen: the window is free, so it keeps its own size. (Toggling floating would
    // re-attach it to an island instead.)
    let window = f.client(id).window(&surface);
    window.unset_fullscreen();
    f.double_roundtrip(id);

    // We should see a configure with the same size and no Fullscreen state.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn unmaximize_to_same_size_floating() {
    let (mut f, id, surface) = set_up();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as maximized, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Maximize.
    let window = f.client(id).window(&surface);
    window.set_maximized();
    f.double_roundtrip(id);

    // The maximize configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Maximized]"
    );

    // Unmaximize: the window is free, so it keeps its own size. (Toggling floating would
    // re-attach it to an island instead.)
    let window = f.client(id).window(&surface);
    window.unset_maximized();
    f.double_roundtrip(id);

    // We should see a configure with the same size and no maximized state.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn unfullscreen_to_same_size_windowed_fullscreen_floating() {
    let (mut f, id, surface) = set_up();

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as fullscreen, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Fullscreen.
    let window = f.client(id).window(&surface);
    window.set_fullscreen(None);
    f.double_roundtrip(id);

    // The fullscreen configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    // Unfullscreen into windowed-fullscreen floating.
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);

    // Should send configure because the bounds have changed.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );
}

#[test]
fn unmaximize_to_same_size_windowed_fullscreen_floating() {
    let (mut f, id, surface) = set_up();

    let mapped = f.tethum().layout.windows().next().unwrap().1;
    let window_id = mapped.window.clone();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as maximized, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Maximize.
    let window = f.client(id).window(&surface);
    window.set_maximized();
    f.double_roundtrip(id);

    // The maximize configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Maximized]"
    );

    // Enable windowed-fullscreen.
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);
    // The windowed-fullscreen configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    // Disable windowed-fullscreen.
    f.tethum().layout.toggle_windowed_fullscreen(&window_id);
    f.double_roundtrip(id);

    // Should send configure dropping the Fullscreen state. It goes back to Maximized, which is
    // what it was before: niri's version of this test relied on the floating toggle to
    // unmaximize it, and free windows are never unmaximized by toggling floating.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Maximized]"
    );
}

#[test]
fn unfullscreen_to_same_size_same_bounds_floating() {
    let config = r##"
layout {
    gaps 0
}
"##;
    let config = Config::parse_mem(config).unwrap();
    let (mut f, id, surface) = set_up_with_config(config);

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as fullscreen, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Fullscreen.
    let window = f.client(id).window(&surface);
    window.set_fullscreen(None);
    f.double_roundtrip(id);

    // The fullscreen configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Fullscreen]"
    );

    // Unfullscreen: the window is free, so it keeps its own size. (Toggling floating would
    // re-attach it to an island instead.)
    let window = f.client(id).window(&surface);
    window.unset_fullscreen();
    f.double_roundtrip(id);

    // We should see a configure with the same size and no Fullscreen state.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn unmaximize_to_same_size_same_bounds_floating() {
    let config = r##"
layout {
    gaps 0
}
"##;
    let config = Config::parse_mem(config).unwrap();
    let (mut f, id, surface) = set_up_with_config(config);

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Change size to the same as fullscreen, make tethum remember it.
    let window = f.client(id).window(&surface);
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface).recent_configures();

    // Maximize.
    let window = f.client(id).window(&surface);
    window.set_maximized();
    f.double_roundtrip(id);

    // The maximize configure.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated, Maximized]"
    );

    // Unmaximize: the window is free, so it keeps its own size. (Toggling floating would
    // re-attach it to an island instead.)
    let window = f.client(id).window(&surface);
    window.unset_maximized();
    f.double_roundtrip(id);

    // We should see a configure with the same size and no Maximized state.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 1920 × 1080, bounds: 1920 × 1080, states: [Activated]"
    );
}

#[test]
fn repeated_size_request() {
    let (mut f, id, surface) = set_up();
    let _ = f.client(id).window(&surface).recent_configures();

    // Make it floating.
    f.tethum().layout.toggle_window_floating(None);
    f.double_roundtrip(id);

    // Free canvas: the size already settled at 100 × 100, so the toggle requests nothing.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Request a different width (200x100).
    f.tethum()
        .layout
        .set_window_width(None, SizeChange::SetFixed(200));
    f.tethum()
        .layout
        .set_window_height(None, SizeChange::SetFixed(100));
    f.double_roundtrip(id);

    // The 200x100 request.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @"size: 200 × 100, bounds: 1920 × 1080, states: [Activated]"
    );

    // Request a size change to the same size as we have just requested.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(200));
    f.double_roundtrip(id);

    // Should request nothing as this is a repeated same-size request in floating and the surface
    // hasn't committed to it yet.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Ack but don't commit yet.
    let window = f.client(id).window(&surface);
    window.ack_last();
    f.double_roundtrip(id);

    // Request a size change to the same size as we have just requested.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(200));
    f.double_roundtrip(id);

    // Should request nothing as this is a repeated same-size request in floating and the surface
    // hasn't committed to it yet.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );

    // Commit.
    let window = f.client(id).window(&surface);
    window.commit();
    f.double_roundtrip(id);

    // Request the size change again.
    f.tethum().layout.set_column_width(SizeChange::SetFixed(200));
    f.double_roundtrip(id);

    // This should send a new configure since the window had committed.
    //
    // FIXME: doesn't request that currently.
    assert_snapshot!(
        f.client(id).window(&surface).format_recent_configures(),
        @""
    );
}


/// A drag moves the window by the pointer delta in *view* units, so a zoomed camera must not
/// change the distance the window travels on the ocean.
#[test]
fn interactive_move_tracks_the_pointer_at_any_zoom() {
    let (mut f, id, surface) = set_up();
    let output = f.tethum_output(1);
    let tethum = f.tethum();
    let mapped = tethum.layout.windows().next().unwrap().1;
    let window = mapped.window.clone();

    let start_pos = Point::from((500., 500.));
    let before = tethum.layout.ocean().free().position(&window).unwrap();

    // Plain camera: 200, 100 output pixels move the window 200, 100 ocean units.
    tethum
        .layout
        .interactive_move_begin(window.clone(), &output, start_pos);
    tethum.layout.interactive_move_update(
        &window,
        Point::default(),
        output.clone(),
        start_pos + Point::from((200., 100.)),
    );
    let after = tethum.layout.ocean().free().position(&window).unwrap();
    assert_eq!(after - before, Point::from((200., 100.)));
    tethum.layout.interactive_move_end(&window);

    // Zoomed in 2x: the same screen movement is half the ocean distance.
    let tethum = f.tethum();
    tethum.layout.reset_camera(&output);
    let window = tethum.layout.windows().next().unwrap().1.window.clone();
    assert!(tethum.layout.zoom_camera(&output, 2., None));
    let before = tethum.layout.ocean().free().position(&window).unwrap();
    tethum
        .layout
        .interactive_move_begin(window.clone(), &output, start_pos);
    tethum.layout.interactive_move_update(
        &window,
        Point::default(),
        output.clone(),
        start_pos + Point::from((200., 100.)),
    );
    let after = tethum.layout.ocean().free().position(&window).unwrap();
    assert_eq!(after - before, Point::from((100., 50.)));

    // Zoomed out: the same screen movement is twice the ocean distance.
    let tethum = f.tethum();
    tethum.layout.reset_camera(&output);
    let window = tethum.layout.windows().next().unwrap().1.window.clone();
    assert!(tethum.layout.zoom_camera(&output, 0.5, None));
    let before = tethum.layout.ocean().free().position(&window).unwrap();
    tethum
        .layout
        .interactive_move_begin(window.clone(), &output, start_pos);
    tethum.layout.interactive_move_update(
        &window,
        Point::default(),
        output.clone(),
        start_pos + Point::from((200., 100.)),
    );
    let after = tethum.layout.ocean().free().position(&window).unwrap();
    assert_eq!(after - before, Point::from((400., 200.)));
    tethum.layout.interactive_move_end(&window);

    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface);
}

/// Hits land where the window is rendered, at any camera zoom.
#[test]
fn hits_match_the_rendered_window_at_any_zoom() {
    // With a border on, the window is inset within its tile, which must not shift the hit.
    let config = Config::parse_mem(
        r#"
        layout {
            border { on; width 8; }
        }
        "#,
    )
    .unwrap();
    let (mut f, _id, _surface) = set_up_with_config(config);
    let output = f.tethum_output(1);

    for zoom in [1., 2., 0.5] {
        let tethum = f.tethum();
        tethum.layout.reset_camera(&output);
        assert!(tethum.layout.zoom_camera(&output, zoom, None));

        let (pos, tile_size, size) = {
            let free = tethum.layout.ocean().free();
            let mapped = tethum.layout.windows().next().unwrap().1;
            let tile = free.tile(&mapped.window).unwrap();
            (
                free.position(&mapped.window).unwrap(),
                tile.tile_size(),
                tile.window_size(),
            )
        };
        // The window's rendered centre on screen (the window is centred within its tile).
        let mon = tethum.layout.monitor_for_output(&output).unwrap();
        let geo = mon.free_window_output_geo(tethum.layout.ocean(), pos, tile_size);
        let centre = geo.loc + geo.size.to_point().downscale(2.);
        let view_zoom = mon.view_zoom();

        let (window, hit) = mon
            .window_under(tethum.layout.ocean(), centre)
            .expect("window under its own rendered centre");
        let HitType::Input { win_pos } = hit else {
            panic!("zoom {zoom}: centre hit is not an input hit");
        };
        let logical = (centre - win_pos).downscale(view_zoom);
        let expected: Point<f64, Logical> = Point::from((size.w / 2., size.h / 2.));
        assert!(
            (logical.x - expected.x).abs() < 1.01 && (logical.y - expected.y).abs() < 1.01,
            "zoom {zoom}: hit reports {logical:?}, window centre is {expected:?} (window {window:?})"
        );
    }
    f.double_roundtrip(_id);
}
