use std::fmt::Write as _;

use insta::assert_snapshot;
use tethum_ipc::SizeChange;
use wayland_client::protocol::wl_surface::WlSurface;

use super::client::ClientId;
use super::*;
use crate::layout::LayoutElement;
use crate::tethum::Tethum;

fn format_window_sizes(tethum: &Tethum) -> String {
    let mut buf = String::new();
    for (_out, mapped) in tethum.layout.windows() {
        let size = mapped.size();
        writeln!(&mut buf, "{} × {}", size.w, size.h).unwrap();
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

#[test]
fn free_windows_resize_independently() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let surface1 = create_window(&mut f, id, 100, 100);
    let surface2 = create_window(&mut f, id, 200, 200);
    f.double_roundtrip(id);

    let _ = f.client(id).window(&surface1).recent_configures();
    let _ = f.client(id).window(&surface2).recent_configures();

    // Free canvas: no columns exist, so consume is a no-op and sizes stay put.
    f.tethum().layout.consume_or_expel_window_left(None);
    f.double_roundtrip(id);

    assert_snapshot!(
        f.client(id).window(&surface1).format_recent_configures(),
        @""
    );
    assert_snapshot!(
        f.client(id).window(&surface2).format_recent_configures(),
        @""
    );

    // Newest window draws first.
    assert_snapshot!(format_window_sizes(f.tethum()), @r"
    200 × 200
    100 × 100
    ");

    // Issue a resize of the focused window.
    f.tethum()
        .layout
        .set_window_width(None, SizeChange::SetFixed(300));
    f.double_roundtrip(id);

    // Commit window 2 (the focused one) in response to resize.
    let window = f.client(id).window(&surface2);
    window.set_size(300, 200);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    // Window 1 is untouched; window 2 took its size.
    assert_snapshot!(format_window_sizes(f.tethum()), @r"
    300 × 200
    100 × 100
    ");
}
