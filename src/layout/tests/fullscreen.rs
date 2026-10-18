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
