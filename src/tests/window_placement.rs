use super::*;
use smithay::utils::Point;

/// A window with no position rule opens centred on the cursor, not in the middle of the view.
#[test]
fn new_window_opens_at_the_cursor() {
    let mut f = Fixture::new();
    f.add_output(1, (1280, 720));

    let id = f.add_client();
    f.roundtrip(id);

    // Park the cursor well away from the middle of the view.
    {
        let client = f.client(id);
        let manager = client.state.virtual_pointer_manager.as_ref().unwrap();
        let pointer = manager.create_virtual_pointer(None, &client.qh, ());
        pointer.motion_absolute(0, 900, 300, 1280, 720);
    }
    f.roundtrip(id);

    let surface = {
        let client = f.client(id);
        let window = client.create_window();
        let surface = window.surface.clone();
        client.window(&surface).commit();
        surface
    };
    f.roundtrip(id);

    {
        let client = f.client(id);
        let window = client.window(&surface);
        window.attach_new_buffer();
        window.ack_last_and_commit();
    }
    f.double_roundtrip(id);

    let europa = f.europa();
    let layout = &europa.layout;
    assert_eq!(layout.ocean().free().len(), 1);
    let (tile, pos) = layout.ocean().free().tiles_with_positions().next().unwrap();

    let out = europa.global_space.outputs().next().unwrap();
    let mon = layout.monitor_for_output(&out).unwrap();
    let anchor = mon.camera_home_ocean(layout.ocean()) + mon.camera.pan;
    let expected = anchor + Point::from((900., 300.)) - tile.tile_size().to_point().downscale(2.);

    assert!(
        (pos.x - expected.x).abs() < 1. && (pos.y - expected.y).abs() < 1.,
        "window opened at {pos:?}, expected {expected:?} (centred on the cursor)"
    );
}
