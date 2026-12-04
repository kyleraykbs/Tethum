use std::fmt::Write as _;
use std::time::Duration;

use insta::assert_snapshot;
use tethum_config::animations::{Curve, EasingParams, Kind};
use tethum_config::Config;
use tethum_ipc::SizeChange;
use smithay::utils::{Point, Size};
use wayland_client::protocol::wl_surface::WlSurface;

use super::client::ClientId;
use super::*;
use crate::tethum::Tethum;

fn format_tiles(tethum: &Tethum) -> String {
    let mut buf = String::new();
    let mut tiles: Vec<_> = tethum
        .layout
        .ocean()
        .free()
        .tiles_with_render_positions()
        .collect();

    // We sort by id since that gives us a consistent order (from first opened to last), but we
    // don't print the id since it's nondeterministic (the id is a global counter across all
    // running tests in the same binary).
    tiles.sort_by_key(|(tile, _)| tile.window().id().get());
    for (tile, pos) in tiles {
        let Size { w, h, .. } = tile.animated_tile_size();
        let Point { x, y, .. } = pos;
        writeln!(&mut buf, "{w:>3.0} × {h:>3.0} at x:{x:>3.0} y:{y:>3.0}").unwrap();
    }
    buf
}

fn create_window(f: &mut Fixture, id: ClientId, w: u16, h: u16) -> WlSurface {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(w, h);
    window.ack_last_and_commit();
    f.roundtrip(id);

    surface
}

fn set_time(tethum: &mut Tethum, time: Duration) {
    // This is a bit involved because we're dealing with an AdjustableClock that maintains its own
    // internal current_time.

    // First, reset current_time to zero by matching unadjusted time to it (at rate 0.0), then
    // setting unadjusted time to zero at rate 1.0 (causing current_time to also go to zero).
    let now = tethum.clock.now();
    tethum.clock.set_unadjusted(now);
    let _ = tethum.clock.now();
    tethum.clock.set_unadjusted(Duration::ZERO);
    tethum.clock.set_rate(1.0);
    let _ = tethum.clock.now();

    // Now, set the desired time at rate 1.0.
    tethum.clock.set_unadjusted(time);
    let _ = tethum.clock.now();

    // Freeze the clock so that clear() inside the tethum loop callback followed by some get()
    // doesn't replace it with the monotonic time.
    tethum.clock.set_rate(0.0);
}

// Sets up a fixture with linear animations, a renderer, and an output.
fn set_up() -> Fixture {
    const LINEAR: Kind = Kind::Easing(EasingParams {
        duration_ms: 1000,
        curve: Curve::Linear,
    });

    let mut config = Config::default();
    config.layout.gaps = 0.0;
    config.animations.window_resize.anim.kind = LINEAR;
    config.animations.window_movement.0.kind = LINEAR;

    let mut f = Fixture::with_config(config);
    f.tethum_state().backend.headless().add_renderer().unwrap();
    f.add_output(1, (1920, 1080));

    f
}

fn set_up_two_in_column() -> (Fixture, ClientId, WlSurface, WlSurface) {
    let mut f = set_up();

    let id = f.add_client();

    let surface1 = create_window(&mut f, id, 100, 100);
    let surface2 = create_window(&mut f, id, 200, 200);
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface1).recent_configures();
    let _ = f.client(id).window(&surface2).recent_configures();

    // Free canvas: no columns exist; windows sit where they opened.
    set_time(f.tethum(), Duration::ZERO);
    f.tethum_complete_animations();

    (f, id, surface1, surface2)
}

#[test]
fn egl_height_resize_animates_size() {
    let (mut f, id, surface1, _surface2) = set_up_two_in_column();

    // Focus the first window and issue a resize.
    let win = f
        .tethum()
        .layout
        .windows()
        .next()
        .map(|(_, m)| m.window.clone())
        .unwrap();
    f.tethum().layout.activate_window(&win);
    f.tethum()
        .layout
        .set_window_height(None, SizeChange::AdjustFixed(-50));
    f.double_roundtrip(id);

    // The focused window shrinks in response.
    let window = f.client(id).window(&surface1);
    window.set_size(100, 50);
    window.ack_last_and_commit();

    // This starts the resize animation.
    f.roundtrip(id);

    // Advance the time halfway.
    set_time(f.tethum(), Duration::from_millis(500));
    f.tethum().advance_animations();

    // Advance the time to completion.
    set_time(f.tethum(), Duration::from_millis(1000));
    f.tethum().advance_animations();

    // Final state at 50 px tall; no other window moves (free canvas: no stacking).
    let tiles = format_tiles(f.tethum());
    assert!(tiles.contains("100 ×  50"), "tiles:\n{tiles}");
}

#[test]
fn egl_clientside_height_change_doesnt_animate() {
    let (mut f, id, surface1, _surface2) = set_up_two_in_column();

    // A window shrinks by itself, without a tethum-issued resize.
    let window = f.client(id).window(&surface1);
    window.set_size(100, 50);
    window.commit();

    // This does not start any animations; the size applies right away.
    f.roundtrip(id);

    let tiles = format_tiles(f.tethum());
    assert!(tiles.contains("100 ×  50"), "tiles:\n{tiles}");
}
