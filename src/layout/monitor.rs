use std::cmp::min;
use std::iter::zip;
use std::rc::Rc;
use std::time::Duration;

use europa_config::{CornerRadius, LayoutPart};
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Size};

use super::insert_hint_element::{InsertHintElement, InsertHintRenderElement};
use super::free::FreeSpace;
use crate::layout::FreeSnap;
use super::ocean::{Camera, Island, IslandId, IslandPlacement, Ocean};
use super::scrolling::{Column, ColumnWidth};
use super::tile::{Tile, TileRenderElement};
use super::workspace::{
    compute_working_area, OutputId, Workspace, WorkspaceAddWindowTarget, WorkspaceId,
    WorkspaceRenderElement,
};
use super::{compute_overview_zoom, ActivateWindow, HitType, LayoutElement, Options};
use crate::animation::{Animation, Clock};
use crate::input::swipe_tracker::SwipeTracker;
use crate::layout::RenderLayer;
use crate::europa_render_elements;
use crate::render_helpers::renderer::EuropaRenderer;
use crate::render_helpers::shadow::ShadowRenderElement;
use crate::render_helpers::solid_color::SolidColorRenderElement;
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;
use crate::rubber_band::RubberBand;
use crate::utils::transaction::Transaction;
use crate::utils::{
    output_size, round_logical_in_physical, round_logical_in_physical_max1, ResizeEdge,
};

/// Amount of touchpad movement to scroll the height of one workspace.
const WORKSPACE_GESTURE_MOVEMENT: f64 = 300.;

const WORKSPACE_GESTURE_RUBBER_BAND: RubberBand = RubberBand {
    stiffness: 0.5,
    limit: 0.05,
};

/// Amount of DnD edge scrolling to scroll the height of one workspace.
///
/// This constant is tied to the default dnd-edge-workspace-switch max-speed setting.
const WORKSPACE_DND_EDGE_SCROLL_MOVEMENT: f64 = 1500.;

#[derive(Debug)]
pub struct Monitor<W: LayoutElement> {
    /// Phantom data for the window type (windows live in the ocean, not the monitor).
    _phantom: std::marker::PhantomData<W>,
    /// Output for this monitor.
    pub(super) output: Output,
    /// Cached name of the output.
    output_name: String,
    /// Latest known scale for this output.
    scale: smithay::output::Scale,
    /// Latest known size for this output.
    view_size: Size<f64, Logical>,
    /// Latest known working area for this output.
    ///
    /// Not rounded to physical pixels.
    // FIXME: since this is used for things like DnD scrolling edges in the overview, ideally this
    // should only consider overlay and top layer-shell surfaces. However, Smithay doesn't easily
    // let you do this at the moment.
    working_area: Rectangle<f64, Logical>,
    /// Camera viewing the ocean through this output.
    pub camera: Camera,
    /// Ocean-absolute x of this monitor's island column.
    ///
    /// Island stacks sit side by side in monitor order; [`Layout::refresh_monitor_columns`]
    /// keeps this up to date. Own-stack geometry cancels it out, foreign islands and free
    /// windows do not, so it is the anchor that makes ocean coordinates real per camera.
    ///
    /// [`Layout::refresh_monitor_columns`]: super::Layout::refresh_monitor_columns
    pub(super) column_x: f64,
    // Must always contain at least one.
    pub(super) island_ids: Vec<IslandId>,
    /// Index of the currently active workspace.
    pub(super) active_workspace_idx: usize,
    /// ID of the previously active workspace.
    pub(super) previous_workspace_id: Option<WorkspaceId>,
    /// In-progress switch between workspaces.
    pub(super) workspace_switch: Option<WorkspaceSwitch>,
    /// Indication where an interactively-moved window is about to be placed.
    pub(super) insert_hint: Option<InsertHint>,
    /// Insert hint element for rendering.
    insert_hint_element: InsertHintElement,
    /// Location to render the insert hint element.
    insert_hint_render_loc: Option<InsertHintRenderLoc>,
    /// Whether the overview is open.
    pub(super) overview_open: bool,
    /// Progress of the overview zoom animation, 1 is fully in overview.
    overview_progress: Option<OverviewProgress>,
    /// Clock for driving animations.
    pub(super) clock: Clock,
    /// Configurable properties of the layout as received from the parent layout.
    pub(super) base_options: Rc<Options>,
    /// Configurable properties of the layout.
    pub(super) options: Rc<Options>,
    /// Layout config overrides for this monitor.
    layout_config: Option<europa_config::LayoutPart>,
}

#[derive(Debug)]
pub enum WorkspaceSwitch {
    Animation(Animation),
    Gesture(WorkspaceSwitchGesture),
}

#[derive(Debug)]
pub struct WorkspaceSwitchGesture {
    /// Index of the workspace where the gesture was started.
    center_idx: usize,
    /// Fractional workspace index where the gesture was started.
    ///
    /// Can differ from center_idx when starting a gesture in the middle between workspaces, for
    /// example by "catching" an animation.
    start_idx: f64,
    /// Current, fractional workspace index.
    pub(super) current_idx: f64,
    /// Animation for the extra offset to the current position.
    ///
    /// For example, if there's a workspace switch during a DnD scroll.
    animation: Option<Animation>,
    tracker: SwipeTracker,
    /// Whether the gesture is controlled by the touchpad.
    is_touchpad: bool,
    /// Whether the gesture is clamped to +-1 workspace around the center.
    is_clamped: bool,

    // If this gesture is for drag-and-drop scrolling, this is the last event's unadjusted
    // timestamp.
    dnd_last_event_time: Option<Duration>,
    // Time when the drag-and-drop scroll delta became non-zero, used for debouncing.
    //
    // If `None` then the scroll delta is currently zero.
    dnd_nonzero_start_time: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertPosition {
    NewColumn(usize),
    InColumn(usize, usize),
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertWorkspace {
    Existing(WorkspaceId),
    NewAt(usize),
}

#[derive(Debug)]
pub(super) struct InsertHint {
    pub workspace: InsertWorkspace,
    pub position: InsertPosition,
    pub corner_radius: CornerRadius,
}

#[derive(Debug, Clone, Copy)]
struct InsertHintRenderLoc {
    workspace: InsertWorkspace,
    location: Point<f64, Logical>,
}

#[derive(Debug)]
pub(super) enum OverviewProgress {
    Animation(Animation),
    Value(f64),
}

/// Where to put a newly added window.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum MonitorAddWindowTarget<'a, W: LayoutElement> {
    /// No particular preference.
    #[default]
    Auto,
    /// On this workspace.
    Workspace {
        /// Id of the target workspace.
        id: WorkspaceId,
        /// Override where the window will open as a new column.
        column_idx: Option<usize>,
    },
    /// Next to this existing window.
    NextTo(&'a W::Id),
}

impl<'a, W: LayoutElement> Copy for MonitorAddWindowTarget<'a, W> {}

impl<'a, W: LayoutElement> Clone for MonitorAddWindowTarget<'a, W> {
    fn clone(&self) -> Self {
        *self
    }
}

europa_render_elements! {
    MonitorInnerRenderElement<R> => {
        Workspace = CropRenderElement<WorkspaceRenderElement<R>>,
        FreeWindow = CropRenderElement<TileRenderElement<R>>,
        InsertHint = CropRenderElement<InsertHintRenderElement>,
        UncroppedInsertHint = InsertHintRenderElement,
        Shadow = ShadowRenderElement,
        SolidColor = SolidColorRenderElement,
    }
}

pub type MonitorRenderElement<R> =
    RelocateRenderElement<RescaleRenderElement<MonitorInnerRenderElement<R>>>;

impl WorkspaceSwitch {
    pub fn current_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.value(),
            WorkspaceSwitch::Gesture(gesture) => {
                gesture.current_idx + gesture.animation.as_ref().map_or(0., |anim| anim.value())
            }
        }
    }

    pub fn target_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.to(),
            WorkspaceSwitch::Gesture(gesture) => gesture.current_idx,
        }
    }

    pub fn offset(&mut self, delta: isize) {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.offset(delta as f64),
            WorkspaceSwitch::Gesture(gesture) => {
                if delta >= 0 {
                    gesture.center_idx += delta as usize;
                } else {
                    gesture.center_idx -= (-delta) as usize;
                }
                gesture.start_idx += delta as f64;
                gesture.current_idx += delta as f64;
            }
        }
    }

    fn is_animation_ongoing(&self) -> bool {
        match self {
            WorkspaceSwitch::Animation(_) => true,
            WorkspaceSwitch::Gesture(gesture) => gesture.animation.is_some(),
        }
    }
}

impl WorkspaceSwitchGesture {
    fn min_max(&self, workspace_count: usize) -> (f64, f64) {
        if self.is_clamped {
            let min = self.center_idx.saturating_sub(1) as f64;
            let max = (self.center_idx + 1).min(workspace_count - 1) as f64;
            (min, max)
        } else {
            (0., (workspace_count - 1) as f64)
        }
    }

    fn animate_from(&mut self, from: f64, clock: Clock, config: europa_config::Animation) {
        let current = self.animation.as_ref().map_or(0., Animation::value);
        self.animation = Some(Animation::new(clock, from + current, 0., 0., config));
    }
}

impl InsertWorkspace {
    fn existing_id(self) -> Option<WorkspaceId> {
        match self {
            InsertWorkspace::Existing(id) => Some(id),
            InsertWorkspace::NewAt(_) => None,
        }
    }
}

impl OverviewProgress {
    pub fn value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.value(),
            OverviewProgress::Value(v) => *v,
        }
    }

    pub fn clamped_value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.clamped_value(),
            OverviewProgress::Value(v) => *v,
        }
    }
}

impl From<&super::OverviewProgress> for OverviewProgress {
    fn from(value: &super::OverviewProgress) -> Self {
        match value {
            super::OverviewProgress::Animation(anim) => Self::Animation(anim.clone()),
            super::OverviewProgress::Gesture(gesture) => Self::Value(gesture.value),
            super::OverviewProgress::Open => Self::Value(1.),
        }
    }
}

impl<W: LayoutElement> Monitor<W> {
    pub fn new(
        output: Output,
        ocean: &mut Ocean<W>,
        mut island_ids: Vec<IslandId>,
        ws_id_to_activate: Option<WorkspaceId>,
        clock: Clock,
        base_options: Rc<Options>,
        layout_config: Option<LayoutPart>,
    ) -> Self {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(layout_config.as_ref()));

        let scale = output.current_scale();
        let view_size = output_size(&output);
        let working_area = compute_working_area(&output);

        // Prepare the islands: set output, empty first, empty last.
        let mut active_workspace_idx = 0;

        for (idx, &id) in island_ids.iter().enumerate() {
            let ws = ocean
                .workspace_mut(id)
                .expect("island for monitor stack missing from ocean");
            assert!(ws.has_windows_or_name());

            ws.set_output(Some(output.clone()));
            ws.update_config(options.clone());

            if ws_id_to_activate.is_some_and(|id2| id == id2) {
                active_workspace_idx = idx;
            }
        }

        if options.layout.empty_workspace_above_first && !island_ids.is_empty() {
            let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
            island_ids.insert(0, ocean.insert(Island::new(ws)));
            active_workspace_idx += 1;
        }

        let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
        island_ids.push(ocean.insert(Island::new(ws)));

        Self {
            _phantom: std::marker::PhantomData,
            output_name: output.name(),
            output,
            scale,
            view_size,
            working_area,
            camera: Default::default(),
            column_x: 0.,
            island_ids,
            active_workspace_idx,
            previous_workspace_id: None,
            insert_hint: None,
            insert_hint_element: InsertHintElement::new(options.layout.insert_hint),
            insert_hint_render_loc: None,
            overview_open: false,
            overview_progress: None,
            workspace_switch: None,
            clock,
            base_options,
            options,
            layout_config,
        }
    }

    pub fn into_island_ids(mut self, ocean: &mut Ocean<W>) -> Vec<IslandId> {
        self.island_ids.retain(|&id| {
            let keep = ocean
                .workspace(id)
                .is_some_and(|ws| ws.has_windows_or_name());
            if !keep {
                ocean.remove(id);
            }
            keep
        });

        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.set_output(None);
            }
        }

        self.island_ids
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn output_name(&self) -> &String {
        &self.output_name
    }

    pub fn active_workspace_idx(&self) -> usize {
        self.active_workspace_idx
    }

    pub fn active_workspace_ref<'a>(&self, ocean: &'a Ocean<W>) -> &'a Workspace<W> {
        ocean
            .workspace(self.island_ids[self.active_workspace_idx])
            .expect("active island missing from ocean")
    }

    pub fn find_named_workspace<'a>(
        &self,
        ocean: &'a Ocean<W>,
        workspace_name: &str,
    ) -> Option<&'a Workspace<W>> {
        self.island_ids.iter().find_map(|&id| {
            let ws = ocean.workspace(id)?;
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
                .then_some(ws)
        })
    }

    pub fn find_named_workspace_index(&self, ocean: &Ocean<W>, workspace_name: &str) -> Option<usize> {
        self.island_ids.iter().position(|&id| {
            ocean
                .workspace(id)
                .and_then(|ws| ws.name.as_ref())
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
        })
    }

    pub fn active_workspace<'a>(&self, ocean: &'a mut Ocean<W>) -> &'a mut Workspace<W> {
        let id = self.island_ids[self.active_workspace_idx];
        ocean
            .workspace_mut(id)
            .expect("active island missing from ocean")
    }

    pub fn idx_of_ws(&self, id: WorkspaceId) -> Option<usize> {
        self.island_ids.iter().position(|&id2| id2 == id)
    }

    pub fn has_ws(&self, id: WorkspaceId) -> bool {
        self.idx_of_ws(id).is_some()
    }

    pub fn windows<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
    ) -> impl Iterator<Item = &'a W> + use<'a, W> {
        self.island_ids
            .iter()
            .filter_map(|&id| ocean.workspace(id))
            .flat_map(|ws| ws.windows())
    }

    pub fn has_window(&self, ocean: &Ocean<W>, window: &W::Id) -> bool {
        self.windows(ocean).any(|win| win.id() == window)
    }

    pub fn add_workspace_at(&mut self, ocean: &mut Ocean<W>, idx: usize) {
        let ws = Workspace::new(
            self.output.clone(),
            self.clock.clone(),
            self.options.clone(),
        );
        let id = ocean.insert(Island::new(ws));

        self.island_ids.insert(idx, id);
        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if let Some(switch) = &mut self.workspace_switch {
            if idx as f64 <= switch.target_idx() {
                switch.offset(1);
            }
        }
    }

    pub fn add_workspace_top(&mut self, ocean: &mut Ocean<W>) {
        self.add_workspace_at(ocean, 0);
    }

    pub fn add_workspace_bottom(&mut self, ocean: &mut Ocean<W>) {
        self.add_workspace_at(ocean, self.island_ids.len());
    }

    pub fn activate_workspace(&mut self, idx: usize) {
        self.activate_workspace_with_anim_config(idx, None);
    }

    pub fn activate_workspace_with_anim_config(
        &mut self,
        idx: usize,
        config: Option<europa_config::Animation>,
    ) {
        // FIXME: also compute and use current velocity.
        let current_idx = self.workspace_render_idx();

        if self.active_workspace_idx != idx {
            self.previous_workspace_id = Some(self.island_ids[self.active_workspace_idx]);

            // Switching islands brings the camera back home, like niri's per-workspace
            // view offset. (Free camera movement across islands is P2b+.)
            self.camera.pan = Point::from((0., 0.));
        }

        let prev_active_idx = self.active_workspace_idx;
        self.active_workspace_idx = idx;

        let config = config.unwrap_or(self.options.animations.workspace_switch.0);

        match &mut self.workspace_switch {
            // During a DnD scroll, we want to visually animate even if idx matches the active idx.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                gesture.center_idx = idx;

                // Adjust start_idx to make current_idx point at idx.
                let current_pos = gesture.current_idx - gesture.start_idx;
                gesture.start_idx = idx as f64 - current_pos;
                let prev_current_idx = gesture.current_idx;
                gesture.current_idx = idx as f64;

                let current_idx_delta = gesture.current_idx - prev_current_idx;
                gesture.animate_from(-current_idx_delta, self.clock.clone(), config);
            }
            _ => {
                // Don't animate if nothing changed.
                if prev_active_idx == idx {
                    return;
                }

                self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
                    self.clock.clone(),
                    current_idx,
                    idx as f64,
                    0.,
                    config,
                )));
            }
        }
    }

    pub(super) fn resolve_add_window_target<'a>(
        &mut self,
        ocean: &Ocean<W>,
        target: MonitorAddWindowTarget<'a, W>,
    ) -> (usize, WorkspaceAddWindowTarget<'a, W>) {
        match target {
            MonitorAddWindowTarget::Auto => {
                (self.active_workspace_idx, WorkspaceAddWindowTarget::Auto)
            }
            MonitorAddWindowTarget::Workspace { id, column_idx } => {
                let idx = self.idx_of_ws(id).unwrap();
                let target = if let Some(column_idx) = column_idx {
                    WorkspaceAddWindowTarget::NewColumnAt(column_idx)
                } else {
                    WorkspaceAddWindowTarget::Auto
                };
                (idx, target)
            }
            MonitorAddWindowTarget::NextTo(win_id) => {
                let idx = self
                    .island_ids
                    .iter()
                    .position(|&id| {
                        ocean
                            .workspace(id)
                            .expect("island missing from ocean")
                            .has_window(win_id)
                    })
                    .unwrap();
                (idx, WorkspaceAddWindowTarget::NextTo(win_id))
            }
        }
    }

    pub fn add_window(
        &mut self,
        ocean: &mut Ocean<W>,
        window: W,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
    ) {
        // Currently, everything a workspace sets on a Tile is the same across all workspaces of a
        // monitor. So we can use any workspace, not necessarily the exact target workspace.
        let tile = ocean
            .workspace(self.island_ids[0])
            .expect("island missing from ocean")
            .make_tile(window);

        self.add_tile(
            ocean,
            tile,
            target,
            activate,
            true,
            width,
            is_full_width,
            is_floating,
            None,
        );
    }

    pub fn add_column(
        &mut self,
        ocean: &mut Ocean<W>,
        mut workspace_idx: usize,
        column: Column<W>,
        activate: bool,
        anim: Option<europa_config::Animation>,
    ) {
        let workspace = ocean
            .workspace_mut(self.island_ids[workspace_idx])
            .expect("island missing from ocean");

        workspace.add_column(column, activate, anim);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        if workspace_idx == self.island_ids.len() - 1 {
            self.add_workspace_bottom(ocean);
        }
        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top(ocean);
            workspace_idx += 1;
        }

        if activate {
            self.activate_workspace(workspace_idx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_tile(
        &mut self,
        ocean: &mut Ocean<W>,
        tile: Tile<W>,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
        anim: Option<europa_config::Animation>,
    ) {
        let (mut workspace_idx, target) = self.resolve_add_window_target(ocean, target);

        let workspace = ocean
            .workspace_mut(self.island_ids[workspace_idx])
            .expect("island missing from ocean");

        workspace.add_tile(
            tile,
            target,
            activate,
            width,
            is_full_width,
            is_floating,
            anim,
        );

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        if workspace_idx == self.island_ids.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom(ocean);
        }

        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top(ocean);
            workspace_idx += 1;
        }

        if allow_to_activate_workspace && activate.map_smart(|| false) {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn add_tile_to_column(
        &mut self,
        ocean: &mut Ocean<W>,
        workspace_idx: usize,
        column_idx: usize,
        tile_idx: Option<usize>,
        tile: Tile<W>,
        activate: bool,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
    ) {
        let workspace = ocean
            .workspace_mut(self.island_ids[workspace_idx])
            .expect("island missing from ocean");

        workspace.add_tile_to_column(column_idx, tile_idx, tile, activate);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        // Since we're adding window to an existing column, the workspace isn't empty, and
        // therefore cannot be the last one, so we never need to insert a new empty workspace.

        if allow_to_activate_workspace && activate {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn clean_up_workspaces(&mut self, ocean: &mut Ocean<W>) {
        assert!(self.workspace_switch.is_none());

        let range_start = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        for idx in (range_start..self.island_ids.len() - 1).rev() {
            if self.active_workspace_idx == idx {
                continue;
            }

            if !ocean
                .workspace(self.island_ids[idx])
                .expect("island missing from ocean")
                .has_windows_or_name()
            {
                let id = self.island_ids.remove(idx);
                ocean.remove(id);
                if self.active_workspace_idx > idx {
                    self.active_workspace_idx -= 1;
                }
            }
        }

        // Special case handling when empty_workspace_above_first is set and all workspaces
        // are empty.
        if self.options.layout.empty_workspace_above_first && self.island_ids.len() == 2 {
            assert!(!ocean
                .workspace(self.island_ids[0])
                .expect("island missing from ocean")
                .has_windows_or_name());
            assert!(!ocean
                .workspace(self.island_ids[1])
                .expect("island missing from ocean")
                .has_windows_or_name());
            let id = self.island_ids.remove(1);
            ocean.remove(id);
            self.active_workspace_idx = 0;
        }
    }

    pub fn unname_workspace(&mut self, ocean: &mut Ocean<W>, id: WorkspaceId) -> bool {
        let Some(idx) = self.idx_of_ws(id) else {
            return false;
        };
        let ws = ocean
            .workspace_mut(self.island_ids[idx])
            .expect("island missing from ocean");

        ws.unname();

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces(ocean);
        }

        true
    }

    pub fn remove_workspace_by_idx(
        &mut self,
        ocean: &mut Ocean<W>,
        mut idx: usize,
    ) -> Workspace<W> {
        if idx == self.island_ids.len() - 1 {
            self.add_workspace_bottom(ocean);
        }
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            self.add_workspace_top(ocean);
            idx += 1;
        }

        let id = self.island_ids.remove(idx);
        let mut ws = ocean
            .remove(id)
            .expect("island missing from ocean")
            .workspace;
        ws.set_output(None);

        // For monitor current workspace removal, we focus previous rather than next (<= rather
        // than <). This is different from columns and tiles, but it lets move-workspace-to-monitor
        // back and forth to preserve position.
        if idx <= self.active_workspace_idx && self.active_workspace_idx > 0 {
            self.active_workspace_idx -= 1;
        }

        self.workspace_switch = None;
        self.clean_up_workspaces(ocean);

        ws
    }

    pub fn insert_workspace(
        &mut self,
        ocean: &mut Ocean<W>,
        mut ws: Workspace<W>,
        mut idx: usize,
        activate: bool,
    ) {
        ws.set_output(Some(self.output.clone()));
        ws.update_config(self.options.clone());

        // Don't insert past the last empty workspace.
        if idx == self.island_ids.len() {
            idx -= 1;
        }
        if idx == 0 && self.options.layout.empty_workspace_above_first {
            // Insert a new empty workspace on top to prepare for insertion of new workspace.
            self.add_workspace_top(ocean);
            idx += 1;
        }

        self.island_ids.insert(idx, ocean.insert(Island::new(ws)));

        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if activate {
            self.workspace_switch = None;
            self.activate_workspace(idx);
        }

        self.workspace_switch = None;
        self.clean_up_workspaces(ocean);
    }

    pub fn append_island_ids(&mut self, ocean: &mut Ocean<W>, island_ids: Vec<IslandId>) {
        if island_ids.is_empty() {
            return;
        }

        for &id in &island_ids {
            let ws = ocean
                .workspace_mut(id)
                .expect("island missing from ocean");
            ws.set_output(Some(self.output.clone()));
            ws.update_config(self.options.clone());
        }

        let empty_was_focused = self.active_workspace_idx == self.island_ids.len() - 1;

        // Push the islands from the removed monitor in the end, right before the
        // last, empty, island.
        let empty = self.island_ids.remove(self.island_ids.len() - 1);
        self.island_ids.extend(island_ids);
        self.island_ids.push(empty);

        // If empty_workspace_above_first is set and the first workspace is now no longer empty,
        // add a new empty workspace on top.
        if self.options.layout.empty_workspace_above_first
            && ocean
                .workspace(self.island_ids[0])
                .expect("island missing from ocean")
                .has_windows_or_name()
        {
            self.add_workspace_top(ocean);
        }

        // If the empty workspace was focused on the primary monitor, keep it focused.
        if empty_was_focused {
            self.active_workspace_idx = self.island_ids.len() - 1;
        }

        // FIXME: if we're adding workspaces to currently invisible positions
        // (outside the workspace switch), we don't need to cancel it.
        self.workspace_switch = None;
        self.clean_up_workspaces(ocean);
    }

    pub fn move_down_or_to_workspace_down(&mut self, ocean: &mut Ocean<W>) {
        if !self.active_workspace(ocean).move_down() {
            self.move_to_workspace_down(ocean, ActivateWindow::Smart);
        }
    }

    pub fn move_up_or_to_workspace_up(&mut self, ocean: &mut Ocean<W>) {
        if !self.active_workspace(ocean).move_up() {
            self.move_to_workspace_up(ocean, ActivateWindow::Smart);
        }
    }

    pub fn focus_window_or_workspace_down(&mut self, ocean: &mut Ocean<W>) {
        if !self.active_workspace(ocean).focus_down() {
            self.switch_workspace_down();
        }
    }

    pub fn focus_window_or_workspace_up(&mut self, ocean: &mut Ocean<W>) {
        if !self.active_workspace(ocean).focus_up() {
            self.switch_workspace_up();
        }
    }

    pub fn move_to_workspace_up(&mut self, ocean: &mut Ocean<W>, activate: ActivateWindow) {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_to_workspace(ocean, None, new_idx, activate);
    }

    pub fn move_to_workspace_down(&mut self, ocean: &mut Ocean<W>, activate: ActivateWindow) {
        let new_idx = min(self.active_workspace_idx + 1, self.island_ids.len() - 1);
        self.move_to_workspace(ocean, None, new_idx, activate);
    }

    pub fn move_to_workspace(
        &mut self,
        ocean: &mut Ocean<W>,
        window: Option<&W::Id>,
        idx: usize,
        activate: ActivateWindow,
    ) {
        let source_workspace_idx = if let Some(window) = window {
            self.island_ids
                .iter()
                .position(|&id| {
                    ocean
                        .workspace(id)
                        .is_some_and(|ws| ws.has_window(window))
                })
                .unwrap()
        } else {
            self.active_workspace_idx
        };
        let source_id = self.island_ids[source_workspace_idx];

        let new_idx = min(idx, self.island_ids.len() - 1);
        if new_idx == source_workspace_idx {
            return;
        }
        let new_id = self.island_ids[new_idx];

        let activate = activate.map_smart(|| {
            window.is_none_or(|win| self.active_window(ocean).map(|win| win.id()) == Some(win))
        });

        let workspace = ocean
            .workspace_mut(self.island_ids[source_workspace_idx])
            .expect("island missing from ocean");
        let Some(window) = window.or_else(|| workspace.active_window().map(|win| win.id())) else {
            return;
        };
        let window = window.clone();

        let mut old_render_pos = workspace
            .tiles_with_render_positions()
            .find_map(|(tile, offset, _visible)| (tile.window().id() == &window).then_some(offset))
            .unwrap();

        let transaction = Transaction::new();
        let removed = workspace.remove_tile(&window, transaction);

        // If the view is following the tile, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        self.add_tile(
            ocean,
            removed.tile,
            MonitorAddWindowTarget::Workspace {
                id: new_id,
                column_idx: None,
            },
            if activate {
                ActivateWindow::Yes
            } else {
                ActivateWindow::No
            },
            true,
            removed.width,
            removed.is_full_width,
            removed.is_floating,
            Some(config),
        );

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces(ocean);
        }

        let new_idx = self.idx_of_ws(new_id).unwrap();

        // Animate vertical movement between workspaces.
        //
        // Recompute the source idx in case some workspace was removed during clean-up. If the
        // source workspace itself was removed, don't bother animating this since the removal is
        // instant anyway.
        if let Some(source_workspace_idx) = self.idx_of_ws(source_id) {
            old_render_pos.y +=
                self.workspace_size_with_gap(1.).h * (source_workspace_idx as f64 - new_idx as f64);
        }

        let (tile, new_render_pos) = ocean
            .workspace_mut(self.island_ids[new_idx])
            .expect("island missing from ocean")
            .tiles_with_render_positions_mut(false)
            .find(|(tile, _)| tile.window().id() == &window)
            .unwrap();
        tile.animate_move_from_with_config(old_render_pos - new_render_pos, config);
        tile.set_anim_y_between_workspaces();
    }

    pub fn move_column_to_workspace_up(&mut self, ocean: &mut Ocean<W>, activate: bool) {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_column_to_workspace(ocean, new_idx, activate);
    }

    pub fn move_column_to_workspace_down(&mut self, ocean: &mut Ocean<W>, activate: bool) {
        let new_idx = min(self.active_workspace_idx + 1, self.island_ids.len() - 1);
        self.move_column_to_workspace(ocean, new_idx, activate);
    }

    pub fn move_column_to_workspace(&mut self, ocean: &mut Ocean<W>, idx: usize, activate: bool) {
        let source_workspace_idx = self.active_workspace_idx;

        let new_idx = min(idx, self.island_ids.len() - 1);
        if new_idx == source_workspace_idx {
            return;
        }

        let workspace = ocean
            .workspace_mut(self.island_ids[source_workspace_idx])
            .expect("island missing from ocean");
        if workspace.floating_is_active() {
            let activate = if activate {
                ActivateWindow::Smart
            } else {
                ActivateWindow::No
            };
            self.move_to_workspace(ocean, None, idx, activate);
            return;
        }

        let Some(id) = workspace.scrolling().active_column().map(Column::id) else {
            return;
        };
        let mut old_render_pos = workspace
            .scrolling()
            .columns_with_render_positions()
            .find_map(|(col, pos)| (col.id() == id).then_some(pos))
            .unwrap();

        let column = workspace.remove_active_column().unwrap();

        // Animate vertical movement between workspaces.
        old_render_pos.y +=
            self.workspace_size_with_gap(1.).h * (source_workspace_idx as f64 - new_idx as f64);

        // If the view is following the column, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        let new_id = self.island_ids[new_idx];
        self.add_column(ocean, new_idx, column, activate, Some(config));

        let new_idx = self.idx_of_ws(new_id).unwrap();
        let (column, new_render_pos) = ocean
            .workspace_mut(self.island_ids[new_idx])
            .expect("island missing from ocean")
            .scrolling_mut()
            .columns_with_render_positions_mut()
            .find(|(col, _pos)| col.id() == id)
            .unwrap();
        column.animate_move_from_with_config(old_render_pos - new_render_pos, config);
        column.set_anim_y_between_workspaces();
    }

    pub fn switch_workspace_up(&mut self) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the prev apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.ceil() - 1.;
                new.clamp(0., (self.island_ids.len() - 1) as f64) as usize
            }
            _ => self.active_workspace_idx.saturating_sub(1),
        };

        self.activate_workspace(new_idx);
    }

    pub fn switch_workspace_down(&mut self) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the next apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.floor() + 1.;
                new.clamp(0., (self.island_ids.len() - 1) as f64) as usize
            }
            _ => min(self.active_workspace_idx + 1, self.island_ids.len() - 1),
        };

        self.activate_workspace(new_idx);
    }

    fn previous_workspace_idx(&self) -> Option<usize> {
        let id = self.previous_workspace_id?;
        self.idx_of_ws(id)
    }

    pub fn switch_workspace(&mut self, idx: usize) {
        self.activate_workspace(min(idx, self.island_ids.len() - 1));
    }

    pub fn switch_workspace_auto_back_and_forth(&mut self, idx: usize) {
        let idx = min(idx, self.island_ids.len() - 1);

        if idx == self.active_workspace_idx {
            if let Some(prev_idx) = self.previous_workspace_idx() {
                self.switch_workspace(prev_idx);
            }
        } else {
            self.switch_workspace(idx);
        }
    }

    pub fn switch_workspace_previous(&mut self) {
        if let Some(idx) = self.previous_workspace_idx() {
            self.switch_workspace(idx);
        }
    }

    pub fn active_window<'a>(&self, ocean: &'a Ocean<W>) -> Option<&'a W> {
        self.active_workspace_ref(ocean).active_window()
    }

    pub fn advance_animations(&mut self, ocean: &mut Ocean<W>) {
        match &mut self.workspace_switch {
            Some(WorkspaceSwitch::Animation(anim)) => {
                if anim.is_done() {
                    self.workspace_switch = None;
                    self.clean_up_workspaces(ocean);
                }
            }
            Some(WorkspaceSwitch::Gesture(gesture)) => {
                // Make sure the last event time doesn't go too much out of date (for
                // monitors not under cursor), causing sudden jumps.
                //
                // This happens after any dnd_scroll_gesture_scroll() calls (in
                // Layout::advance_animations()), so it doesn't mess up the time delta there.
                if let Some(last_time) = &mut gesture.dnd_last_event_time {
                    let now = self.clock.now_unadjusted();
                    if *last_time != now {
                        *last_time = now;

                        // If last_time was already == now, then dnd_scroll_gesture_scroll() must've
                        // updated the gesture already. Therefore, when this code runs, the pointer
                        // must be outside the DnD scrolling zone.
                        gesture.dnd_nonzero_start_time = None;
                    }
                }

                if let Some(anim) = &mut gesture.animation {
                    if anim.is_done() {
                        gesture.animation = None;
                    }
                }
            }
            None => (),
        }

        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.advance_animations();
            }
        }
    }

    pub(super) fn are_animations_ongoing(&self, ocean: &Ocean<W>) -> bool {
        self.workspace_switch
            .as_ref()
            .is_some_and(|s| s.is_animation_ongoing())
            || self.island_ids.iter().any(|&id| {
                ocean
                    .workspace(id)
                    .expect("island missing from ocean")
                    .are_animations_ongoing()
            })
    }

    pub fn are_transitions_ongoing(&self, ocean: &Ocean<W>) -> bool {
        self.workspace_switch.is_some()
            || self.island_ids.iter().any(|&id| {
                ocean
                    .workspace(id)
                    .expect("island missing from ocean")
                    .are_transitions_ongoing()
            })
    }

    pub fn update_render_elements(&mut self, ocean: &mut Ocean<W>, is_active: bool) {
        let mut insert_hint_ws_geo = None;
        let insert_hint_ws_id = self
            .insert_hint
            .as_ref()
            .and_then(|hint| hint.workspace.existing_id());

        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.update_render_elements(is_active, RenderLayer::MovingBetweenWorkspaces);
            }
        }

        for (id, geo) in self.workspace_geos_with_ids(true) {
            let ws = ocean
                .workspace_mut(id)
                .expect("island missing from ocean");
            ws.update_render_elements(is_active, RenderLayer::Normal);

            if Some(ws.id()) == insert_hint_ws_id {
                insert_hint_ws_geo = Some(geo);
            }
        }

        self.insert_hint_render_loc = None;
        if let Some(hint) = &self.insert_hint {
            match hint.workspace {
                InsertWorkspace::Existing(ws_id) => {
                    if let Some(idx) = self.idx_of_ws(ws_id) {
                        let ws = ocean
                            .workspace(self.island_ids[idx])
                            .expect("island missing from ocean");
                        if let Some(mut area) = ws.insert_hint_area(hint.position) {
                            let scale = ws.scale().fractional_scale();
                            let view_size = ws.view_size();

                            // Make sure the hint is at least partially visible.
                            if matches!(hint.position, InsertPosition::NewColumn(_)) {
                                let zoom = self.overview_zoom();
                                let geo = insert_hint_ws_geo.unwrap();
                                let geo = geo.downscale(zoom);

                                area.loc.x = area.loc.x.max(-geo.loc.x - area.size.w / 2.);
                                area.loc.x =
                                    area.loc.x.min(geo.loc.x + geo.size.w - area.size.w / 2.);
                            }

                            // Round to physical pixels.
                            area = area.to_physical_precise_round(scale).to_logical(scale);

                            let view_rect = Rectangle::new(area.loc.upscale(-1.), view_size);
                            self.insert_hint_element.update_render_elements(
                                area.size,
                                view_rect,
                                hint.corner_radius,
                                scale,
                            );
                            self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                                workspace: hint.workspace,
                                location: area.loc,
                            });
                        }
                    } else {
                        error!("insert hint workspace missing from monitor");
                    }
                }
                InsertWorkspace::NewAt(ws_idx) => {
                    let scale = self.scale.fractional_scale();
                    let zoom = self.overview_zoom();
                    let gap = self.workspace_gap(zoom);

                    let hint_gap = round_logical_in_physical(scale, gap * 0.1);
                    let hint_height = gap - hint_gap * 2.;

                    let next_ws_geo = self.workspaces_render_geo().nth(ws_idx).unwrap();
                    let hint_width = round_logical_in_physical(scale, next_ws_geo.size.w * 0.75);
                    let hint_x =
                        round_logical_in_physical(scale, (next_ws_geo.size.w - hint_width) / 2.);

                    let hint_loc_diff = Point::from((-hint_x, hint_height + hint_gap));
                    let hint_loc = next_ws_geo.loc - hint_loc_diff;
                    let hint_size = Size::from((hint_width, hint_height));

                    // Sometimes the hint ends up 1 px wider than necessary and/or 1 px
                    // narrower than necessary. The values here seem correct. Might have to do with
                    // how zooming out currently doesn't round to output scale properly.

                    // Compute view rect as if we're above the next workspace (rather than below
                    // the previous one).
                    let view_rect = Rectangle::new(hint_loc_diff, next_ws_geo.size);

                    self.insert_hint_element.update_render_elements(
                        hint_size,
                        view_rect,
                        CornerRadius::default(),
                        scale,
                    );
                    self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                        workspace: hint.workspace,
                        location: hint_loc,
                    });
                }
            }
        }
    }

    pub fn update_config(&mut self, ocean: &mut Ocean<W>, base_options: Rc<Options>) {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(self.layout_config.as_ref()));

        if self.options.layout.empty_workspace_above_first
            != options.layout.empty_workspace_above_first
            && self.island_ids.len() > 1
        {
            if options.layout.empty_workspace_above_first {
                self.add_workspace_top(ocean);
            } else if self.workspace_switch.is_none() && self.active_workspace_idx != 0 {
                let id = self.island_ids.remove(0);
                ocean.remove(id);
                self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
            }
        }

        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.update_config(options.clone());
            }
        }

        self.insert_hint_element
            .update_config(options.layout.insert_hint);

        self.base_options = base_options;
        self.options = options;
    }

    pub fn update_layout_config(&mut self, ocean: &mut Ocean<W>, layout_config: Option<europa_config::LayoutPart>) -> bool {
        if self.layout_config == layout_config {
            return false;
        }

        self.layout_config = layout_config;
        self.update_config(ocean, self.base_options.clone());

        true
    }

    pub fn update_shaders(&mut self, ocean: &mut Ocean<W>) {
        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.update_shaders();
            }
        }

        self.insert_hint_element.update_shaders();
    }

    pub fn update_output_size(&mut self, ocean: &mut Ocean<W>) {
        self.scale = self.output.current_scale();
        self.view_size = output_size(&self.output);
        self.working_area = compute_working_area(&self.output);

        for &id in &self.island_ids {
            if let Some(ws) = ocean.workspace_mut(id) {
                ws.update_output_size();
            }
        }
    }

    pub fn move_workspace_down(&mut self, ocean: &mut Ocean<W>) {
        let mut new_idx = min(self.active_workspace_idx + 1, self.island_ids.len() - 1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.island_ids.swap(self.active_workspace_idx, new_idx);

        if new_idx == self.island_ids.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom(ocean);
        }

        if self.options.layout.empty_workspace_above_first && self.active_workspace_idx == 0 {
            self.add_workspace_top(ocean);
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces(ocean);
    }

    pub fn move_workspace_up(&mut self, ocean: &mut Ocean<W>) {
        let mut new_idx = self.active_workspace_idx.saturating_sub(1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.island_ids.swap(self.active_workspace_idx, new_idx);

        if self.active_workspace_idx == self.island_ids.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom(ocean);
        }

        if self.options.layout.empty_workspace_above_first && new_idx == 0 {
            self.add_workspace_top(ocean);
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces(ocean);
    }

    pub fn move_workspace_to_idx(&mut self, ocean: &mut Ocean<W>, old_idx: usize, new_idx: usize) {
        if self.island_ids.len() <= old_idx {
            return;
        }

        let mut new_idx = new_idx.clamp(0, self.island_ids.len() - 1);
        if old_idx == new_idx {
            return;
        }

        let id = self.island_ids.remove(old_idx);
        self.island_ids.insert(new_idx, id);

        if new_idx > old_idx {
            if new_idx == self.island_ids.len() - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom(ocean);
            }

            if self.options.layout.empty_workspace_above_first && old_idx == 0 {
                self.add_workspace_top(ocean);
                new_idx += 1;
            }
        } else {
            if old_idx == self.island_ids.len() - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom(ocean);
            }

            if self.options.layout.empty_workspace_above_first && new_idx == 0 {
                self.add_workspace_top(ocean);
                new_idx += 1;
            }
        }

        // Only refocus the workspace if it was already focused
        if self.active_workspace_idx == old_idx {
            self.active_workspace_idx = new_idx;
        // If the workspace order was switched so that the current workspace moved down the
        // workspace stack, focus correctly
        } else if new_idx <= self.active_workspace_idx && old_idx > self.active_workspace_idx {
            self.active_workspace_idx += 1;
        } else if new_idx >= self.active_workspace_idx && old_idx < self.active_workspace_idx {
            self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
        }

        self.workspace_switch = None;

        self.clean_up_workspaces(ocean);
    }

    /// Returns the geometry of the active window relative to and clamped to the output.
    ///
    /// During animations, assumes the final view position.
    pub fn active_window_visual_rectangle(
        &self,
        ocean: &Ocean<W>,
    ) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        self.active_workspace_ref(ocean).active_window_visual_rectangle()
    }

    fn workspace_size(&self, zoom: f64) -> Size<f64, Logical> {
        let ws_size = self.view_size.upscale(zoom);
        let scale = self.scale.fractional_scale();
        ws_size.to_physical_precise_ceil(scale).to_logical(scale)
    }

    fn workspace_gap(&self, zoom: f64) -> f64 {
        let scale = self.scale.fractional_scale();
        let gap = self.view_size.h * 0.1 * zoom;
        round_logical_in_physical_max1(scale, gap)
    }

    fn workspace_size_with_gap(&self, zoom: f64) -> Size<f64, Logical> {
        let gap = self.workspace_gap(zoom);
        self.workspace_size(zoom) + Size::from((0., gap))
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(&self.options, progress)
    }

    /// Offset from the view's top-left to the island's top-left.
    ///
    /// Non-zero only when zoomed out (the zoomed island is centered in the view); island
    /// geometry at rest has it at zero, since there the island fills the view.
    fn static_offset(&self, zoom: f64) -> Point<f64, Logical> {
        let scale = self.scale.fractional_scale();

        let ws_size = self.workspace_size(zoom);
        (self.view_size.to_point() - ws_size.to_point())
            .downscale(2.)
            .to_physical_precise_round(scale)
            .to_logical(scale)
    }

    /// Distance between island origins in this monitor's stack, at rest (zoom 1).
    pub fn island_step(&self) -> f64 {
        self.workspace_size_with_gap(1.).h
    }

    /// Size of an island in this monitor's stack, at rest (zoom 1).
    ///
    /// An island occupies exactly the monitor's view at rest.
    pub fn island_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    /// Ocean-absolute position of this camera's home view top-left.
    ///
    /// The home view shows the active island (the one at `workspace_render_idx()`), and island
    /// stacks start at the monitor's column and step downward.
    pub fn camera_home_ocean(&self) -> Point<f64, Logical> {
        Point::from((
            self.column_x,
            self.workspace_render_idx() * self.island_step(),
        ))
    }

    /// The ocean rectangle this camera currently sees.
    ///
    /// The camera zooms about the view's centre, so zooming in narrows the visible band around
    /// the centre rather than around the view's top-left corner.
    pub fn ocean_view_rect(&self) -> Rectangle<f64, Logical> {
        let zoom = self.view_zoom();
        let size = self.view_size.downscale(zoom);
        let center = self.view_size.to_point().downscale(2.);
        let shrink = center - size.to_point().downscale(2.);

        let home = self.camera_home_ocean() + self.camera.pan + shrink;
        Rectangle::new(home, size)
    }

    /// Maps an output-local point to ocean-absolute coordinates.
    pub fn output_to_ocean(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let zoom = self.overview_zoom();
        let base = self.unzoom_about_center(pos) - self.static_offset(zoom);
        self.camera_home_ocean() + self.camera.pan + base.downscale(zoom)
    }

    /// Horizontal distance between this monitor's island column and the next, at rest.
    pub fn column_width(&self) -> f64 {
        self.view_size.w + self.workspace_gap(1.)
    }

    pub(super) fn set_overview_progress(&mut self, progress: Option<&super::OverviewProgress>) {
        let prev_render_idx = self.workspace_render_idx();
        self.overview_progress = progress.map(OverviewProgress::from);
        let new_render_idx = self.workspace_render_idx();

        // If the view jumped (can happen when going from corrected to uncorrected render_idx, for
        // example when toggling the overview in the middle of an overview animation), then restart
        // the workspace switch to avoid jumps.
        if prev_render_idx != new_render_idx {
            if let Some(WorkspaceSwitch::Animation(anim)) = &mut self.workspace_switch {
                // FIXME: maintain velocity.
                *anim = anim.restarted(prev_render_idx, anim.to(), 0.);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn overview_progress_value(&self) -> Option<f64> {
        self.overview_progress.as_ref().map(|p| p.value())
    }

    pub fn workspace_render_idx(&self) -> f64 {
        // If workspace switch and overview progress are matching animations, then compute a
        // correction term to make the movement appear monotonic.
        if let (
            Some(WorkspaceSwitch::Animation(switch_anim)),
            Some(OverviewProgress::Animation(progress_anim)),
        ) = (&self.workspace_switch, &self.overview_progress)
        {
            if switch_anim.start_time() == progress_anim.start_time()
                && (switch_anim.duration().as_secs_f64() - progress_anim.duration().as_secs_f64())
                    .abs()
                    <= 0.001
            {
                #[rustfmt::skip]
                // How this was derived:
                //
                // - Assume we're animating a zoom + switch. Consider switch "from" and "to".
                //   These are render_idx values, so first workspace to second would have switch
                //   from = 0. and to = 1. regardless of the zoom level.
                //
                // - At the start, the point at "from" is at Y = 0. We're moving the point at "to"
                //   to Y = 0. We want this to be a monotonic motion in apparent coordinates (after
                //   zoom).
                //
                // - Height at the start:
                //   from_height = (size.h + gap) * from_zoom.
                //
                // - Current height:
                //   current_height = (size.h + gap) * zoom.
                //
                // - We're moving the "to" point to Y = 0:
                //   to_y = 0.
                //
                // - The initial position of the point we're moving:
                //   from_y = (to - from) * from_height.
                //
                // - We want this point to travel monotonically in apparent coordinates:
                //   current_y = from_y + (to_y - from_y) * progress,
                //   where progress is from 0 to 1, equals to the animation progress (switch and
                //   zoom are the same since they are synchronized).
                //
                // - Derive the Y of the first workspace from this:
                //   first_y = current_y - to * current_height.
                //
                // Now, let's substitute and rearrange the terms.
                //
                // - current_y = from_y + (0 - (to - from) * from_height) * progress
                // - progress = (switch_anim.value() - from) / (to - from)
                // - current_y = from_y - (to - from) * from_height * (switch_anim.value() - from) / (to - from)
                // - current_y = from_y - from_height * (switch_anim.value() - from)
                // - first_y = from_y - from_height * (switch_anim.value() - from) - to * current_height
                // - first_y = (to - from) * from_height - from_height * (switch_anim.value() - from) - to * current_height
                // - first_y = to * from_height - switch_anim.value() * from_height - to * current_height
                // - first_y = -switch_anim.value() * from_height + to * (from_height - current_height)
                let from = progress_anim.from();
                let from_zoom = compute_overview_zoom(&self.options, Some(from));
                let from_ws_height_with_gap = self.workspace_size_with_gap(from_zoom).h;

                let zoom = self.overview_zoom();
                let ws_height_with_gap = self.workspace_size_with_gap(zoom).h;

                let first_ws_y = -switch_anim.value() * from_ws_height_with_gap
                    + switch_anim.to() * (from_ws_height_with_gap - ws_height_with_gap);

                return -first_ws_y / ws_height_with_gap;
            }
        };

        if let Some(switch) = &self.workspace_switch {
            switch.current_idx()
        } else {
            self.active_workspace_idx as f64
        }
    }

    pub fn workspaces_render_geo(&self) -> impl Iterator<Item = Rectangle<f64, Logical>> + '_ {
        let scale = self.scale.fractional_scale();
        let zoom = self.overview_zoom();

        let ws_size = self.workspace_size(zoom);
        let gap = self.workspace_gap(zoom);
        let ws_height_with_gap = ws_size.h + gap;

        let static_offset = self.static_offset(zoom);

        let first_ws_y = -self.workspace_render_idx() * ws_height_with_gap;
        let first_ws_y = round_logical_in_physical(scale, first_ws_y);

        // The camera pans the view over the ocean: subtract its offset from every
        // island's home position.
        let pan = self.camera.pan;

        // Return position for one-past-last workspace too.
        (0..=self.island_ids.len()).map(move |idx| {
            let y = first_ws_y + idx as f64 * ws_height_with_gap;
            let loc = Point::from((0., y)) + static_offset - pan;

            // The camera zoom scales the whole view about its centre, on top of the overview.
            let loc = self.zoom_about_center(loc);

            // Even though all components that go into loc are rounded to physical pixels, the
            // floating point addition may lose precision. This can result for example in the
            // current workspace having y = 0.0000000000002 and thus missing pointer hits at the
            // monitor edge with y = 0. So, post-round the location too.
            let loc = loc.to_physical_precise_round(scale).to_logical(scale);

            let ws_size = ws_size.upscale(self.camera.zoom);

            Rectangle::new(loc, ws_size)
        })
    }

    pub fn workspaces_with_render_geo_cull<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        cull: bool,
    ) -> impl Iterator<Item = (&'a Workspace<W>, Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(
            self.island_ids
                .iter()
                .map(|&id| ocean.workspace(id).expect("island missing from ocean")),
            geo,
        )
        // Cull out workspaces outside the output.
        .filter(move |(_ws, geo)| !cull || geo.intersection(output_geo).is_some())
    }

    pub fn workspaces_with_render_geo<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
    ) -> impl Iterator<Item = (&'a Workspace<W>, Rectangle<f64, Logical>)> {
        self.workspaces_with_render_geo_cull(ocean, true)
    }

    /// Output-local geometry of an island owned by another monitor, as seen by this camera.
    fn island_output_geo(&self, place: &IslandPlacement<W>) -> Rectangle<f64, Logical> {
        let scale = self.scale.fractional_scale();
        let zoom = self.overview_zoom();

        let size = place.size.upscale(self.view_zoom());
        let size = size.to_physical_precise_ceil(scale).to_logical(scale);

        // Camera transform: the placement is home-relative, so subtract the pan, then zoom
        // (the same order niri uses for its own islands), center the zoomed-out island like
        // `workspaces_render_geo()` does, and finally apply the camera zoom about the centre.
        let loc = (place.home_rel - self.camera.pan).upscale(zoom) + self.static_offset(zoom);
        let loc = self.zoom_about_center(loc);
        let loc = loc.to_physical_precise_round(scale).to_logical(scale);

        Rectangle::new(loc, size)
    }

    /// Islands owned by *other* monitors that intersect this output, with output-local geometry.
    ///
    /// Culled unconditionally: unlike this monitor's own islands, they never have "moving
    /// between workspaces" elements that need rendering while off-screen.
    pub fn foreign_workspaces_with_render_geo<'a>(
        &'a self,
        placements: &'a [IslandPlacement<'a, W>],
    ) -> impl Iterator<Item = (&'a Workspace<W>, Rectangle<f64, Logical>)> + 'a {
        let output_geo = Rectangle::from_size(self.view_size);

        placements
            .iter()
            .map(move |place| (place.workspace, self.island_output_geo(place)))
            .filter(move |(_ws, geo)| geo.intersection(output_geo).is_some())
    }

    /// Output-local geometry a free window would have, given its ocean-absolute position.
    ///
    /// Mirrors what an island does: zoom scales everything about the view's top-left, then
    /// the static offset centers the zoomed-out content.
    pub fn free_window_output_geo(
        &self,
        ocean_pos: Point<f64, Logical>,
        size: Size<f64, Logical>,
    ) -> Rectangle<f64, Logical> {
        let scale = self.scale.fractional_scale();

        let size = size.upscale(self.view_zoom());
        let size = size.to_physical_precise_ceil(scale).to_logical(scale);

        let loc = self.ocean_to_output(ocean_pos);
        let loc = loc.to_physical_precise_round(scale).to_logical(scale);

        Rectangle::new(loc, size)
    }

    /// Output-local position of an ocean-absolute point at zoom 1, with the camera pan applied.
    ///
    /// This is the coordinate space `Tile::render()` expects for a free window: elements come
    /// out in output coordinates, so zoom is applied by rescaling them about the origin.
    fn ocean_to_view_unzoomed(&self, ocean_pos: Point<f64, Logical>) -> Point<f64, Logical> {
        ocean_pos - self.camera_home_ocean() - self.camera.pan
    }

    /// Output pixels per ocean logical unit: niri's overview zoom times the camera zoom.
    pub fn view_zoom(&self) -> f64 {
        self.overview_zoom() * self.camera.zoom
    }

    /// Scales an output position about the view's centre by the camera zoom.
    fn zoom_about_center(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let center = self.view_size.to_point().downscale(2.);
        center + (pos - center).upscale(self.camera.zoom)
    }

    /// Inverse of [`Self::zoom_about_center`].
    fn unzoom_about_center(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let center = self.view_size.to_point().downscale(2.);
        center + (pos - center).downscale(self.camera.zoom)
    }

    /// Maps an ocean-absolute position to output coordinates.
    ///
    /// Islands, free windows and foreign islands all go through this: the ocean is one space and
    /// a camera is one transform over it.
    pub fn ocean_to_output(&self, ocean_pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let zoom = self.overview_zoom();
        let base = self.ocean_to_view_unzoomed(ocean_pos).upscale(zoom) + self.static_offset(zoom);
        self.zoom_about_center(base)
    }

    /// Output-local rectangles for the snap guides of an ongoing free-window drag.
    ///
    /// Guides are one-pixel lines across the view at the ocean coordinates the dragged window
    /// aligned to; they follow the camera like everything else on the ocean.
    pub fn snap_guide_rects(&self, snap: FreeSnap) -> Vec<Rectangle<f64, Logical>> {
        const THICKNESS: f64 = 1.;

        let view = Rectangle::from_size(self.view_size);
        let mut rects = Vec::new();

        if let Some(x) = snap.x {
            let loc = self.ocean_to_view_unzoomed(Point::from((x, 0.)));
            let rect = Rectangle::new(
                Point::from((loc.x, 0.)),
                Size::from((THICKNESS, self.view_size.h)),
            );
            if rect.intersection(view).is_some() {
                rects.push(rect);
            }
        }

        if let Some(y) = snap.y {
            let loc = self.ocean_to_view_unzoomed(Point::from((0., y)));
            let rect = Rectangle::new(
                Point::from((0., loc.y)),
                Size::from((self.view_size.w, THICKNESS)),
            );
            if rect.intersection(view).is_some() {
                rects.push(rect);
            }
        }

        rects
    }

    /// Ocean-space pan delta that pulls the camera along during a drag against a view edge.
    ///
    /// Holding the pointer in the outer band of the view and pushing further out pans the
    /// camera by a fixed step per motion event, so open ocean is reachable mid-drag without a
    /// separate pan gesture. Pushing away from the edge (or merely starting a drag near it)
    /// does not pan.
    pub fn drag_pan_delta(
        &self,
        pos_within_output: Point<f64, Logical>,
        delta: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        // Keep the step and margin constant on screen, whatever the zoom.
        let zoom = self.view_zoom();
        let margin = 32. / zoom;
        let step = 20. / zoom;

        let view = Rectangle::from_size(self.view_size);

        let axis = |pos: f64, delta: f64, start: f64, len: f64| {
            if pos < start + margin {
                if delta < 0. {
                    -step
                } else {
                    0.
                }
            } else if pos > start + len - margin {
                if delta > 0. {
                    step
                } else {
                    0.
                }
            } else {
                0.
            }
        };

        Point::from((
            axis(pos_within_output.x, delta.x, view.loc.x, view.size.w),
            axis(pos_within_output.y, delta.y, view.loc.y, view.size.h),
        ))
    }

    ///
    /// Free windows belong to no monitor: every camera that sees one draws it, each with its
    /// own zoom and scale.
    pub fn render_free_windows<R: EuropaRenderer>(
        &self,
        free: &FreeSpace<W>,
        mut ctx: RenderCtx<R>,
        focus_ring: bool,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        let _span = tracy_client::span!("Monitor::render_free_windows");

        let scale = self.scale.fractional_scale();
        let zoom = self.view_zoom();
        let output_geo = Rectangle::from_size(self.view_size);
        let static_offset = self
            .zoom_about_center(self.static_offset(self.overview_zoom()))
            .to_physical_precise_round(scale);

        let active = free.active_window_id();

        for (tile, pos) in free.tiles_with_render_positions() {
            let geo = self.free_window_output_geo(pos, tile.tile_size());
            if geo.intersection(output_geo).is_none() {
                continue;
            }

            let loc = self.ocean_to_view_unzoomed(pos);
            let focus_ring = focus_ring && Some(tile.window().id()) == active;
            let xray_pos = XrayPos::new(geo.loc, zoom);

            tile.render(ctx.r(), loc, xray_pos, focus_ring, &mut |elem| {
                // Free windows are culled per window, so crop to unbounded: the view's own
                // bounds do the clipping.
                let bounds = Rectangle::new(
                    Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                    Size::from((i32::MAX, i32::MAX)),
                );
                let Some(elem) = CropRenderElement::from_element(elem, scale, bounds) else {
                    return;
                };

                let elem = MonitorInnerRenderElement::FreeWindow(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(elem, static_offset, Relocate::Relative);
                push(elem);
            });
        }
    }

    pub fn workspaces_with_render_geo_idx<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
    ) -> impl Iterator<Item = ((usize, &'a Workspace<W>), Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(
            self.island_ids
                .iter()
                .enumerate()
                .map(|(idx, &id)| {
                    (
                        idx,
                        ocean.workspace(id).expect("island missing from ocean"),
                    )
                }),
            geo,
        )
        // Cull out workspaces outside the output.
        .filter(move |(_ws, geo)| geo.intersection(output_geo).is_some())
    }

    /// Stack order with render geometry, as (island id, geometry) pairs.
    ///
    /// Yields ids rather than `&mut Workspace` because mutable lookups must go
    /// through `Ocean` at the call site (borrowck forbids returning refs derived
    /// from a captured `&mut`).
    pub fn workspace_geos_with_ids(
        &self,
        cull: bool,
    ) -> impl Iterator<Item = (IslandId, Rectangle<f64, Logical>)> + '_ {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.island_ids.iter().copied(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(_id, geo)| !cull || geo.intersection(output_geo).is_some())
    }

    pub fn workspace_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a Workspace<W>, Rectangle<f64, Logical>)> {
        let (ws, geo) = self.workspaces_with_render_geo(ocean).find_map(|(ws, geo)| {
            // Extend width to entire output.
            let loc = Point::from((0., geo.loc.y));
            let size = Size::from((self.view_size.w, geo.size.h));
            let bounds = Rectangle::new(loc, size);

            bounds.contains(pos_within_output).then_some((ws, geo))
        })?;
        Some((ws, geo))
    }

    pub fn workspace_under_narrow<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<&'a Workspace<W>> {
        self.workspaces_with_render_geo(ocean)
            .find_map(|(ws, geo)| geo.contains(pos_within_output).then_some(ws))
    }

    /// Free window under a point, if any.
    ///
    /// Free windows sit on the ocean, so the point is converted to ocean coordinates. (Not
    /// during the overview: hits cannot be represented at a zoom, like for islands.)
    pub fn free_window_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        if self.overview_progress.is_some() {
            return None;
        }

        let zoom = self.view_zoom();

        for (tile, pos) in ocean.free().tiles_with_render_positions() {
            let output_pos = self.ocean_to_output(pos);
            let local = (pos_within_output - output_pos).downscale(zoom);
            if let Some(hit) = tile.hit(local) {
                return Some((
                    tile.window(),
                    hit.scale_win_pos(zoom).offset_win_pos(output_pos),
                ));
            }
        }

        None
    }

    /// Island windows of *other* monitors that this camera draws, under a point.
    ///
    /// Anything the camera renders is clickable; the hit offset is converted back to output
    /// coordinates, like for this monitor's own islands.
    pub fn foreign_window_under<'a, 'p>(
        &self,
        placements: &'p [IslandPlacement<'a, W>],
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        if self.overview_progress.is_some() {
            return None;
        }

        let zoom = self.view_zoom();

        for place in placements {
            let geo = self.island_output_geo(place);
            if !geo.contains(pos_within_output) {
                continue;
            }

            let pos_within_workspace = (pos_within_output - geo.loc).downscale(zoom);
            if let Some((win, hit)) = place.workspace.window_under(pos_within_workspace) {
                return Some((win, hit.scale_win_pos(zoom).offset_win_pos(geo.loc)));
            }
        }

        None
    }

    pub fn window_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        // Free windows are drawn on top of islands, so they are hit first.
        if let Some(hit) = self.free_window_under(ocean, pos_within_output) {
            return Some(hit);
        }

        self.own_window_under(ocean, pos_within_output)
    }

    /// Window of this monitor's own islands under a point.
    pub fn own_window_under<'a>(
        &'a self,
        ocean: &'a Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&'a W, HitType)> {
        let (ws, geo) = self.workspace_under(ocean, pos_within_output)?;

        let zoom = self.view_zoom();
        let pos_within_workspace = (pos_within_output - geo.loc).downscale(zoom);
        let (win, hit) = ws.window_under(pos_within_workspace)?;

        if self.overview_progress.is_some() {
            // During the overview animation, we cannot do input hits because we cannot really
            // represent scaled windows properly.
            Some((win, hit.to_activate()))
        } else {
            Some((win, hit.scale_win_pos(zoom).offset_win_pos(geo.loc)))
        }
    }

    pub fn resize_edges_under(
        &self,
        ocean: &Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<ResizeEdge> {
        if self.overview_progress.is_some() {
            return None;
        }

        let (ws, geo) = self.workspace_under(ocean, pos_within_output)?;
        ws.resize_edges_under(pos_within_output - geo.loc)
    }

    pub(super) fn insert_position(
        &self,
        ocean: &Ocean<W>,
        pos_within_output: Point<f64, Logical>,
    ) -> (InsertWorkspace, Rectangle<f64, Logical>) {
        let mut iter = self.workspaces_with_render_geo_idx(ocean);

        let dummy = Rectangle::default();

        // Monitors always have at least one workspace.
        let ((idx, ws), geo) = iter.next().unwrap();

        // Check if above first.
        if pos_within_output.y < geo.loc.y {
            return (InsertWorkspace::NewAt(idx), dummy);
        }

        let contains = move |geo: Rectangle<f64, Logical>| {
            geo.loc.y <= pos_within_output.y && pos_within_output.y < geo.loc.y + geo.size.h
        };

        // Check first.
        if contains(geo) {
            return (InsertWorkspace::Existing(ws.id()), geo);
        }

        let mut last_geo = geo;
        let mut last_idx = idx;
        for ((idx, ws), geo) in iter {
            // Check gap above.
            let gap_loc = Point::from((last_geo.loc.x, last_geo.loc.y + last_geo.size.h));
            let gap_size = Size::from((geo.size.w, geo.loc.y - gap_loc.y));
            let gap_geo = Rectangle::new(gap_loc, gap_size);
            if contains(gap_geo) {
                return (InsertWorkspace::NewAt(idx), dummy);
            }

            // Check workspace itself.
            if contains(geo) {
                return (InsertWorkspace::Existing(ws.id()), geo);
            }

            last_geo = geo;
            last_idx = idx;
        }

        // Anything below.
        (InsertWorkspace::NewAt(last_idx + 1), dummy)
    }

    pub fn render_above_top_layer(&self, ocean: &Ocean<W>) -> bool {
        // Render above the top layer only if the view is stationary.
        if self.workspace_switch.is_some() || self.overview_progress.is_some() {
            return false;
        }

        let ws = ocean
            .workspace(self.island_ids[self.active_workspace_idx])
            .expect("island missing from ocean");
        ws.render_above_top_layer()
    }

    pub fn render_insert_hint_between_workspaces<R: EuropaRenderer>(
        &self,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        if self.options.layout.insert_hint.off {
            return;
        }
        let Some(render_loc) = self.insert_hint_render_loc else {
            return;
        };
        let InsertWorkspace::NewAt(_) = render_loc.workspace else {
            return;
        };

        self.insert_hint_element
            .render(renderer, render_loc.location, &mut |elem| {
                let elem = MonitorInnerRenderElement::UncroppedInsertHint(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::default(), 1.);
                let elem =
                    RelocateRenderElement::from_element(elem, Point::default(), Relocate::Relative);
                push(elem);
            });
    }

    pub fn render_workspaces<R: EuropaRenderer>(
        &self,
        ocean: &Ocean<W>,
        placements: &[IslandPlacement<W>],
        mut ctx: RenderCtx<R>,
        focus_ring: bool,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        let _span = tracy_client::span!("Monitor::render_workspaces");

        let scale = self.scale.fractional_scale();
        // Ceil the height in physical pixels.
        let height = (self.view_size.h * scale).ceil() as i32;

        let zoom = self.view_zoom();

        let insert_hint_render_loc = self
            .insert_hint_render_loc
            .filter(|_| !self.options.layout.insert_hint.off);

        let scale_relocate = move |geo: Rectangle<f64, Logical>, elem| {
            let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
            RelocateRenderElement::from_element(
                elem,
                // The offset we get from workspaces_with_render_geo() is already
                // rounded to physical pixels, but it's in the logical coordinate
                // space, so we need to convert it to physical.
                geo.loc.to_physical_precise_round(scale),
                Relocate::Relative,
            )
        };

        // Draw in passes for correct Z ordering during window movement between workspaces:
        // - floating windows moving between workspaces
        // - normal floating windows
        // - scrolling windows moving between workspaces
        // - normal scrolling windows
        for pass in 0..4 {
            // Don't cull when drawing windows moving between workspaces so that windows moving to
            // workspaces off-screen will still render.
            let cull = matches!(pass, 1 | 3);

            // Crop the elements to prevent them overflowing, currently visible during a workspace
            // switch.
            //
            // HACK: crop to infinite bounds at least horizontally where we
            // know there's no workspace joining or monitor bounds, otherwise
            // it will cut pixel shaders and mess up the coordinate space.
            // There's also a damage tracking bug which causes glitched
            // rendering for maximized GTK windows.
            //
            // FIXME: use proper bounds after fixing the Crop element.
            //
            // Also, check cull here to avoid cropping windows moving between workspaces.
            //
            // FIXME: for cull=true, it might be better visually to crop to a workspace-high region
            // anchored to the window/column as it moves between workspaces, to prevent overflowing
            // windows from appearing and disappearing.
            let crop_bounds =
                if cull && (self.workspace_switch.is_some() || self.overview_progress.is_some()) {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, 0)),
                        Size::from((i32::MAX, height)),
                    )
                } else {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                        Size::from((i32::MAX, i32::MAX)),
                    )
                };

            for (ws, geo) in self
                .workspaces_with_render_geo_cull(ocean, cull)
                .chain(self.foreign_workspaces_with_render_geo(placements))
            {
                // Macro instead of closure because ws and insert hint have different elem types.
                macro_rules! push {
                    () => {{
                        &mut |elem| {
                            let elem = CropRenderElement::from_element(elem, scale, crop_bounds);
                            if let Some(elem) = elem {
                                let elem = MonitorInnerRenderElement::from(elem);
                                push(scale_relocate(geo, elem));
                            }
                        }
                    }};
                }

                let xray_pos = XrayPos::new(geo.loc, zoom);

                match pass {
                    0 => {
                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    1 => {
                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );

                        if let Some(loc) = insert_hint_render_loc {
                            if loc.workspace == InsertWorkspace::Existing(ws.id()) {
                                self.insert_hint_element.render(
                                    ctx.renderer,
                                    loc.location,
                                    push!(),
                                );
                            }
                        }
                    }
                    2 => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    _ => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );
                    }
                }
            }
        }
    }

    pub fn render_workspace_shadows<R: EuropaRenderer>(
        &self,
        ocean: &Ocean<W>,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        let Some(progress) = self.overview_progress.as_ref().map(|p| p.clamped_value()) else {
            return;
        };
        let alpha = progress.clamp(0., 1.) as f32;

        let _span = tracy_client::span!("Monitor::render_workspace_shadows");

        let scale = self.scale.fractional_scale();
        let zoom = self.view_zoom();

        for (ws, geo) in self.workspaces_with_render_geo(ocean) {
            ws.render_shadow(renderer, &mut |elem| {
                let elem = elem.with_alpha(alpha);
                let elem = MonitorInnerRenderElement::Shadow(elem);
                let elem = RescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(
                    elem,
                    geo.loc.to_physical_precise_round(scale),
                    Relocate::Relative,
                );
                push(elem);
            });
        }
    }

    pub fn workspace_switch_gesture_begin(&mut self, is_touchpad: bool) {
        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad,
            is_clamped: !self.overview_open,
            dnd_last_event_time: None,
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn dnd_scroll_gesture_begin(&mut self) {
        if let Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
            dnd_last_event_time: Some(_),
            ..
        })) = &self.workspace_switch
        {
            // Already active.
            return;
        }

        if !self.overview_open {
            // This gesture is only for the overview.
            return;
        }

        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad: false,
            is_clamped: false,
            dnd_last_event_time: Some(self.clock.now_unadjusted()),
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn workspace_switch_gesture_update(
        &mut self,
        delta_y: f64,
        timestamp: Duration,
        is_touchpad: bool,
    ) -> Option<bool> {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return None;
        };

        if gesture.is_touchpad != is_touchpad || gesture.dnd_last_event_time.is_some() {
            return None;
        }

        let zoom = self.overview_zoom();
        let total_height = if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_size_with_gap(1.).h
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return None;
        };

        // Reduce the effect of zoom on the touchpad somewhat.
        let delta_scale = if gesture.is_touchpad {
            (zoom - 1.) / 2.5 + 1.
        } else {
            zoom
        };

        let delta_y = delta_y / delta_scale;
        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        gesture.tracker.push(delta_y, timestamp);

        let pos = gesture.tracker.pos() / total_height;

        let (min, max) = gesture.min_max(self.island_ids.len());
        let new_idx = gesture.start_idx + pos;
        let new_idx = rubber_band.clamp(min, max, new_idx);

        if gesture.current_idx == new_idx {
            return Some(false);
        }

        gesture.current_idx = new_idx;
        Some(true)
    }

    pub fn dnd_scroll_gesture_scroll(&mut self, pos: Point<f64, Logical>, speed: f64) -> bool {
        let zoom = self.overview_zoom();

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        let Some(last_time) = gesture.dnd_last_event_time else {
            // Not a DnD scroll.
            return false;
        };

        let config = &self.options.gestures.dnd_edge_workspace_switch;
        let trigger_height = config.trigger_height;

        // Restrict the scrolling horizontally to the strip of workspaces to avoid unwanted trigger
        // after using the hot corner or during horizontal scroll.
        let width = self.view_size.w * zoom;
        let x = pos.x - (self.view_size.w - width) / 2.;

        // Consider the working area so layer-shell docks and such don't prevent scrolling.
        let y = pos.y - self.working_area.loc.y;
        let height = self.working_area.size.h;

        let y = y.clamp(0., height);
        let trigger_height = trigger_height.clamp(0., height / 2.);

        let delta = if x < 0. || width <= x {
            // Outside the bounds horizontally.
            0.
        } else if y < trigger_height {
            -(trigger_height - y)
        } else if height - y < trigger_height {
            trigger_height - (height - y)
        } else {
            0.
        };

        let delta = if trigger_height < 0.01 {
            // Sanity check for trigger-height 0 or small window sizes.
            0.
        } else {
            // Normalize to [0, 1].
            delta / trigger_height
        };
        let delta = delta * speed;

        let now = self.clock.now_unadjusted();
        gesture.dnd_last_event_time = Some(now);

        if delta == 0. {
            // We're outside the scrolling zone.
            gesture.dnd_nonzero_start_time = None;
            return false;
        }

        let nonzero_start = *gesture.dnd_nonzero_start_time.get_or_insert(now);

        // Delay starting the gesture a bit to avoid unwanted movement when dragging across
        // monitors.
        let delay = Duration::from_millis(u64::from(config.delay_ms));
        if now.saturating_sub(nonzero_start) < delay {
            return true;
        }

        let time_delta = now.saturating_sub(last_time).as_secs_f64();

        let delta = delta * time_delta * config.max_speed;

        gesture.tracker.push(delta, now);

        let total_height = WORKSPACE_DND_EDGE_SCROLL_MOVEMENT;
        let pos = gesture.tracker.pos() / total_height;
        let unclamped = gesture.start_idx + pos;

        let (min, max) = gesture.min_max(self.island_ids.len());
        let clamped = unclamped.clamp(min, max);

        // Make sure that DnD scrolling too much outside the min/max does not "build up".
        gesture.start_idx += clamped - unclamped;
        gesture.current_idx = clamped;

        true
    }

    pub fn workspace_switch_gesture_end(&mut self, is_touchpad: Option<bool>) -> bool {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return false;
        };

        if is_touchpad.is_some_and(|x| gesture.is_touchpad != x) {
            return false;
        }

        let zoom = self.overview_zoom();
        let total_height = if gesture.dnd_last_event_time.is_some() {
            WORKSPACE_DND_EDGE_SCROLL_MOVEMENT
        } else if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_size_with_gap(1.).h
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        // Take into account any idle time between the last event and now.
        let now = self.clock.now_unadjusted();
        gesture.tracker.push(0., now);

        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        let mut velocity = gesture.tracker.velocity() / total_height;
        let current_pos = gesture.tracker.pos() / total_height;
        let pos = gesture.tracker.projected_end_pos() / total_height;

        let (min, max) = gesture.min_max(self.island_ids.len());
        let new_idx = gesture.start_idx + pos;

        let new_idx = new_idx.clamp(min, max);
        let new_idx = new_idx.round() as usize;

        velocity *= rubber_band.clamp_derivative(min, max, gesture.start_idx + current_pos);

        if self.active_workspace_idx != new_idx {
            self.previous_workspace_id = Some(self.island_ids[self.active_workspace_idx]);
        }

        self.active_workspace_idx = new_idx;
        self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
            self.clock.clone(),
            gesture.current_idx,
            new_idx as f64,
            velocity,
            self.options.animations.workspace_switch.0,
        )));

        true
    }

    pub fn dnd_scroll_gesture_end(&mut self) {
        if !matches!(
            self.workspace_switch,
            Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
                dnd_last_event_time: Some(_),
                ..
            }))
        ) {
            // Not a DnD scroll.
            return;
        };

        self.workspace_switch_gesture_end(None);
    }

    pub fn scale(&self) -> smithay::output::Scale {
        self.scale
    }

    pub fn view_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    pub fn working_area(&self) -> Rectangle<f64, Logical> {
        self.working_area
    }

    pub fn layout_config(&self) -> Option<&europa_config::LayoutPart> {
        self.layout_config.as_ref()
    }

    #[cfg(test)]
    pub(super) fn verify_invariants(&self, ocean: &Ocean<W>) {
        use approx::assert_abs_diff_eq;

        let options =
            Options::clone(&self.base_options).with_merged_layout(self.layout_config.as_ref());
        assert_eq!(&*self.options, &options);

        assert!(
            !self.island_ids.is_empty(),
            "monitor must have at least one workspace"
        );
        assert!(self.active_workspace_idx < self.island_ids.len());

        if let Some(WorkspaceSwitch::Animation(anim)) = &self.workspace_switch {
            let before_idx = anim.from() as usize;
            let after_idx = anim.to() as usize;

            assert!(before_idx < self.island_ids.len());
            assert!(after_idx < self.island_ids.len());
        }

        assert!(
            !ocean
                .workspace(self.island_ids.last().copied().unwrap())
                .expect("island missing from ocean")
                .has_windows(),
            "monitor must have an empty workspace in the end"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                !ocean
                    .workspace(self.island_ids.first().copied().unwrap())
                    .expect("island missing from ocean")
                    .has_windows(),
                "first workspace must be empty when empty_workspace_above_first is set"
            )
        }

        assert!(
            ocean
                .workspace(self.island_ids.last().copied().unwrap())
                .expect("island missing from ocean")
                .name
                .is_none(),
            "monitor must have an unnamed workspace in the end"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                ocean
                    .workspace(self.island_ids.first().copied().unwrap())
                    .expect("island missing from ocean")
                    .name
                    .is_none(),
                "first workspace must be unnamed when empty_workspace_above_first is set"
            );
        }

        if self.options.layout.empty_workspace_above_first {
            assert!(
                self.island_ids.len() != 2,
                "if empty_workspace_above_first is set there must be just 1 or 3+ workspaces"
            )
        }

        // If there's no workspace switch in progress, there can't be any non-last non-active
        // empty workspaces. If empty_workspace_above_first is set then the first workspace
        // will be empty too.
        let pre_skip = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        if self.workspace_switch.is_none() {
            for (idx, &id) in self
                .island_ids
                .iter()
                .enumerate()
                .skip(pre_skip)
                .rev()
                // skip last
                .skip(1)
            {
                if idx != self.active_workspace_idx {
                    assert!(
                        ocean
                            .workspace(id)
                            .expect("island missing from ocean")
                            .has_windows_or_name(),
                        "non-active workspace can't be empty and unnamed except the last one"
                    );
                }
            }
        }

        for &id in &self.island_ids {
            let workspace = ocean.workspace(id).expect("island missing from ocean");
            assert_eq!(self.clock, workspace.clock);

            assert_eq!(
                self.scale().integer_scale(),
                workspace.scale().integer_scale()
            );
            assert_eq!(
                self.scale().fractional_scale(),
                workspace.scale().fractional_scale()
            );
            assert_eq!(self.view_size, workspace.view_size());
            assert_eq!(self.working_area, workspace.working_area());

            assert_eq!(
                workspace.base_options, self.options,
                "workspace options must be synchronized with monitor"
            );
        }

        let scale = self.scale().fractional_scale();
        let iter = self.workspaces_with_render_geo(ocean);
        for (_ws, ws_geo) in iter {
            let pos = ws_geo.loc;
            let rounded_pos = pos.to_physical_precise_round(scale).to_logical(scale);

            // Workspace positions must be rounded to physical pixels.
            assert_abs_diff_eq!(pos.x, rounded_pos.x, epsilon = 1e-5);
            assert_abs_diff_eq!(pos.y, rounded_pos.y, epsilon = 1e-5);
        }
    }
}
