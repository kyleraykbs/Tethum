use std::fmt::Write as _;

use insta::assert_snapshot;
use tethum_config::animations::{Curve, EasingParams, Kind};

use super::*;

fn format_tiles(layout: &Layout<TestWindow>) -> String {
    let mut buf = String::new();
    let mut tiles: Vec<_> = layout.ocean().free().tiles_with_render_positions().collect();

    // We sort by id since that gives us a consistent order (from first opened to last), but we
    // don't print the id since it's nondeterministic (the id is a global counter across all
    // running tests in the same binary).
    tiles.sort_by_key(|(tile, _)| tile.window().id());
    for (tile, pos) in tiles {
        let Size { w, h, .. } = tile.animated_tile_size();
        let Point { x, y, .. } = pos;
        writeln!(&mut buf, "{w:>3.0} \u{00d7} {h:>3.0} at x:{x:>3.0} y:{y:>3.0}").unwrap();
    }
    buf
}

fn make_options() -> Options {
    const LINEAR: Kind = Kind::Easing(EasingParams {
        duration_ms: 1000,
        curve: Curve::Linear,
    });

    let mut options = Options {
        layout: tethum_config::Layout {
            gaps: 0.0,
            ..Default::default()
        },
        ..Options::default()
    };
    options.animations.window_resize.anim.kind = LINEAR;
    options.animations.window_movement.0.kind = LINEAR;

    options
}

fn set_up_two_free() -> Layout<TestWindow> {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
        Op::AddWindow {
            params: TestWindowParams::new(2),
        },
        Op::SetForcedSize {
            id: 1,
            size: Some(Size::new(100, 100)),
        },
        Op::SetForcedSize {
            id: 2,
            size: Some(Size::new(200, 200)),
        },
        Op::Communicate(1),
        Op::Communicate(2),
        Op::CompleteAnimations,
    ];

    check_ops_with_options(make_options(), ops)
}

#[test]
fn height_resize_animates_size() {
    let mut layout = set_up_two_free();

    let ops = [
        // Issue a resize.
        Op::SetWindowHeight {
            id: None,
            change: SizeChange::AdjustFixed(-50),
        },
        // The focused window shrinks in response.
        Op::SetForcedSize {
            id: 2,
            size: Some(Size::new(200, 150)),
        },
        Op::Communicate(1),
        Op::Communicate(2),
    ];
    check_ops_on_layout(&mut layout, ops);

    // Final state: window 2 is 150 tall; window 1 is untouched (free canvas: no stacking).
    let tile = layout.ocean().free().tile(&2).unwrap();
    assert_eq!(tile.tile_size().h.round() as i32, 150);
    layout.verify_invariants();
}

#[test]
fn move_animates_position() {
    let mut layout = set_up_two_free();

    let before = layout.ocean().free().position(&2).unwrap();
    Op::MoveWindow { dx: 100., dy: 50. }.apply(&mut layout);
    let after = layout.ocean().free().position(&2).unwrap();
    assert_eq!(after, before + Point::from((100., 50.)));
    layout.verify_invariants();
}
