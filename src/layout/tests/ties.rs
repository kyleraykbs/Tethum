use super::*;

fn two_windows() -> (Layout<TestWindow>, Output) {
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
    let output = layout.outputs().next().cloned().unwrap();

    // Well apart, and not level. The move is animated: let it finish.
    layout.ocean_mut_free_move_by(&2, Point::from((1500., 300.)));
    settle(&mut layout);
    (layout, output)
}

fn rect(layout: &Layout<TestWindow>, id: usize) -> Rectangle<f64, Logical> {
    let free = layout.ocean().free();
    Rectangle::new(
        free.position(&id).unwrap(),
        free.tile(&id).unwrap().tile_size(),
    )
}

fn center(layout: &Layout<TestWindow>, id: usize) -> Point<f64, Logical> {
    let rect = rect(layout, id);
    rect.loc + rect.size.to_point().downscale(2.)
}

/// Draws frames 16 ms apart until nothing moves any more: the tie physics is asleep and no
/// window is animating. Returns how many frames it took.
fn settle(layout: &mut Layout<TestWindow>) -> usize {
    for frame in 0..600 {
        if !layout.are_animations_ongoing(None) {
            return frame;
        }
        advance_clock(layout, 16);
    }
    panic!("the windows never settled");
}

/// Whether two windows sit next to each other, a gap apart, with their centers lined up.
fn are_neighbors(layout: &Layout<TestWindow>, a: usize, b: usize) -> bool {
    let gap = layout.options.layout.tie_gap;
    let (ra, rb) = (rect(layout, a), rect(layout, b));
    let offset = center(layout, b) - center(layout, a);

    let beside = (offset.x.abs() - (ra.size.w + rb.size.w) / 2. - gap).abs() < 1.
        && offset.y.abs() < 1.;
    let stacked = (offset.y.abs() - (ra.size.h + rb.size.h) / 2. - gap).abs() < 1.
        && offset.x.abs() < 1.;
    beside || stacked
}

#[test]
fn tied_windows_come_together_and_settle() {
    let (mut layout, _output) = two_windows();
    assert!(!are_neighbors(&layout, 1, 2));
    assert!(!layout.are_animations_ongoing(None));

    assert_eq!(layout.toggle_tie(&1, &2), Some(true));
    assert!(layout.are_tied(&2, &1));
    assert!(layout.are_animations_ongoing(None));

    // "They should settle rather quickly": under two seconds of frames at the default speed.
    let frames = settle(&mut layout);
    assert!(frames < 120, "took {frames} frames");
    assert!(are_neighbors(&layout, 1, 2));
    layout.verify_invariants();
}

/// Frames two windows take to come together and settle at a tie speed.
fn frames_to_settle_at(speed: f64) -> usize {
    let mut options = Options::default();
    options.layout.tie_speed = speed;
    let mut layout = check_ops_with_options(
        options,
        [
            Op::AddOutput(1),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
        ],
    );
    layout.ocean_mut_free_move_by(&2, Point::from((1500., 300.)));
    settle(&mut layout);

    layout.toggle_tie(&1, &2);
    let frames = settle(&mut layout);
    assert!(are_neighbors(&layout, 1, 2));
    frames
}

#[test]
fn half_the_tie_speed_takes_twice_as_long() {
    let fast = frames_to_settle_at(1.);
    let slow = frames_to_settle_at(0.5);
    // Frame counts round, so allow a few frames either way.
    assert!(
        slow.abs_diff(fast * 2) <= 3,
        "speed 1 took {fast} frames, speed 0.5 took {slow}"
    );
}

#[test]
fn tying_tied_windows_again_unties_them() {
    let (mut layout, _output) = two_windows();
    assert_eq!(layout.toggle_tie(&1, &2), Some(true));
    settle(&mut layout);

    // Either way round.
    assert_eq!(layout.toggle_tie(&2, &1), Some(false));
    assert!(!layout.are_tied(&1, &2));
    assert_eq!(layout.tie_segments().count(), 0);

    // Untied, nothing holds them together any more.
    let before = rect(&layout, 2);
    layout.ocean_mut_free_move_by(&1, Point::from((-800., 0.)));
    settle(&mut layout);
    assert_eq!(rect(&layout, 2), before);
    layout.verify_invariants();
}

#[test]
fn a_window_cannot_be_tied_to_itself_or_to_nothing() {
    let (mut layout, _output) = two_windows();
    assert_eq!(layout.toggle_tie(&1, &1), None);
    assert_eq!(layout.toggle_tie(&1, &7), None);
    assert!(!layout.are_animations_ongoing(None));
}

#[test]
fn a_tied_window_follows_the_one_being_dragged() {
    let (mut layout, output) = two_windows();
    layout.toggle_tie(&1, &2);
    settle(&mut layout);
    let before = rect(&layout, 2);

    // Grab window 1 in its middle and carry it away.
    let grab = layout
        .monitor_for_output(&output)
        .unwrap()
        .ocean_to_output(layout.ocean(), center(&layout, 1));
    assert!(layout.interactive_move_begin(1, &output, grab));
    for step in 1..=30 {
        let by = Point::from((-10. * f64::from(step), 5. * f64::from(step)));
        assert!(layout.interactive_move_update(&1, Point::from((-10., 5.)), output.clone(), grab + by));
        advance_clock(&mut layout, 16);
    }

    // The dragged window is exactly where the pointer put it; the physics does not move it.
    let held = rect(&layout, 1);
    settle(&mut layout);
    assert_eq!(rect(&layout, 1), held);

    // The other one came along and is its neighbor again.
    assert_ne!(rect(&layout, 2), before);
    assert!(are_neighbors(&layout, 1, 2));

    layout.interactive_move_end(&1);
    settle(&mut layout);
    assert!(are_neighbors(&layout, 1, 2));
    layout.verify_invariants();
}

#[test]
fn moving_a_tied_window_wakes_the_physics() {
    let (mut layout, _output) = two_windows();
    layout.toggle_tie(&1, &2);
    settle(&mut layout);

    // Asleep: nothing to do, no frames asked for.
    assert!(!layout.refresh_ties());

    // Moved by something other than the physics, while it sleeps.
    layout.ocean_mut_free_move_by(&2, Point::from((600., 400.)));
    assert!(layout.refresh_ties());
    assert!(layout.are_animations_ongoing(None));

    settle(&mut layout);
    assert!(are_neighbors(&layout, 1, 2));
    // And then it sleeps again: nothing to do, no frames asked for.
    assert!(!layout.refresh_ties());
}

#[test]
fn closing_a_window_drops_its_ties() {
    let (mut layout, _output) = two_windows();
    layout.toggle_tie(&1, &2);
    settle(&mut layout);

    check_ops_on_layout(&mut layout, [Op::CloseWindow(2)]);
    assert_eq!(layout.tie_segments().count(), 0);
    assert!(!layout.refresh_ties());

    // The window that stays is not pulled around by a tie to nothing.
    let before = rect(&layout, 1);
    settle(&mut layout);
    assert_eq!(rect(&layout, 1), before);
    layout.verify_invariants();
}

#[test]
fn a_fullscreen_window_is_moved_by_the_physics() {
    let (mut layout, _output) = two_windows();
    layout.set_fullscreen(&1, true);
    settle(&mut layout);
    let (before_1, before_2) = (rect(&layout, 1), rect(&layout, 2));

    layout.toggle_tie(&1, &2);
    settle(&mut layout);

    // Both windows meet: the fullscreen one is pulled too, not held in place.
    assert_ne!(rect(&layout, 1).loc, before_1.loc);
    assert_ne!(rect(&layout, 2).loc, before_2.loc);
    assert!(are_neighbors(&layout, 1, 2));
    layout.verify_invariants();
}

#[test]
fn a_locked_camera_follows_its_window_as_the_tie_pulls_it() {
    let (mut layout, output) = two_windows();
    assert!(layout.toggle_follow_window(&output));
    let followed = *layout.follow_target(&output).unwrap();

    layout.toggle_tie(&1, &2);
    for _ in 0..600 {
        if !layout.are_animations_ongoing(None) {
            break;
        }
        advance_clock(&mut layout, 16);
        layout.update_follow();
        assert!(camera_is_centered_on(&layout, &output, followed));
    }
    assert!(are_neighbors(&layout, 1, 2));
    assert_eq!(layout.follow_target(&output), Some(&followed));
}

#[test]
fn tied_windows_keep_the_tie_gap_not_the_layout_gaps() {
    let mut options = Options::default();
    options.layout.gaps = 8.;
    options.layout.tie_gap = 40.;

    let mut layout = check_ops_with_options(
        options,
        [
            Op::AddOutput(1),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
        ],
    );
    layout.ocean_mut_free_move_by(&2, Point::from((1500., 0.)));
    settle(&mut layout);

    layout.toggle_tie(&1, &2);
    settle(&mut layout);

    let (left, right) = (rect(&layout, 1), rect(&layout, 2));
    let between = right.loc.x - (left.loc.x + left.size.w);
    assert!((between - 40.).abs() < 1., "{between} px between the tied windows");
}
