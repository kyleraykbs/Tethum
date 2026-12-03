use std::cell::{Cell, OnceCell, RefCell};

use europa_config::utils::Flag;
use europa_config::workspace::WorkspaceName;
use europa_config::{
    CenterFocusedColumn, FloatOrInt, OutputName, Struts, TabIndicatorLength, TabIndicatorPosition,
    WorkspaceReference,
};
use proptest::prelude::*;
use proptest_derive::Arbitrary;
use smithay::output::{Mode, PhysicalProperties, Subpixel};
use smithay::utils::Rectangle;

use super::*;
use crate::layout::monitor::CastBoxHit;
use crate::layout::ocean::CastBox;

mod animations;
mod fullscreen;
mod ties;

impl<W: LayoutElement> Default for Layout<W> {
    fn default() -> Self {
        Self::with_options(Clock::with_time(Duration::ZERO), Default::default())
    }
}

#[derive(Debug)]
struct TestWindowInner {
    id: usize,
    parent_id: Cell<Option<usize>>,
    bbox: Cell<Rectangle<i32, Logical>>,
    initial_bbox: Rectangle<i32, Logical>,
    requested_size: Cell<Option<Size<i32, Logical>>>,
    // Emulates the window ignoring the compositor-provided size.
    forced_size: Cell<Option<Size<i32, Logical>>>,
    min_size: Size<i32, Logical>,
    max_size: Size<i32, Logical>,
    pending_sizing_mode: Cell<SizingMode>,
    pending_activated: Cell<bool>,
    sizing_mode: Cell<SizingMode>,
    is_windowed_fullscreen: Cell<bool>,
    is_pending_windowed_fullscreen: Cell<bool>,
    animate_next_configure: Cell<bool>,
    animation_snapshot: RefCell<Option<LayoutElementRenderSnapshot>>,
    rules: ResolvedWindowRules,
}

#[derive(Debug, Clone)]
struct TestWindow(Rc<TestWindowInner>);

#[derive(Debug, Clone, Arbitrary)]
struct TestWindowParams {
    #[proptest(strategy = "1..=5usize")]
    id: usize,
    #[proptest(strategy = "arbitrary_parent_id()")]
    parent_id: Option<usize>,
    is_floating: bool,
    #[proptest(strategy = "arbitrary_bbox()")]
    bbox: Rectangle<i32, Logical>,
    #[proptest(strategy = "arbitrary_min_max_size()")]
    min_max_size: (Size<i32, Logical>, Size<i32, Logical>),
    #[proptest(strategy = "prop::option::of(arbitrary_rules())")]
    rules: Option<ResolvedWindowRules>,
}

impl TestWindowParams {
    pub fn new(id: usize) -> Self {
        Self {
            id,
            parent_id: None,
            is_floating: false,
            bbox: Rectangle::from_size(Size::from((100, 200))),
            min_max_size: Default::default(),
            rules: None,
        }
    }
}

impl TestWindow {
    fn new(params: TestWindowParams) -> Self {
        Self(Rc::new(TestWindowInner {
            id: params.id,
            parent_id: Cell::new(params.parent_id),
            bbox: Cell::new(params.bbox),
            initial_bbox: params.bbox,
            requested_size: Cell::new(None),
            forced_size: Cell::new(None),
            min_size: params.min_max_size.0,
            max_size: params.min_max_size.1,
            pending_sizing_mode: Cell::new(SizingMode::Normal),
            pending_activated: Cell::new(false),
            sizing_mode: Cell::new(SizingMode::Normal),
            is_windowed_fullscreen: Cell::new(false),
            is_pending_windowed_fullscreen: Cell::new(false),
            animate_next_configure: Cell::new(false),
            animation_snapshot: RefCell::new(None),
            rules: params.rules.unwrap_or_default(),
        }))
    }

    fn communicate(&self) -> bool {
        let mut changed = false;

        let size = self.0.forced_size.get().or(self.0.requested_size.get());
        if let Some(size) = size {
            assert!(size.w >= 0);
            assert!(size.h >= 0);

            let mut new_bbox = self.0.initial_bbox;
            if size.w != 0 {
                new_bbox.size.w = size.w;
            }
            if size.h != 0 {
                new_bbox.size.h = size.h;
            }

            if self.0.bbox.get() != new_bbox {
                if self.0.animate_next_configure.get() {
                    self.0.animation_snapshot.replace(Some(RenderSnapshot {
                        contents: Vec::new(),
                        contents_with_blocked_out_bg: None,
                        blocked_out_contents: Vec::new(),
                        block_out_from: None,
                        size: self.0.bbox.get().size.to_f64(),
                        texture: OnceCell::new(),
                        texture_with_blocked_out_bg: Default::default(),
                        blocked_out_texture: OnceCell::new(),
                    }));
                }

                self.0.bbox.set(new_bbox);
                changed = true;
            }
        }

        self.0.animate_next_configure.set(false);

        if self.0.sizing_mode.get() != self.0.pending_sizing_mode.get() {
            self.0.sizing_mode.set(self.0.pending_sizing_mode.get());
            changed = true;
        }

        if self.0.is_windowed_fullscreen.get() != self.0.is_pending_windowed_fullscreen.get() {
            self.0
                .is_windowed_fullscreen
                .set(self.0.is_pending_windowed_fullscreen.get());
            changed = true;
        }

        changed
    }
}

impl LayoutElement for TestWindow {
    type Id = usize;

    fn id(&self) -> &Self::Id {
        &self.0.id
    }

    fn size(&self) -> Size<i32, Logical> {
        self.0.bbox.get().size
    }

    fn buf_loc(&self) -> Point<i32, Logical> {
        (0, 0).into()
    }

    fn is_in_input_region(&self, _point: Point<f64, Logical>) -> bool {
        false
    }

    fn request_size(
        &mut self,
        size: Size<i32, Logical>,
        mode: SizingMode,
        _animate: bool,
        _transaction: Option<Transaction>,
    ) {
        if self.0.requested_size.get() != Some(size) {
            self.0.requested_size.set(Some(size));
            self.0.animate_next_configure.set(true);
        }

        self.0.pending_sizing_mode.set(mode);

        if mode.is_fullscreen() {
            self.0.is_pending_windowed_fullscreen.set(false);
        }
    }

    fn min_size(&self) -> Size<i32, Logical> {
        self.0.min_size
    }

    fn max_size(&self) -> Size<i32, Logical> {
        self.0.max_size
    }

    fn is_wl_surface(&self, _wl_surface: &WlSurface) -> bool {
        false
    }

    fn set_preferred_scale_transform(&self, _scale: output::Scale, _transform: Transform) {}

    fn has_ssd(&self) -> bool {
        false
    }

    fn output_enter(&self, _output: &Output) {}

    fn output_leave(&self, _output: &Output) {}

    fn set_offscreen_data(&self, _data: Option<OffscreenData>) {}

    fn set_activated(&mut self, active: bool) {
        self.0.pending_activated.set(active);
    }

    fn set_bounds(&self, _bounds: Size<i32, Logical>) {}

    fn is_ignoring_opacity_window_rule(&self) -> bool {
        false
    }

    fn configure_intent(&self) -> ConfigureIntent {
        ConfigureIntent::CanSend
    }

    fn send_pending_configure(&mut self) {}

    fn set_active_in_column(&mut self, _active: bool) {}

    fn set_floating(&mut self, _floating: bool) {}

    fn sizing_mode(&self) -> SizingMode {
        self.0.sizing_mode.get()
    }

    fn pending_sizing_mode(&self) -> SizingMode {
        self.0.pending_sizing_mode.get()
    }

    fn size_request_idle(&self) -> bool {
        true
    }

    fn requested_size(&self) -> Option<Size<i32, Logical>> {
        self.0.requested_size.get()
    }

    fn is_windowed_fullscreen(&self) -> bool {
        self.0.is_windowed_fullscreen.get()
    }

    fn is_pending_windowed_fullscreen(&self) -> bool {
        self.0.is_pending_windowed_fullscreen.get()
    }

    fn request_windowed_fullscreen(&mut self, value: bool) {
        self.0.is_pending_windowed_fullscreen.set(value);
    }

    fn is_child_of(&self, parent: &Self) -> bool {
        self.0.parent_id.get() == Some(parent.0.id)
    }

    fn refresh(&self) {}

    fn rules(&self) -> &ResolvedWindowRules {
        &self.0.rules
    }

    fn take_animation_snapshot(&mut self) -> Option<LayoutElementRenderSnapshot> {
        self.0.animation_snapshot.take()
    }

    fn set_interactive_resize(&mut self, _data: Option<InteractiveResizeData>) {}

    fn cancel_interactive_resize(&mut self) {}

    fn on_commit(&mut self, _serial: Serial) {}

    fn interactive_resize_data(&self) -> Option<InteractiveResizeData> {
        None
    }

    fn is_urgent(&self) -> bool {
        false
    }
}

fn arbitrary_size() -> impl Strategy<Value = Size<i32, Logical>> {
    any::<(u16, u16)>().prop_map(|(w, h)| Size::from((w.max(1).into(), h.max(1).into())))
}

fn arbitrary_bbox() -> impl Strategy<Value = Rectangle<i32, Logical>> {
    any::<(i16, i16, u16, u16)>().prop_map(|(x, y, w, h)| {
        let loc: Point<i32, _> = Point::from((x.into(), y.into()));
        let size: Size<i32, _> = Size::from((w.max(1).into(), h.max(1).into()));
        Rectangle::new(loc, size)
    })
}

fn arbitrary_size_change() -> impl Strategy<Value = SizeChange> {
    prop_oneof![
        (0..).prop_map(SizeChange::SetFixed),
        (0f64..).prop_map(SizeChange::SetProportion),
        any::<i32>().prop_map(SizeChange::AdjustFixed),
        any::<f64>().prop_map(SizeChange::AdjustProportion),
        // Interactive resize can have negative values here.
        Just(SizeChange::SetFixed(-100)),
    ]
}

fn arbitrary_position_change() -> impl Strategy<Value = PositionChange> {
    prop_oneof![
        (-1000f64..1000f64).prop_map(PositionChange::SetFixed),
        any::<f64>().prop_map(PositionChange::SetProportion),
        (-1000f64..1000f64).prop_map(PositionChange::AdjustFixed),
        any::<f64>().prop_map(PositionChange::AdjustProportion),
        any::<f64>().prop_map(PositionChange::SetFixed),
        any::<f64>().prop_map(PositionChange::AdjustFixed),
    ]
}

fn arbitrary_min_max() -> impl Strategy<Value = (i32, i32)> {
    prop_oneof![
        Just((0, 0)),
        (1..65536).prop_map(|n| (n, n)),
        (1..65536).prop_map(|min| (min, 0)),
        (1..).prop_map(|max| (0, max)),
        (1..65536, 1..).prop_map(|(min, max): (i32, i32)| (min, max.max(min))),
    ]
}

fn arbitrary_min_max_size() -> impl Strategy<Value = (Size<i32, Logical>, Size<i32, Logical>)> {
    prop_oneof![
        5 => (arbitrary_min_max(), arbitrary_min_max()).prop_map(
            |((min_w, max_w), (min_h, max_h))| {
                let min_size = Size::from((min_w, min_h));
                let max_size = Size::from((max_w, max_h));
                (min_size, max_size)
            },
        ),
        1 => arbitrary_min_max().prop_map(|(w, h)| {
            let size = Size::from((w, h));
            (size, size)
        }),
    ]
}

prop_compose! {
    fn arbitrary_rules()(
        focus_ring in arbitrary_focus_ring(),
        border in arbitrary_border(),
    ) -> ResolvedWindowRules {
        ResolvedWindowRules {
            focus_ring,
            border,
            ..ResolvedWindowRules::default()
        }
    }
}

fn arbitrary_view_offset_gesture_delta() -> impl Strategy<Value = f64> {
    prop_oneof![(-10f64..10f64), (-50000f64..50000f64),]
}

fn arbitrary_resize_edge() -> impl Strategy<Value = ResizeEdge> {
    prop_oneof![
        Just(ResizeEdge::RIGHT),
        Just(ResizeEdge::BOTTOM),
        Just(ResizeEdge::LEFT),
        Just(ResizeEdge::TOP),
        Just(ResizeEdge::BOTTOM_RIGHT),
        Just(ResizeEdge::BOTTOM_LEFT),
        Just(ResizeEdge::TOP_RIGHT),
        Just(ResizeEdge::TOP_LEFT),
        Just(ResizeEdge::empty()),
    ]
}

fn arbitrary_scale() -> impl Strategy<Value = f64> {
    prop_oneof![Just(1.), Just(1.5), Just(2.),]
}

fn arbitrary_msec_delta() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => Just(-1000),
        2 => Just(-10),
        1 => Just(0),
        2 => Just(10),
        6 => Just(1000),
    ]
}

fn arbitrary_parent_id() -> impl Strategy<Value = Option<usize>> {
    prop_oneof![
        5 => Just(None),
        1 => prop::option::of(1..=5usize),
    ]
}

fn arbitrary_scroll_direction() -> impl Strategy<Value = ScrollDirection> {
    prop_oneof![Just(ScrollDirection::Left), Just(ScrollDirection::Right)]
}

fn arbitrary_spacing() -> impl Strategy<Value = f64> {
    // Give equal weight to:
    // - 0: the element is disabled
    // - 4: some reasonable value
    // - random value, likely unreasonably big
    prop_oneof![Just(0.), Just(4.), ((1.)..=65535.)]
}

fn arbitrary_layout_part() -> impl Strategy<Value = europa_config::LayoutPart> {
    Just(europa_config::LayoutPart::default())
}


fn arbitrary_column_display() -> impl Strategy<Value = ColumnDisplay> {
    prop_oneof![Just(ColumnDisplay::Normal), Just(ColumnDisplay::Tabbed)]
}

prop_compose! {
    fn arbitrary_focus_ring()(
        off in any::<bool>(),
        width in prop::option::of(arbitrary_spacing().prop_map(FloatOrInt)),
    ) -> europa_config::BorderRule {
        europa_config::BorderRule {
            off,
            on: !off,
            width,
            ..Default::default()
        }
    }
}

prop_compose! {
    fn arbitrary_border()(
        off in any::<bool>(),
        width in prop::option::of(arbitrary_spacing().prop_map(FloatOrInt)),
    ) -> europa_config::BorderRule {
        europa_config::BorderRule {
            off,
            on: !off,
            width,
            ..Default::default()
        }
    }
}

/// Free-canvas ops: outputs are cameras, windows open free on the ocean.
#[derive(Debug, Clone, Arbitrary)]
enum Op {
    AddOutput(#[proptest(strategy = "1..=5usize")] usize),
    AddScaledOutput {
        #[proptest(strategy = "1..=5usize")]
        id: usize,
        #[proptest(strategy = "arbitrary_scale()")]
        scale: f64,
        #[proptest(strategy = "proptest::option::of(arbitrary_layout_part().prop_map(Box::new))")]
        layout_config: Option<Box<europa_config::LayoutPart>>,
    },
    RemoveOutput(#[proptest(strategy = "1..=5usize")] usize),
    FocusOutput(#[proptest(strategy = "1..=5usize")] usize),
    UpdateOutputLayoutConfig {
        #[proptest(strategy = "1..=5usize")]
        id: usize,
        #[proptest(strategy = "proptest::option::of(arbitrary_layout_part().prop_map(Box::new))")]
        layout_config: Option<Box<europa_config::LayoutPart>>,
    },
    AddWindow {
        params: TestWindowParams,
    },
    CloseWindow(#[proptest(strategy = "1..=5usize")] usize),
    FullscreenWindow(#[proptest(strategy = "1..=5usize")] usize),
    SetFullscreenWindow {
        #[proptest(strategy = "1..=5usize")]
        window: usize,
        is_fullscreen: bool,
    },
    ToggleWindowedFullscreen(#[proptest(strategy = "1..=5usize")] usize),
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    FocusWindow(#[proptest(strategy = "1..=5usize")] usize),
    MoveWindow {
        #[proptest(strategy = "-20000f64..20000f64")]
        dx: f64,
        #[proptest(strategy = "-20000f64..20000f64")]
        dy: f64,
    },
    SetWindowWidth {
        #[proptest(strategy = "proptest::option::of(1..=5usize)")]
        id: Option<usize>,
        #[proptest(strategy = "arbitrary_size_change()")]
        change: SizeChange,
    },
    SetWindowHeight {
        #[proptest(strategy = "proptest::option::of(1..=5usize)")]
        id: Option<usize>,
        #[proptest(strategy = "arbitrary_size_change()")]
        change: SizeChange,
    },
    MoveWindowToOutput {
        #[proptest(strategy = "proptest::option::of(1..=5usize)")]
        window_id: Option<usize>,
        #[proptest(strategy = "1..=5usize")]
        output_id: usize,
    },
    PanCamera {
        #[proptest(strategy = "1..=5usize")]
        output_id: usize,
        #[proptest(strategy = "-20000f64..20000f64")]
        dx: f64,
        #[proptest(strategy = "-20000f64..20000f64")]
        dy: f64,
    },
    ZoomCamera {
        #[proptest(strategy = "1..=5usize")]
        output_id: usize,
        #[proptest(strategy = "0.1f64..10f64")]
        factor: f64,
    },
    ResetCamera {
        #[proptest(strategy = "1..=5usize")]
        output_id: usize,
    },
    SetParent {
        #[proptest(strategy = "1..=5usize")]
        id: usize,
        #[proptest(strategy = "proptest::option::of(1..=5usize)")]
        new_parent_id: Option<usize>,
    },
    SetForcedSize {
        #[proptest(strategy = "1..=5usize")]
        id: usize,
        #[proptest(strategy = "proptest::option::of(arbitrary_size())")]
        size: Option<Size<i32, Logical>>,
    },
    Communicate(#[proptest(strategy = "1..=5usize")] usize),
    Refresh {
        is_active: bool,
    },
    AdvanceAnimations {
        #[proptest(strategy = "arbitrary_msec_delta()")]
        msec_delta: i32,
    },
    CompleteAnimations,
    ToggleOverview,
    InteractiveResizeBegin {
        #[proptest(strategy = "1..=5usize")]
        window: usize,
        #[proptest(strategy = "arbitrary_resize_edge()")]
        edges: ResizeEdge,
    },
    InteractiveResizeUpdate {
        #[proptest(strategy = "1..=5usize")]
        window: usize,
        #[proptest(strategy = "-20000f64..20000f64")]
        dx: f64,
        #[proptest(strategy = "-20000f64..20000f64")]
        dy: f64,
    },
    InteractiveResizeEnd {
        #[proptest(strategy = "1..=5usize")]
        window: usize,
    },
}

fn add_output(layout: &mut Layout<TestWindow>, id: usize, scale: Option<f64>, layout_config: Option<europa_config::LayoutPart>) {
    let name = format!("output{id}");
    if layout.outputs().any(|o| o.name() == name) {
        return;
    }

    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: Size::from((1280, 720)),
            subpixel: Subpixel::Unknown,
            make: String::new(),
            model: String::new(),
            serial_number: String::new(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: Size::from((1280, 720)),
            refresh: 60000,
        }),
        None,
        scale.map(smithay::output::Scale::Fractional),
        None,
    );
    output.user_data().insert_if_missing(|| OutputName {
        connector: name,
        make: None,
        model: None,
        serial: None,
    });
    layout.add_output(output.clone(), layout_config);
}

impl Op {
    fn apply(self, layout: &mut Layout<TestWindow>) {
        match self {
            Op::AddOutput(id) => add_output(layout, id, None, None),
            Op::AddScaledOutput { id, scale, layout_config } => {
                add_output(layout, id, Some(scale), layout_config.map(|x| *x))
            }
            Op::RemoveOutput(id) => {
                let name = format!("output{id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };

                layout.remove_output(&output);
            }
            Op::FocusOutput(id) => {
                let name = format!("output{id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };

                layout.focus_output(&output);
            }
            Op::UpdateOutputLayoutConfig { id, layout_config } => {
                let name = format!("output{id}");
                let (mut monitors, ocean) = layout.monitors_and_ocean_mut();
                let Some(mon) = monitors.find(|m| m.output_name() == &name) else {
                    return;
                };

                mon.update_layout_config(ocean, layout_config.map(|x| *x));
            }
            Op::AddWindow { mut params } => {
                if layout.has_window(&params.id) {
                    return;
                }
                if let Some(parent_id) = params.parent_id {
                    if parent_id_causes_loop(layout, params.id, parent_id) {
                        params.parent_id = None;
                    }
                }

                let is_floating = params.is_floating;
                let win = TestWindow::new(params);
                layout.add_window(
                    win,
                    AddWindowTarget::Auto,
                    None,
                    None,
                    false,
                    is_floating,
                    ActivateWindow::default(),
                    None,
                );
            }
            Op::CloseWindow(id) => {
                layout.remove_window(&id, Transaction::new());
            }
            Op::FullscreenWindow(id) => {
                if !layout.has_window(&id) {
                    return;
                }
                layout.toggle_fullscreen(&id);
            }
            Op::SetFullscreenWindow { window, is_fullscreen } => {
                if !layout.has_window(&window) {
                    return;
                }
                layout.set_fullscreen(&window, is_fullscreen);
            }
            Op::ToggleWindowedFullscreen(id) => {
                if !layout.has_window(&id) {
                    return;
                }
                layout.toggle_windowed_fullscreen(&id);
            }
            Op::FocusLeft => layout.focus_left(),
            Op::FocusRight => layout.focus_right(),
            Op::FocusUp => layout.focus_up(),
            Op::FocusDown => layout.focus_down(),
            Op::FocusWindow(id) => {
                if layout.has_window(&id) {
                    layout.activate_window(&id);
                }
            }
            Op::MoveWindow { dx, dy } => {
                let Some(id) = layout.focus().map(|win| win.0.id) else {
                    return;
                };
                layout.ocean_mut_free_move_by(&id, Point::from((dx, dy)));
            }
            Op::SetWindowWidth { id, change } => {
                let id = id.or_else(|| layout.focus().map(|win| win.0.id));
                layout.set_window_width(id.as_ref(), change);
            }
            Op::SetWindowHeight { id, change } => {
                let id = id.or_else(|| layout.focus().map(|win| win.0.id));
                layout.set_window_height(id.as_ref(), change);
            }
            Op::MoveWindowToOutput { window_id, output_id } => {
                let name = format!("output{output_id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };
                let window_id = window_id.or_else(|| layout.focus().map(|win| win.0.id));
                layout.move_to_output(window_id.as_ref(), &output, None, ActivateWindow::default());
            }
            Op::PanCamera { output_id, dx, dy } => {
                let name = format!("output{output_id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };
                layout.pan_camera(&output, Point::from((dx, dy)));
            }
            Op::ZoomCamera { output_id, factor } => {
                let name = format!("output{output_id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };
                layout.zoom_camera(&output, factor, None);
            }
            Op::ResetCamera { output_id } => {
                let name = format!("output{output_id}");
                let Some(output) = layout.outputs().find(|o| o.name() == name).cloned() else {
                    return;
                };
                layout.reset_camera(&output);
            }
            Op::SetParent { id, new_parent_id } => {
                for (_, win) in layout.windows() {
                    if win.0.id == id {
                        win.0.parent_id.set(new_parent_id);
                    }
                }
            }
            Op::SetForcedSize { id, size } => {
                for (_, win) in layout.windows() {
                    if win.0.id == id {
                        win.0.forced_size.set(size);
                    }
                }
            }
            Op::Communicate(id) => {
                for (_, win) in layout.windows() {
                    if win.0.id == id {
                        win.communicate();
                    }
                }
            }
            Op::Refresh { is_active } => {
                layout.refresh(is_active);
            }
            Op::AdvanceAnimations { msec_delta } => {
                advance_clock(layout, msec_delta);
            }
            Op::CompleteAnimations => {
                layout.clock.set_complete_instantly(true);
                layout.advance_animations();
                layout.clock.set_complete_instantly(false);
            }
            Op::ToggleOverview => {
                layout.toggle_overview();
            }
            Op::InteractiveResizeBegin { window, edges } => {
                layout.interactive_resize_begin(window, edges);
            }
            Op::InteractiveResizeUpdate { window, dx, dy } => {
                layout.interactive_resize_update(&window, Point::from((dx, dy)));
            }
            Op::InteractiveResizeEnd { window } => {
                layout.interactive_resize_end(&window);
            }
        }
    }
}

#[track_caller]
fn check_ops_on_layout(layout: &mut Layout<TestWindow>, ops: impl IntoIterator<Item = Op>) {
    for op in ops {
        op.apply(layout);
        layout.verify_invariants();
    }
}

#[track_caller]
fn check_ops(ops: impl IntoIterator<Item = Op>) -> Layout<TestWindow> {
    let mut layout = Layout::default();
    check_ops_on_layout(&mut layout, ops);
    layout
}

#[track_caller]
fn check_ops_with_options(
    options: Options,
    ops: impl IntoIterator<Item = Op>,
) -> Layout<TestWindow> {
    let mut layout = Layout::with_options(Clock::with_time(Duration::ZERO), options);
    check_ops_on_layout(&mut layout, ops);
    layout
}

fn advance_clock(layout: &mut Layout<TestWindow>, msec_delta: i32) {
    let mut now = layout.clock.now_unadjusted();
    if msec_delta >= 0 {
        now = now.saturating_add(Duration::from_millis(msec_delta as u64));
    } else {
        now = now.saturating_sub(Duration::from_millis(-msec_delta as u64));
    }
    layout.clock.set_unadjusted(now);
    layout.advance_animations();
}

fn parent_id_causes_loop(layout: &Layout<TestWindow>, id: usize, mut parent_id: usize) -> bool {
    if parent_id == id {
        return true;
    }

    'outer: loop {
        for (_, win) in layout.windows() {
            if win.0.id == parent_id {
                match win.0.parent_id.get() {
                    Some(new_parent_id) => {
                        if new_parent_id == id {
                            // Found a loop.
                            return true;
                        }

                        parent_id = new_parent_id;
                        continue 'outer;
                    }
                    // Reached window with no parent.
                    None => return false,
                }
            }
        }

        // Parent is not in the layout.
        return false;
    }
}

#[test]
fn open_window_lands_free_on_ocean() {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
        [Op::AddOutput(1), Op::AddWindow { params: TestWindowParams::new(1) }],
    );

    assert!(layout.ocean().free().has_window(&1));
    assert_eq!(layout.focus().map(|win| win.0.id), Some(1));
    layout.verify_invariants();
}

#[test]
fn focus_moves_spatially() {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
        [
            Op::AddOutput(1),
            Op::AddWindow { params: TestWindowParams::new(1) },
            Op::AddWindow { params: TestWindowParams::new(2) },
        ],
    );

    layout.focus_left();
    layout.verify_invariants();
    layout.focus_right();
    layout.verify_invariants();
}

/// Popups on free windows get a sane target rect instead of panicking (the window belongs to no
/// workspace since the free-canvas cutover).
#[test]
fn popup_target_rect_works_for_free_windows() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);

    let window_size = layout.ocean().free().tile(&1).unwrap().window_size();
    let target = layout.popup_target_rect(&1);

    assert_eq!(target.size.w, window_size.w);
    // Covers the whole view height of the monitor showing the window.
    let view = layout
        .monitor_for_output(layout.outputs().next().unwrap())
        .unwrap()
        .view_size();
    assert_eq!(target.size.h, view.h);

    // The rect is window-local: the window's own origin must be inside it, so popups anchored to
    // the window are not pushed away.
    assert!(target.contains(Point::from((0., 0.))), "{target:?}");
    layout.verify_invariants();
}

/// Client coordinates stay unscaled at any camera zoom.
#[test]
fn pointer_focus_location_keeps_client_coordinates_unzoomed() {
    let mut layout = check_ops([Op::AddOutput(1)]);
    let output = layout.outputs().find(|o| o.name() == "output1").unwrap().clone();

    let content_origin = Point::from((100., 50.));
    let cursor = Point::from((300., 250.));

    // At zoom 1 the seat location is the content origin itself.
    let loc = layout
        .monitor_for_output(&output)
        .unwrap()
        .pointer_focus_location(cursor, content_origin);
    assert_eq!(loc, content_origin);

    // Zoomed in 2x the client must still see the unscaled position within the window, even
    // though the cursor moved 200 output pixels away from the window.
    assert!(layout.zoom_camera(&output, 2., None));
    let loc = layout
        .monitor_for_output(&output)
        .unwrap()
        .pointer_focus_location(cursor, content_origin);
    assert_eq!(cursor - loc, Point::from((100., 100.)));
}

/// Zooming with an anchor (the cursor) keeps the ocean point under the anchor fixed.
#[test]
fn zoom_camera_keeps_the_anchor_point_fixed() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);

    let output = layout.outputs().find(|o| o.name() == "output1").unwrap().clone();
    let anchor = Point::from((300., 400.));

    let before = layout.output_to_ocean(&output, anchor);
    assert!(layout.zoom_camera(&output, 2., Some(anchor)));
    let after = layout.output_to_ocean(&output, anchor);

    assert_eq!(layout.monitor_for_output(&output).unwrap().camera.zoom, 2.);
    assert!(
        (before.x - after.x).abs() < 0.001 && (before.y - after.y).abs() < 0.001,
        "anchor ocean point moved: {before:?} -> {after:?}"
    );

    // Without an anchor, the view center stays put instead.
    let center = layout
        .monitor_for_output(&output)
        .unwrap()
        .view_size()
        .to_point()
        .downscale(2.);
    let before = layout.output_to_ocean(&output, center);
    assert!(layout.zoom_camera(&output, 0.5, None));
    let after = layout.output_to_ocean(&output, center);
    assert!((before.x - after.x).abs() < 0.001 && (before.y - after.y).abs() < 0.001);
}

#[test]
fn zoom_steps_keep_a_constant_ratio() {
    let mut layout = check_ops([Op::AddOutput(1)]);
    let output = layout.outputs().find(|o| o.name() == "output1").unwrap().clone();

    let zoom = |layout: &Layout<TestWindow>| {
        layout
            .monitor_for_output(&output)
            .unwrap()
            .camera
            .zoom
    };

    // From 1.0: each step in multiplies by 1.25, each step out divides by it.
    assert!(layout.step_zoom_camera(&output, 0.25, 1, None));
    assert!((zoom(&layout) - 1.25).abs() < 1e-9);
    assert!(layout.step_zoom_camera(&output, 0.25, 1, None));
    assert!((zoom(&layout) - 1.5625).abs() < 1e-9);
    assert!(layout.step_zoom_camera(&output, 0.25, -1, None));
    assert!((zoom(&layout) - 1.25).abs() < 1e-9);

    // The same ratio at a low zoom: no step is ever faster or slower than another.
    assert!(layout.zoom_camera(&output, 0.4, None));
    let before = zoom(&layout);
    assert!((before - 0.5).abs() < 1e-9);
    assert!(layout.step_zoom_camera(&output, 0.25, -1, None));
    assert!((zoom(&layout) / before - 0.8).abs() < 1e-9);
    assert!(layout.step_zoom_camera(&output, 0.25, 1, None));
    assert!((zoom(&layout) - before).abs() < 1e-9);

    // Steps stop cleanly at the limits instead of reporting a change.
    assert!(layout.zoom_camera(&output, crate::layout::ocean::MIN_ZOOM / zoom(&layout), None));
    assert!(!layout.step_zoom_camera(&output, 0.25, -1, None));
    layout.verify_invariants();
}
/// Center of a free window at its resting position (move animations ignored).
fn free_window_center(layout: &Layout<TestWindow>, id: usize) -> Point<f64, Logical> {
    let pos = layout.ocean().free().position(&id).unwrap();
    let size = layout.ocean().free().tile(&id).unwrap().tile_size();
    pos + size.to_point().downscale(2.)
}

#[test]
fn follow_snap_centers_the_focused_window_and_pan_breaks_it() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);
    let output = layout.outputs().next().unwrap().clone();

    // Put the window off the initial view, so snapping has real work to do.
    layout.ocean_mut_free_move_by(&1, Point::from((900., 400.)));
    let center = free_window_center(&layout, 1);

    assert!(layout.toggle_follow_window(&output));
    assert_eq!(layout.follow_target(&output), Some(&1));

    // The window center lands on the view center, at the camera's current zoom.
    let mon = layout.monitor_for_output(&output).unwrap();
    let view_center = mon.view_size().to_point().downscale(2.);
    let on_output = mon.ocean_to_output(layout.ocean(), center);
    assert!(
        (on_output.x - view_center.x).abs() < 0.001 && (on_output.y - view_center.y).abs() < 0.001,
        "window center {on_output:?} is not the view center {view_center:?}"
    );

    // Following keeps the camera snapped while the window moves.
    layout.ocean_mut_free_move_by(&1, Point::from((-500., 250.)));
    let center = free_window_center(&layout, 1);
    assert_eq!(layout.update_follow(), vec![output.clone()]);
    let on_output = layout
        .monitor_for_output(&output)
        .unwrap()
        .ocean_to_output(layout.ocean(), center);
    assert!((on_output.x - view_center.x).abs() < 0.001);
    assert!((on_output.y - view_center.y).abs() < 0.001);

    // Panning takes the camera back and drops the snap.
    assert!(layout.pan_camera(&output, Point::from((120., 0.))));
    assert_eq!(layout.follow_target(&output), None);
    assert!(layout.update_follow().is_empty());

    // The zoom is locked while snapped: a zoom event is what breaks the lock.
    assert!(layout.toggle_follow_window(&output));
    assert_eq!(layout.follow_target(&output), Some(&1));
    assert!(layout.zoom_camera(&output, 2., Some(Point::from((100., 100.)))));
    assert_eq!(layout.follow_target(&output), None);
    assert_eq!(layout.camera_zoom(&output), Some(2.));

    // Arming the snap resets the zoom to 1, like the middle-click reset does.
    assert!(layout.toggle_follow_window(&output));
    assert_eq!(layout.camera_zoom(&output), Some(1.));

    // The toggle is a toggle: pressing it again stops following.
    assert!(layout.toggle_follow_window(&output));
    assert_eq!(layout.follow_target(&output), None);
    layout.verify_invariants();
}

#[test]
fn free_window_resize_uses_nearest_corner_and_snaps() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);
    let output = layout.outputs().next().unwrap().clone();

    // Anchor the window at a known ocean position, then probe its top-left band.
    let pos = layout.ocean().free().position(&1).unwrap();
    layout.ocean_mut_free_move_by(&1, Point::from((100., 100.)) - pos);
    let rect = layout.ocean().free().render_rectangle(&1).unwrap();
    let tile_size = layout.ocean().free().tile(&1).unwrap().tile_size();

    let probe = rect.loc + Point::from((4., 4.));
    let mon = layout.monitor_for_output(&output).unwrap();
    let output_pos = mon.ocean_to_output(layout.ocean(), probe);
    let edges = layout.resize_edges_under(&output, output_pos).unwrap();
    assert!(edges.contains(ResizeEdge::TOP | ResizeEdge::LEFT), "{edges:?}");

    // A point near the bottom-right corner selects exactly that corner.
    let probe = rect.loc + tile_size.to_point() - Point::from((4., 4.));
    let output_pos = mon.ocean_to_output(layout.ocean(), probe);
    let edges = layout.resize_edges_under(&output, output_pos).unwrap();
    assert_eq!(edges, ResizeEdge::BOTTOM | ResizeEdge::RIGHT);

    // The middle of the window still resizes from the nearest corner: a Mod+right-click there
    // must never fall through to the client.
    let middle = rect.loc + tile_size.to_point().downscale(2.);
    let output_pos = mon.ocean_to_output(layout.ocean(), middle);
    let edges = layout.resize_edges_under(&output, output_pos).unwrap();
    assert!(!edges.is_empty(), "middle resize press was not assigned a corner");

    // The double-click gestures still use single-axis side bands.
    let side = rect.loc + Point::from((4., tile_size.h / 2.));
    let output_pos = mon.ocean_to_output(layout.ocean(), side);
    let gesture = layout
        .resize_gesture_edges_under(&output, output_pos)
        .unwrap();
    assert_eq!(gesture, ResizeEdge::LEFT);
    let output_pos = mon.ocean_to_output(layout.ocean(), middle);
    let gesture = layout
        .resize_gesture_edges_under(&output, output_pos)
        .unwrap();
    assert!(gesture.is_empty());

    // A resize from the top-left corner grows by the drag delta and moves that corner while
    // keeping the opposite corner fixed.
    assert!(layout.interactive_resize_begin(1, ResizeEdge::TOP | ResizeEdge::LEFT));
    assert!(layout.interactive_resize_update(&1, Point::from((-60., -40.))));
    layout.interactive_resize_end(&1);
    let requested = layout
        .ocean()
        .free()
        .tile(&1)
        .unwrap()
        .window()
        .requested_size()
        .unwrap();
    assert_eq!(requested, Size::from((160, 240)), "drag did not grow the window");
    assert_eq!(layout.ocean().free().position(&1), Some(Point::from((40., 60.))));

    // The right/bottom active corner snaps to another window's left edge.
    let mut other = TestWindowParams::new(2);
    other.bbox = Rectangle::from_size(Size::from((100, 200)));
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
        Op::AddWindow { params: other },
    ]);
    let first = layout.ocean().free().position(&1).unwrap();
    layout.ocean_mut_free_move_by(&1, Point::from((100., 100.)) - first);
    let second = layout.ocean().free().position(&2).unwrap();
    layout.ocean_mut_free_move_by(&2, Point::from((300., 500.)) - second);
    assert!(layout.interactive_resize_begin(1, ResizeEdge::BOTTOM | ResizeEdge::RIGHT));
    assert!(layout.interactive_resize_update(&1, Point::from((99., 0.))));
    assert_eq!(layout.free_snap_guides().unwrap().x, Some(300.));
    layout.interactive_resize_end(&1);
    assert_eq!(
        layout.ocean().free().position(&1),
        Some(Point::from((100., 100.)))
    );
    assert_eq!(
        layout
            .ocean()
            .free()
            .tile(&1)
            .unwrap()
            .window()
            .requested_size(),
        Some(Size::from((200, 200)))
    );
    layout.verify_invariants();
}

#[test]
fn closing_a_free_window_mid_resize_frees_later_resizes() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
        Op::AddWindow {
            params: TestWindowParams::new(2),
        },
    ]);

    // Start resizing window 1, then close it before the resize ends — what happens when an app
    // exits or a dialog dismisses itself mid-drag.
    assert!(layout.interactive_resize_begin(1, ResizeEdge::BOTTOM | ResizeEdge::RIGHT));
    layout.remove_window(&1, Transaction::new());

    // The free space must not stay wedged: another window can still begin a resize. Before the
    // fix this returned false forever, because the interactive resize was never cleared.
    assert!(
        layout.interactive_resize_begin(2, ResizeEdge::BOTTOM | ResizeEdge::RIGHT),
        "the free space stayed wedged in a resize after the resized window closed"
    );
    layout.interactive_resize_end(&2);
    layout.verify_invariants();
}

#[test]
fn middle_click_reset_centers_the_clicked_ocean_point() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);
    let output = layout.outputs().next().unwrap().clone();

    // Zoom and pan away, so the reset has a transform to undo.
    assert!(layout.zoom_camera(&output, 2., None));
    assert!(layout.pan_camera(&output, Point::from((300., 120.))));

    let cursor = Point::from((200., 150.));
    let ocean_point = layout.output_to_ocean(&output, cursor);
    assert!(layout.reset_camera_at_cursor(&output, cursor));

    let mon = layout.monitor_for_output(&output).unwrap();
    assert_eq!(mon.camera.zoom, 1.);
    let center = mon.view_size().to_point().downscale(2.);
    let after = mon.ocean_to_output(layout.ocean(), ocean_point);
    assert!(
        (after.x - center.x).abs() < 0.001 && (after.y - center.y).abs() < 0.001,
        "clicked ocean point landed at {after:?}, not the view center {center:?}"
    );
    layout.verify_invariants();
}

/// Two cameras on the shared ocean with one window, for the per-camera lock tests.
fn two_cameras_one_window() -> (Layout<TestWindow>, Output, Output) {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
        [
            Op::AddOutput(1),
            Op::AddOutput(2),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
        ],
    );

    let out1 = layout.outputs().find(|o| o.name() == "output1").cloned().unwrap();
    let out2 = layout.outputs().find(|o| o.name() == "output2").cloned().unwrap();
    (layout, out1, out2)
}

/// Whether the camera of `output` has the window's resting center in the middle of its view.
fn camera_is_centered_on(layout: &Layout<TestWindow>, output: &Output, id: usize) -> bool {
    let mon = layout.monitor_for_output(output).unwrap();
    let view_center = mon.view_size().to_point().downscale(2.);
    let on_output = mon.ocean_to_output(layout.ocean(), free_window_center(layout, id));
    (on_output.x - view_center.x).abs() < 0.001 && (on_output.y - view_center.y).abs() < 0.001
}

#[test]
fn locked_window_fits_the_padding_then_the_bar_then_the_screen() {
    use super::monitor::fit_in_nested;

    // Down a 1080 screen with a 50 px bar on top, and 8 px of padding under the bar.
    let down = |len: f64| fit_in_nested([(58., 1022.), (50., 1030.), (0., 1080.)], len);

    // Fits the padded area: centered in it.
    assert_eq!(down(300.), 58. + (1022. - 300.) / 2.);
    assert_eq!(down(1022.), 58.);
    // Too tall for the padding: it eats into the padding, and stays clear of the bar.
    assert_eq!(down(1026.), 54.);
    assert_eq!(down(1030.), 50.);
    // Too tall for what the bar leaves: it grows behind the bar, not off the bottom.
    assert_eq!(down(1050.), 30.);
    assert_eq!(down(1080.), 0.);
    // Taller than the screen: centered on the screen.
    assert_eq!(down(1300.), -110.);

    // Across a 1920 screen with 32 px of padding on both sides: centered all the way.
    let across = |len: f64| fit_in_nested([(32., 1856.), (0., 1920.), (0., 1920.)], len);
    for len in [400., 1856., 1900., 1920., 2200.] {
        assert_eq!(across(len), (1920. - len) / 2.);
    }
}

#[test]
fn locked_camera_centers_its_window_inside_the_layout_padding() {
    // 100 px of strut on top of the default gaps: the padded area sits lower than the view.
    let mut options = Options::default();
    options.layout.struts.top = europa_config::FloatOrInt(100.);
    let gaps = options.layout.gaps;

    let mut layout = check_ops_with_options(
        options,
        [
            Op::AddOutput(1),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
        ],
    );
    let output = layout.outputs().next().cloned().unwrap();
    assert!(layout.toggle_follow_window(&output));

    let mon = layout.monitor_for_output(&output).unwrap();
    let view = mon.view_size();
    let center = mon.ocean_to_output(layout.ocean(), free_window_center(&layout, 1));
    assert_eq!(center.x, view.w / 2.);
    assert_eq!(center.y, (100. + gaps + view.h - gaps) / 2.);
    layout.verify_invariants();
}

/// Two windows far apart on one output, the first focused, and the output. Keyboard focus moves
/// center the camera (`center-focused-column "always"`).
fn two_windows_far_apart() -> (Layout<TestWindow>, Output) {
    two_windows_far_apart_with(europa_config::CenterFocusedColumn::Always)
}

fn two_windows_far_apart_with(
    center: europa_config::CenterFocusedColumn,
) -> (Layout<TestWindow>, Output) {
    let mut options = Options::default();
    options.layout.center_focused_column = center;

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
    let output = layout.outputs().next().cloned().unwrap();

    layout.ocean_mut_free_move_by(&2, Point::from((3000., 200.)));
    layout.activate_window(&1);
    (layout, output)
}

#[test]
fn keyboard_navigation_centers_the_camera_on_the_new_window() {
    let (mut layout, output) = two_windows_far_apart();
    let before = layout.monitor_for_output(&output).unwrap().camera.pan;

    assert!(layout.focus_spatial(Direction::Right));
    assert_eq!(layout.focus().map(|win| *win.id()), Some(2));
    assert!(camera_is_centered_on(&layout, &output, 2));
    assert_ne!(layout.monitor_for_output(&output).unwrap().camera.pan, before);

    // And back.
    assert!(layout.focus_spatial(Direction::Left));
    assert!(camera_is_centered_on(&layout, &output, 1));
    layout.verify_invariants();
}

#[test]
fn keyboard_navigation_keeps_the_zoom_and_still_centers() {
    let (mut layout, output) = two_windows_far_apart();
    assert!(layout.zoom_camera(&output, 0.5, None));

    assert!(layout.focus_spatial(Direction::Right));
    assert_eq!(layout.monitor_for_output(&output).unwrap().camera.zoom, 0.5);
    assert!(camera_is_centered_on(&layout, &output, 2));
}

#[test]
fn keyboard_navigation_breaks_the_lock() {
    let (mut layout, output) = two_windows_far_apart();
    assert!(layout.toggle_follow_window(&output));
    assert_eq!(layout.follow_target(&output), Some(&1));

    // Nothing that way: nothing happens, and the lock holds.
    assert!(!layout.focus_spatial(Direction::Left));
    assert_eq!(layout.follow_target(&output), Some(&1));

    // Moving on releases it, and the camera goes with the focus instead of being pulled back.
    assert!(layout.focus_spatial(Direction::Right));
    assert_eq!(layout.follow_target(&output), None);
    assert!(layout.update_follow().is_empty());
    assert!(camera_is_centered_on(&layout, &output, 2));
    layout.verify_invariants();
}

/// Where a window sits on the output: its top-left corner and its size there.
fn window_on_output(
    layout: &Layout<TestWindow>,
    output: &Output,
    id: usize,
) -> Rectangle<f64, Logical> {
    let mon = layout.monitor_for_output(output).unwrap();
    let free = layout.ocean().free();
    let pos = free.position(&id).unwrap();
    let size = free.tile(&id).unwrap().tile_size();
    mon.free_window_output_geo(layout.ocean(), pos, size)
}

#[test]
fn keyboard_navigation_can_just_bring_the_window_into_view() {
    use europa_config::CenterFocusedColumn;

    let (mut layout, output) = two_windows_far_apart_with(CenterFocusedColumn::Never);
    let mon = layout.monitor_for_output(&output).unwrap();
    let padded = mon.padded_working_area();
    let first = window_on_output(&layout, &output, 1);

    // Off to the right: the camera moves just far enough to have it inside the padding, against
    // the edge it came in from, and not centered.
    assert!(layout.focus_spatial(Direction::Right));
    let second = window_on_output(&layout, &output, 2);
    assert!((second.loc.x + second.size.w - (padded.loc.x + padded.size.w)).abs() < 0.001);
    assert!(padded.contains_rect(second));
    assert!(!camera_is_centered_on(&layout, &output, 2));

    // Going back does the same from the other side.
    assert!(layout.focus_spatial(Direction::Left));
    let back = window_on_output(&layout, &output, 1);
    assert!((back.loc.x - padded.loc.x).abs() < 0.001);
    assert_ne!(back, first);

    // A window that is in view already does not move the camera at all.
    let pan = layout.monitor_for_output(&output).unwrap().camera.pan;
    layout.ocean_mut_free_move_by(&2, Point::from((-2600., 0.)));
    assert!(layout.focus_spatial(Direction::Right));
    assert_eq!(layout.focus().map(|win| *win.id()), Some(2));
    assert_eq!(layout.monitor_for_output(&output).unwrap().camera.pan, pan);
    layout.verify_invariants();
}

#[test]
fn keyboard_navigation_on_overflow_centers_only_what_is_out_of_view() {
    use europa_config::CenterFocusedColumn;

    let (mut layout, output) = two_windows_far_apart_with(CenterFocusedColumn::OnOverflow);

    // Out of view: centered.
    assert!(layout.focus_spatial(Direction::Right));
    assert!(camera_is_centered_on(&layout, &output, 2));

    // In view: left alone.
    layout.ocean_mut_free_move_by(&1, Point::from((2700., 0.)));
    let pan = layout.monitor_for_output(&output).unwrap().camera.pan;
    assert!(layout.focus_spatial(Direction::Left));
    assert_eq!(layout.focus().map(|win| *win.id()), Some(1));
    assert_eq!(layout.monitor_for_output(&output).unwrap().camera.pan, pan);
}

#[test]
fn bringing_into_view_fits_the_padding_then_the_bar_then_the_screen() {
    use super::monitor::reveal_in_nested;

    // Down a 1080 screen with a 50 px bar on top, and 8 px of padding under the bar.
    let spans = [(58., 1022.), (50., 1030.), (0., 1080.)];
    let down = |len: f64, pos: f64| reveal_in_nested(spans, len, pos);

    // Inside already: stays.
    assert_eq!(down(300., 400.), 400.);
    // Above or below: comes just inside the padding.
    assert_eq!(down(300., -700.), 58.);
    assert_eq!(down(300., 2000.), 1080. - 300.);
    // Too tall for the padding: just clear of the bar.
    assert_eq!(down(1026., -700.), 50.);
    // Too tall for what the bar leaves: inside the screen, behind the bar.
    assert_eq!(down(1050., -700.), 0.);
    assert_eq!(down(1050., 2000.), 30.);
    // Taller than the screen: it covers the screen, and moves no more than it has to.
    assert_eq!(down(1300., 500.), 0.);
    assert_eq!(down(1300., -900.), -220.);
    assert_eq!(down(1300., -100.), -100.);
}

#[test]
fn follow_stays_with_the_camera_it_was_armed_on() {
    let (mut layout, out1, out2) = two_cameras_one_window();

    // The pointer-selected camera follows even when the window moves through another camera's
    // visible region: monitors do not own windows in the shared ocean.
    assert!(layout.pan_camera(&out1, Point::from((2400., 0.))));
    layout.ocean_mut_free_move_by(&1, Point::from((2500., 100.)));
    assert!(layout.toggle_follow_window(&out1));
    assert_eq!(layout.follow_target(&out1), Some(&1));
    assert_eq!(layout.follow_target(&out2), None);

    let before = layout.monitor_for_output(&out1).unwrap().camera.pan;
    layout.ocean_mut_free_move_by(&1, Point::from((-2400., 0.)));
    assert_eq!(layout.update_follow(), vec![out1.clone()]);
    assert_eq!(layout.follow_target(&out1), Some(&1));
    assert_ne!(layout.monitor_for_output(&out1).unwrap().camera.pan, before);
    assert_eq!(layout.monitor_for_output(&out2).unwrap().camera.pan, Point::from((0., 0.)));
    layout.verify_invariants();
}

#[test]
fn camera_gestures_on_another_monitor_keep_the_lock() {
    let (mut layout, out1, out2) = two_cameras_one_window();

    assert!(layout.toggle_follow_window(&out1));
    assert!(camera_is_centered_on(&layout, &out1, 1));

    // Every camera gesture there is, all on the other monitor.
    assert!(layout.pan_camera(&out2, Point::from((300., -120.))));
    assert!(layout.zoom_camera(&out2, 2., Some(Point::from((100., 100.)))));
    assert!(layout.step_zoom_camera(&out2, 0.25, -1, None));
    assert!(layout.reset_camera_at_cursor(&out2, Point::from((40., 40.))));
    assert!(layout.reset_camera(&out2));
    assert_eq!(layout.follow_target(&out1), Some(&1));

    // The locked camera still follows the window afterwards.
    layout.ocean_mut_free_move_by(&1, Point::from((700., 300.)));
    assert_eq!(layout.update_follow(), vec![out1.clone()]);
    assert!(camera_is_centered_on(&layout, &out1, 1));

    // Only a gesture on the locked monitor itself releases it.
    assert!(layout.pan_camera(&out1, Point::from((10., 0.))));
    assert_eq!(layout.follow_target(&out1), None);
    layout.verify_invariants();
}

#[test]
fn each_camera_holds_its_own_lock() {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
        [
            Op::AddOutput(1),
            Op::AddOutput(2),
            Op::AddWindow {
                params: TestWindowParams::new(1),
            },
            Op::AddWindow {
                params: TestWindowParams::new(2),
            },
        ],
    );
    let out1 = layout.outputs().find(|o| o.name() == "output1").cloned().unwrap();
    let out2 = layout.outputs().find(|o| o.name() == "output2").cloned().unwrap();
    layout.ocean_mut_free_move_by(&2, Point::from((3000., 900.)));

    // Locking a second camera does not take the lock from the first.
    layout.activate_window(&1);
    assert!(layout.toggle_follow_window(&out1));
    layout.activate_window(&2);
    assert!(layout.toggle_follow_window(&out2));
    assert_eq!(layout.follow_target(&out1), Some(&1));
    assert_eq!(layout.follow_target(&out2), Some(&2));
    assert!(camera_is_centered_on(&layout, &out1, 1));
    assert!(camera_is_centered_on(&layout, &out2, 2));

    // The toggle releases the camera it is pressed on, whatever has the focus by then (window 2
    // here, not the window this camera follows), and leaves the other camera locked.
    assert!(layout.toggle_follow_window(&out1));
    assert_eq!(layout.follow_target(&out1), None);
    assert_eq!(layout.follow_target(&out2), Some(&2));

    // Two cameras can follow the same window.
    assert!(layout.toggle_follow_window(&out1));
    assert_eq!(layout.follow_target(&out1), Some(&2));
    layout.ocean_mut_free_move_by(&2, Point::from((-450., 75.)));
    assert_eq!(layout.update_follow().len(), 2);
    assert!(camera_is_centered_on(&layout, &out1, 2));
    assert!(camera_is_centered_on(&layout, &out2, 2));
    layout.verify_invariants();
}

#[test]
fn dragging_the_followed_window_on_another_monitor_keeps_the_lock() {
    let (mut layout, out1, out2) = two_cameras_one_window();
    assert!(layout.toggle_follow_window(&out1));

    // Grab the window through the other camera and drag it into that camera's right edge, far
    // enough for the edge-pan to kick in.
    let grab = layout
        .monitor_for_output(&out2)
        .unwrap()
        .ocean_to_output(layout.ocean(), free_window_center(&layout, 1));
    assert!(layout.interactive_move_begin(1, &out2, grab));

    let view = layout.monitor_for_output(&out2).unwrap().view_size();
    let out2_pan = layout.monitor_for_output(&out2).unwrap().camera.pan;
    for step in 1..=20 {
        let x = grab.x + (view.w - 1. - grab.x) * f64::from(step) / 20.;
        assert!(layout.interactive_move_update(
            &1,
            Point::from((30., 0.)),
            out2.clone(),
            Point::from((x, grab.y)),
        ));

        // The locked camera follows the window live while another camera drags it.
        layout.update_follow();
        assert_eq!(layout.follow_target(&out1), Some(&1));
        assert!(camera_is_centered_on(&layout, &out1, 1));
    }

    // The dragging camera is not locked, so it edge-panned as usual.
    assert_ne!(layout.monitor_for_output(&out2).unwrap().camera.pan, out2_pan);

    layout.interactive_move_end(&1);
    layout.update_follow();
    assert_eq!(layout.follow_target(&out1), Some(&1));
    assert!(camera_is_centered_on(&layout, &out1, 1));
    layout.verify_invariants();
}

#[test]
fn locked_camera_follows_its_window_through_a_drag_on_its_own_monitor() {
    let (mut layout, out1, _out2) = two_cameras_one_window();
    assert!(layout.toggle_follow_window(&out1));

    let grab = layout
        .monitor_for_output(&out1)
        .unwrap()
        .ocean_to_output(layout.ocean(), free_window_center(&layout, 1));
    assert!(layout.interactive_move_begin(1, &out1, grab));

    // Drag right and down in steps, re-centering after each one like a refresh does. The window
    // moves over the ocean by exactly the distance the pointer went on screen (no runaway from
    // the camera moving under the pointer), and the camera is on it after every step.
    let start = layout.ocean().free().position(&1).unwrap();
    for step in 1..=10 {
        let moved = Point::from((40. * f64::from(step), 25. * f64::from(step)));
        assert!(layout.interactive_move_update(
            &1,
            Point::from((40., 25.)),
            out1.clone(),
            grab + moved,
        ));
        assert_eq!(layout.update_follow(), vec![out1.clone()]);
        assert_eq!(layout.follow_target(&out1), Some(&1));
        assert!(camera_is_centered_on(&layout, &out1, 1));

        let pos = layout.ocean().free().position(&1).unwrap();
        assert!(
            (pos.x - start.x - moved.x).abs() < 0.001 && (pos.y - start.y - moved.y).abs() < 0.001,
            "window moved {:?}, pointer moved {moved:?}",
            pos - start
        );
    }

    layout.interactive_move_end(&1);
    assert!(layout.update_follow().is_empty());
    assert_eq!(layout.follow_target(&out1), Some(&1));
    assert!(camera_is_centered_on(&layout, &out1, 1));
    layout.verify_invariants();
}

#[test]
fn dragging_another_window_into_a_locked_camera_edge_keeps_the_lock() {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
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
    let output = layout.outputs().next().unwrap().clone();
    layout.activate_window(&1);
    assert!(layout.toggle_follow_window(&output));
    let pan = layout.monitor_for_output(&output).unwrap().camera.pan;

    // Window 2 pushed into the right edge would edge-pan an unlocked camera. This one is locked
    // onto window 1 and stays there.
    let mon = layout.monitor_for_output(&output).unwrap();
    let view = mon.view_size();
    let grab = mon.ocean_to_output(layout.ocean(), free_window_center(&layout, 2));
    assert!(layout.interactive_move_begin(2, &output, grab));
    for _ in 0..5 {
        assert!(layout.interactive_move_update(
            &2,
            Point::from((30., 0.)),
            output.clone(),
            Point::from((view.w - 1., grab.y)),
        ));
        assert!(layout.update_follow().is_empty());
    }
    layout.interactive_move_end(&2);

    assert_eq!(layout.follow_target(&output), Some(&1));
    assert_eq!(layout.monitor_for_output(&output).unwrap().camera.pan, pan);
    assert!(camera_is_centered_on(&layout, &output, 1));
    layout.verify_invariants();
}

#[test]
fn closing_the_followed_window_releases_every_camera() {
    let (mut layout, out1, out2) = two_cameras_one_window();
    assert!(layout.toggle_follow_window(&out1));
    assert!(layout.toggle_follow_window(&out2));

    layout.remove_window(&1, Transaction::new());
    assert_eq!(layout.follow_target(&out1), None);
    assert_eq!(layout.follow_target(&out2), None);
    layout.verify_invariants();
}

#[test]
fn followed_fullscreen_window_covers_the_top_layer() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);
    let output = layout.outputs().next().unwrap().clone();

    // Not following: windows stay under the bar, as before.
    assert!(!layout.render_above_top_layer(&output));

    assert!(layout.toggle_follow_window(&output));
    // A snapped but windowed window does not cover the bar.
    assert!(!layout.render_above_top_layer(&output));

    layout.set_fullscreen(&1, true);
    assert!(layout.render_above_top_layer(&output));

    // Fullscreen covers the followed camera's view, centered on the window.
    layout.update_follow();
    let mon = layout.monitor_for_output(&output).unwrap();
    let view = mon.ocean_view_rect(layout.ocean());
    let rect = layout.ocean().free().render_rectangle(&1).unwrap();
    let center = rect.loc + rect.size.to_point().downscale(2.);
    assert!((center.x - view.loc.x - view.size.w / 2.).abs() < 0.001);

    // Panning breaks the snap and gives the bar its place back.
    assert!(layout.pan_camera(&output, Point::from((-200., 0.))));
    assert!(!layout.render_above_top_layer(&output));

    // So does the toggle, and leaving fullscreen while still locked.
    assert!(layout.toggle_follow_window(&output));
    assert!(layout.render_above_top_layer(&output));
    assert!(layout.toggle_follow_window(&output));
    assert!(!layout.render_above_top_layer(&output));

    assert!(layout.toggle_follow_window(&output));
    layout.set_fullscreen(&1, false);
    assert!(!layout.render_above_top_layer(&output));
    assert_eq!(layout.follow_target(&output), Some(&1));
    layout.verify_invariants();
}

#[test]
fn only_the_locked_camera_hides_the_top_layer() {
    let (mut layout, out1, out2) = two_cameras_one_window();

    // Fullscreen lands on the camera locked onto the window, not on the active one.
    assert!(layout.pan_camera(&out1, Point::from((5000., 0.))));
    layout.ocean_mut_free_move_by(&1, Point::from((5200., 300.)));
    assert!(layout.toggle_follow_window(&out1));
    layout.focus_output(&out2);
    layout.set_fullscreen(&1, true);

    let origin = layout.monitor_for_output(&out1).unwrap().ocean_view_rect(layout.ocean()).loc;
    assert_eq!(layout.ocean().free().position(&1), Some(origin));

    assert!(layout.render_above_top_layer(&out1));
    assert!(!layout.render_above_top_layer(&out2));

    // Nothing done on the other monitor brings the bar back on the locked one.
    assert!(layout.pan_camera(&out2, Point::from((-640., 200.))));
    assert!(layout.zoom_camera(&out2, 0.5, None));
    assert!(layout.reset_camera(&out2));
    layout.update_follow();
    assert!(layout.render_above_top_layer(&out1));

    // The overview shows the bar whatever is locked.
    layout.toggle_overview();
    assert!(!layout.render_above_top_layer(&out1));
    layout.toggle_overview();
    assert!(layout.render_above_top_layer(&out1));

    // Releasing the lock on that monitor does.
    assert!(layout.zoom_camera(&out1, 2., None));
    assert!(!layout.render_above_top_layer(&out1));
    layout.verify_invariants();
}

#[test]
fn cameras_pan_and_zoom_independently() {
    let mut layout = Layout::default();
    check_ops_on_layout(
        &mut layout,
        [
            Op::AddOutput(1),
            Op::AddOutput(2),
            Op::AddWindow { params: TestWindowParams::new(1) },
        ],
    );

    let out1 = layout.outputs().find(|o| o.name() == "output1").cloned().unwrap();
    let out2 = layout.outputs().find(|o| o.name() == "output2").cloned().unwrap();
    assert!(layout.pan_camera(&out1, Point::from((240., -80.))));
    assert!(layout.zoom_camera(&out2, 2., None));

    // Both cameras still see the same free ocean, through different transforms.
    let view1 = layout.monitor_for_output(&out1).unwrap().ocean_view_rect(layout.ocean());
    let view2 = layout.monitor_for_output(&out2).unwrap().ocean_view_rect(layout.ocean());
    assert_ne!(view1, view2);
    assert!(layout.ocean().free().has_window(&1));
    layout.verify_invariants();
}

#[test]
fn toggle_window_free_keeps_window_in_place() {
    let ops = [
        Op::AddOutput(1),
        Op::AddWindow { params: TestWindowParams::new(1) },
    ];
    let mut layout = check_ops(ops);

    let before = layout.ocean().free().position(&1).unwrap();
    assert!(layout.toggle_window_free(None), "focused window must free");
    let after = layout.ocean().free().position(&1).unwrap();
    assert_eq!(before, after);
    layout.verify_invariants();
}

/// Cast boxes move and resize about their viewport, clamped to the minimum side.
#[test]
fn cast_box_moves_and_resizes() {
    let rect = Rectangle::new(Point::from((100., 200.)), Size::from((400., 300.)));

    let moved = CastBox::moved_rect(rect, Point::from((50., -25.)));
    assert_eq!(
        moved,
        Rectangle::new(Point::from((150., 175.)), Size::from((400., 300.)))
    );

    let resized = CastBox::resized_rect(rect, Point::from((100., -500.)));
    assert_eq!(resized.loc, rect.loc);
    assert_eq!(
        resized.size,
        Size::from((500., CastBox::MIN_SIDE)),
        "resizing keeps the top-left and clamps the small side"
    );
}

/// Cast boxes are grabbed by the title, the outline and the arrow, at any camera zoom; their
/// interior is pass-through ocean.
#[test]
fn cast_box_hits_follow_the_camera() {
    let mut layout = check_ops([
        Op::AddOutput(1),
        Op::AddWindow {
            params: TestWindowParams::new(1),
        },
    ]);
    let output = layout.outputs().find(|o| o.name() == "output1").unwrap().clone();

    layout.ocean_mut().upsert_cast(
        7,
        "screencast 1".to_owned(),
        Rectangle::new(Point::from((100., 100.)), Size::from((300., 200.))),
    );

    for zoom in [1., 2., 0.5] {
        layout.reset_camera(&output);
        assert!(layout.zoom_camera(&output, zoom, None));

        let mon = layout.monitor_for_output(&output).unwrap();
        let rect = mon.cast_box_output_rect(layout.ocean(), layout.ocean().cast(7).unwrap());
        assert_eq!(rect.size, Size::from((300. * zoom, 200. * zoom)));

        let title_pt = Point::from((
            rect.loc.x + rect.size.w / 2.,
            rect.loc.y - crate::layout::monitor::CAST_TITLE_HEIGHT / 2.,
        ));
        assert_eq!(
            mon.cast_box_under(layout.ocean(), title_pt),
            Some(CastBoxHit::Title(7)),
            "zoom {zoom}"
        );

        let arrow_pt = Point::from((
            rect.loc.x + rect.size.w - 2.,
            rect.loc.y + rect.size.h - 2.,
        ));
        assert_eq!(
            mon.cast_box_under(layout.ocean(), arrow_pt),
            Some(CastBoxHit::Resize(7)),
            "zoom {zoom}"
        );

        let outline_pt = Point::from((rect.loc.x + rect.size.w / 2., rect.loc.y));
        assert_eq!(
            mon.cast_box_under(layout.ocean(), outline_pt),
            Some(CastBoxHit::Outline(7)),
            "zoom {zoom}"
        );

        let inside_pt = Point::from((
            rect.loc.x + rect.size.w / 2.,
            rect.loc.y + rect.size.h / 2.,
        ));
        assert_eq!(
            mon.cast_box_under(layout.ocean(), inside_pt),
            None,
            "zoom {zoom}: the interior is pass-through ocean"
        );
    }
}
