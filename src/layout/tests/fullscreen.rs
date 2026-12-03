use super::*;

#[test]
fn fullscreen_covers_view_and_restores() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);

    let before = layout.ocean().free().position(&1).unwrap();
    layout.set_fullscreen(&1, true);
    assert!(layout.ocean().free().tile(&1).unwrap().window().pending_sizing_mode().is_fullscreen());
    layout.set_fullscreen(&1, false);
    assert!(!layout.ocean().free().tile(&1).unwrap().window().pending_sizing_mode().is_fullscreen());
    // Restored where it was.
    assert_eq!(layout.ocean().free().position(&1).unwrap(), before);
    layout.verify_invariants();
}

#[test]
fn maximize_remembers_size() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);

    layout.set_maximized(&1, true);
    assert!(layout.ocean().free().tile(&1).unwrap().window().pending_sizing_mode().is_maximized());
    layout.set_maximized(&1, false);
    assert!(!layout.ocean().free().tile(&1).unwrap().window().pending_sizing_mode().is_maximized());
    layout.verify_invariants();
}

fn is_fullscreen(layout: &Layout<TestWindow>, id: usize) -> bool {
    let tile = layout.ocean().free().tile(&id).unwrap();
    tile.window().pending_sizing_mode().is_fullscreen()
}

#[test]
fn dragging_a_fullscreen_window_keeps_it_fullscreen() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);
    let output = layout.outputs().next().cloned().unwrap();

    let before = layout.ocean().free().position(&1).unwrap();
    layout.set_fullscreen(&1, true);
    let fullscreen_at = layout.ocean().free().position(&1).unwrap();

    // Grab it in the middle of the screen and carry it away, further than any snap reaches.
    let grab = layout.monitor_for_output(&output).unwrap().view_size().to_point().downscale(2.);
    let by = Point::from((300., 200.));
    assert!(layout.interactive_move_begin(1, &output, grab));
    assert!(is_fullscreen(&layout, 1));
    assert!(layout.interactive_move_update(&1, by, output.clone(), grab + by));
    layout.interactive_move_end(&1);

    assert!(is_fullscreen(&layout, 1));
    assert_eq!(layout.ocean().free().position(&1).unwrap(), fullscreen_at + by);

    // Leaving fullscreen puts it back relative to where the fullscreen window is now.
    layout.set_fullscreen(&1, false);
    assert_eq!(layout.ocean().free().position(&1).unwrap(), before + by);
    layout.verify_invariants();
}

#[test]
fn dragging_a_maximized_window_keeps_it_maximized() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);
    let output = layout.outputs().next().cloned().unwrap();
    let is_maximized = |layout: &Layout<TestWindow>| {
        let tile = layout.ocean().free().tile(&1).unwrap();
        tile.window().pending_sizing_mode().is_maximized()
    };

    let before = layout.ocean().free().position(&1).unwrap();
    layout.set_maximized(&1, true);
    let maximized_at = layout.ocean().free().position(&1).unwrap();

    let grab = layout.monitor_for_output(&output).unwrap().view_size().to_point().downscale(2.);
    let by = Point::from((300., 200.));
    assert!(layout.interactive_move_begin(1, &output, grab));
    assert!(layout.interactive_move_update(&1, by, output.clone(), grab + by));
    layout.interactive_move_end(&1);

    assert!(is_maximized(&layout));
    assert_eq!(layout.ocean().free().position(&1).unwrap(), maximized_at + by);

    // Unmaximizing puts it back relative to where the maximized window is now.
    layout.set_maximized(&1, false);
    assert_eq!(layout.ocean().free().position(&1).unwrap(), before + by);
    layout.verify_invariants();
}

#[test]
fn locked_fullscreen_window_drags_on_its_own_monitor() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);
    let output = layout.outputs().next().cloned().unwrap();

    assert!(layout.toggle_follow_window(&output));
    layout.set_fullscreen(&1, true);
    layout.update_follow();
    let before = layout.ocean().free().position(&1).unwrap();

    // The camera follows, so the window keeps covering the screen while it moves on the ocean.
    let grab = layout.monitor_for_output(&output).unwrap().view_size().to_point().downscale(2.);
    assert!(layout.interactive_move_begin(1, &output, grab));
    for step in 1..=10 {
        let by = Point::from((5. * f64::from(step), 0.));
        assert!(layout.interactive_move_update(&1, Point::from((5., 0.)), output.clone(), grab + by));
        layout.update_follow();
    }
    layout.interactive_move_end(&1);

    assert_eq!(layout.ocean().free().position(&1).unwrap(), before + Point::from((50., 0.)));
    assert!(is_fullscreen(&layout, 1));
    assert_eq!(layout.follow_target(&output), Some(&1));
    layout.verify_invariants();
}

#[test]
fn toggle_maximized_maximizes_and_restores() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ];
    let mut layout = check_ops(ops);
    let is_maximized = |layout: &Layout<TestWindow>| {
        let tile = layout.ocean().free().tile(&1).unwrap();
        tile.window().pending_sizing_mode().is_maximized()
    };
    let before = layout.ocean().free().position(&1).unwrap();

    layout.toggle_maximized(&1);
    assert!(is_maximized(&layout));

    layout.toggle_maximized(&1);
    assert!(!is_maximized(&layout));
    assert_eq!(layout.ocean().free().position(&1).unwrap(), before);
    layout.verify_invariants();
}

#[test]
fn hover_focus_does_not_raise_the_window() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
        Op::AddWindow {
            params: TestWindowParams::new(2),
        },
    ];
    let mut layout = check_ops(ops);
    let stack = |layout: &Layout<TestWindow>| -> Vec<usize> {
        let free = layout.ocean().free();
        free.tiles_with_positions().map(|(tile, _)| *tile.window().id()).collect()
    };

    // The newest window is on top and focused.
    let before = stack(&layout);
    assert_eq!(before[0], 2);

    // Focus-follows-mouse onto the one underneath: focused, and still underneath.
    layout.activate_window_without_raising(&1);
    assert_eq!(layout.focus().map(|win| *win.id()), Some(1));
    assert_eq!(stack(&layout), before);

    // A click is what raises.
    layout.activate_window(&1);
    assert_eq!(stack(&layout)[0], 1);
    layout.verify_invariants();
}
