use insta::assert_snapshot;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity,
};

use super::*;
use crate::tests::client::{LayerConfigureProps, LayerMargin};

#[test]
fn simple_top_anchor() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let layer = f.client(id).create_layer(None, Layer::Top, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 50");
}

#[test]
fn margin_overflow() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let layer = f.client(id).create_layer(None, Layer::Top, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top | Anchor::Bottom),
        margin: Some(LayerMargin {
            top: i32::MAX,
            right: i32::MAX,
            bottom: i32::MAX,
            left: i32::MAX,
        }),
        exclusive_zone: Some(i32::MAX),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 0 × 0");

    // Add a second one for good measure.
    let layer = f.client(id).create_layer(None, Layer::Top, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top | Anchor::Bottom),
        margin: Some(LayerMargin {
            top: i32::MAX,
            right: i32::MAX,
            bottom: i32::MAX,
            left: i32::MAX,
        }),
        exclusive_zone: Some(i32::MAX),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 0 × 0");
}

#[test]
fn unmap_through_null_buffer() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let layer = f.client(id).create_layer(None, Layer::Top, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 50");

    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // No new configure since nothing changed.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Unmap by attaching a null buffer. This moves the surface back to pre-initial-commit stage.
    layer.attach_null();
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // Configures must be empty because we haven't done an initial commit yet.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Do the initial commit again.
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 100)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // This is the new initial configure.
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 100");

    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"");
}

#[test]
fn multiple_commits_before_mapping() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let layer = f.client(id).create_layer(None, Layer::Top, "");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 50");

    // Change something that won't cause a configure.
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        kb_interactivity: Some(KeyboardInteractivity::OnDemand),
        ..Default::default()
    });
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // No new configure since the size hasn't changed.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Change something that will cause a configure.
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 100)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // Configure with new size.
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 100");

    // Map.
    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // No new configure since nothing changed.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Unmap by attaching a null buffer. This moves the surface back to pre-initial-commit stage.
    layer.attach_null();
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // Configures must be empty because we haven't done an initial commit yet.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Same configure props as before, but since we unmapped, we should get a new initial
    // configure (that will happen to match the previous configure we had got while mapped).
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 100)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 100");

    // Change something that won't cause a configure.
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 100)),
        kb_interactivity: Some(KeyboardInteractivity::OnDemand),
        ..Default::default()
    });
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // No new configure since the size hasn't changed.
    assert_snapshot!(layer.format_recent_configures(), @"");

    // Change something that will cause a configure.
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.double_roundtrip(id);

    let layer = f.client(id).layer(&surface);
    // Configure with new size.
    assert_snapshot!(layer.format_recent_configures(), @"size: 1920 × 50");
}

/// A camera locked onto a fullscreen window hides the top layer on its output: the bar takes no
/// pointer input there until the lock is released.
#[test]
fn locked_fullscreen_window_hides_the_bar() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    // A 50 px bar across the top, like a shell panel.
    let layer = f.client(id).create_layer(None, Layer::Top, "bar");
    let bar = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&bar);
    layer.attach_new_buffer();
    layer.set_size(1920, 50);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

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
    let on_bar = smithay::utils::Point::from((960., 20.));
    let bar_is_hit = |f: &mut Fixture| f.europa().contents_under(on_bar).layer.is_some();

    assert!(bar_is_hit(&mut f));

    // Locked but windowed: the bar stays.
    let europa = f.europa();
    let window_id = europa.layout.windows().next().unwrap().1.window.clone();
    assert!(europa.layout.toggle_follow_window(&output));
    assert!(bar_is_hit(&mut f));

    // Locked and fullscreen: the bar is gone, and the window is what the pointer finds there.
    f.europa().layout.set_fullscreen(&window_id, true);
    f.double_roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let under = f.europa().contents_under(on_bar);
    assert!(under.layer.is_none());
    assert!(under.window.is_some());

    // Releasing the lock brings it straight back, with the window still fullscreen.
    assert!(f.europa().layout.toggle_follow_window(&output));
    assert!(bar_is_hit(&mut f));

    // Locking again hides it; a pan on this monitor releases the lock like the toggle does.
    assert!(f.europa().layout.toggle_follow_window(&output));
    assert!(!bar_is_hit(&mut f));
    assert!(f
        .europa()
        .layout
        .pan_camera(&output, smithay::utils::Point::from((300., 0.))));
    assert!(bar_is_hit(&mut f));
}

/// A locked camera centers its window in what the bar leaves free, not in the whole screen, and
/// keeps it there through a resize. A window too big for that grows behind the bar, and a
/// fullscreen one covers the whole view.
#[test]
fn locked_camera_centers_its_window_below_the_bar() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    // A 50 px bar across the top that reserves its space, like a shell panel.
    let layer = f.client(id).create_layer(None, Layer::Top, "bar");
    let bar = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        exclusive_zone: Some(50),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&bar);
    layer.attach_new_buffer();
    layer.set_size(1920, 50);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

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
    let europa = f.europa();
    let window_id = europa.layout.windows().next().unwrap().1.window.clone();

    // Where the window sits on the output: its top-left corner and its size.
    let window_on_output = |f: &mut Fixture| {
        let layout = &mut f.europa().layout;
        layout.update_follow();
        let mon = layout.monitor_for_output(&output).unwrap();
        let free = layout.ocean().free();
        let pos = free.position(&window_id).unwrap();
        let size = free.tile(&window_id).unwrap().tile_size();
        (mon.ocean_to_output(layout.ocean(), pos), size)
    };
    let center_of = |f: &mut Fixture| {
        let (loc, size) = window_on_output(f);
        loc + size.to_point().downscale(2.)
    };

    // The bar leaves y 50..1080 free: its middle is 565, not 540.
    assert!(f.europa().layout.toggle_follow_window(&output));
    assert_eq!(center_of(&mut f), smithay::utils::Point::from((960., 565.)));

    // Resizing grows the window around that same point.
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(800, 600);
    window.commit();
    f.double_roundtrip(id);

    let (_, size) = window_on_output(&mut f);
    assert!(size.w >= 800. && size.h >= 600.);
    assert_eq!(center_of(&mut f), smithay::utils::Point::from((960., 565.)));

    // Too tall for the free area but not for the screen: it grows behind the bar instead of off
    // the bottom of the screen, and stays centered across.
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(800, 1050);
    window.commit();
    f.double_roundtrip(id);

    let (loc, size) = window_on_output(&mut f);
    assert!(size.h > 1030. && size.h < 1080.);
    assert_eq!(loc.y + size.h, 1080.);
    assert_eq!(loc.x + size.w / 2., 960.);

    // Bigger than the screen: centered on the screen.
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(2200, 1300);
    window.commit();
    f.double_roundtrip(id);

    assert_eq!(center_of(&mut f), smithay::utils::Point::from((960., 540.)));

    // Fullscreen hides the bar, so the window covers the view from its top-left corner.
    f.europa().layout.set_fullscreen(&window_id, true);
    f.double_roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(1920, 1080);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let (loc, size) = window_on_output(&mut f);
    assert_eq!(loc, smithay::utils::Point::from((0., 0.)));
    assert_eq!(size, smithay::utils::Size::from((1920., 1080.)));
}

/// Maximize fills what the bar leaves free: the window starts right under the bar instead of
/// behind it. Fullscreen is the one that covers the bar.
#[test]
fn maximized_window_fills_the_area_below_the_bar() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let layer = f.client(id).create_layer(None, Layer::Top, "bar");
    let bar = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        exclusive_zone: Some(50),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);

    let layer = f.client(id).layer(&bar);
    layer.attach_new_buffer();
    layer.set_size(1920, 50);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);

    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(400, 300);
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    let _ = f.client(id).window(&surface).recent_configures();

    let output = f.europa_output(1);
    let europa = f.europa();
    let window_id = europa.layout.windows().next().unwrap().1.window.clone();
    europa.layout.toggle_maximized(&window_id);
    f.double_roundtrip(id);

    // Asked to be as big as the screen minus the bar.
    let configures = f.client(id).window(&surface).format_recent_configures();
    assert!(configures.contains("size: 1920 × 1030"), "{configures}");
    assert!(configures.contains("Maximized"), "{configures}");

    // And placed right under the bar.
    let europa = f.europa();
    let mon = europa.layout.monitor_for_output(&output).unwrap();
    let pos = europa.layout.ocean().free().position(&window_id).unwrap();
    let on_output = mon.ocean_to_output(europa.layout.ocean(), pos);
    assert_eq!(on_output, smithay::utils::Point::from((0., 50.)));

    // The same action again puts it back.
    f.europa().layout.toggle_maximized(&window_id);
    f.double_roundtrip(id);
    let configures = f.client(id).window(&surface).format_recent_configures();
    assert!(!configures.contains("Maximized"), "{configures}");
}
