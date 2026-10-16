//! Window layout logic.
//!
//! Europa implements scrollable tiling with dynamic workspaces. The scrollable tiling is mostly
//! orthogonal to any particular workspace system, though outputs living in separate coordinate
//! spaces suggest per-output workspaces.
//!
//! I chose a dynamic workspace system because I think it works very well. In particular, it works
//! naturally across outputs getting added and removed, since workspaces can move between outputs
//! as necessary.
//!
//! In the layout, one output (the first one to be added) is designated as *primary*. This is where
//! workspaces from disconnected outputs will move. Currently, the primary output has no other
//! distinction from other outputs.
//!
//! Where possible, europa tries to follow these principles with regards to outputs:
//!
//! 1. Disconnecting and reconnecting the same output must not change the layout.
//!    * This includes both secondary outputs and the primary output.
//! 2. Connecting an output must not change the layout for any workspaces that were never on that
//!    output.
//!
//! Therefore, we implement the following logic: every workspace keeps track of its ordered
//! original output candidates. When an output disconnects, its workspaces move to the first
//! connected candidate or the (potentially new) primary output. When a higher-priority candidate
//! connects, matching workspaces move to it.
//!
//! In order to avoid surprising behavior, if the user creates or moves any new windows onto a
//! workspace, it forgets its original output, and its current output becomes its original output.
//! Imagine a scenario: the user works with a laptop and a monitor at home, then takes their laptop
//! with them, disconnecting the monitor, and keeps working as normal, using the second monitor's
//! workspace just like any other. Then they come back, reconnect the second monitor, and now we
//! don't want an unassuming workspace to end up on it.

use std::collections::HashMap;
use std::mem;
use std::rc::Rc;
use std::time::Duration;

use monitor::{InsertHint, InsertPosition, InsertWorkspace, MonitorAddWindowTarget};
use europa_config::utils::MergeWith as _;
use europa_config::{
    Config, CornerRadius, LayoutPart, PresetSize, Workspace as WorkspaceConfig, WorkspaceReference,
};
use europa_ipc::{ColumnDisplay, PositionChange, SizeChange, WindowLayout};
use scrolling::{Column, ColumnWidth};
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::output::{self, Output};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Scale, Serial, Size, Transform};
use tile::{Tile, TileRenderElement};
use workspace::{WorkspaceAddWindowTarget, WorkspaceId};

pub use self::monitor::MonitorRenderElement;
use self::monitor::{Monitor, WorkspaceSwitch};
use self::ocean::{Island, IslandId, Ocean};
use self::workspace::{OutputId, Workspace};
use crate::animation::{Animation, Clock};
use crate::input::swipe_tracker::SwipeTracker;
use crate::layout::scrolling::ScrollDirection;
use crate::europa_render_elements;
use crate::render_helpers::background_effect::BackgroundEffectElement;
use crate::render_helpers::offscreen::OffscreenData;
use crate::render_helpers::renderer::EuropaRenderer;
use crate::render_helpers::snapshot::RenderSnapshot;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::texture::TextureBuffer;
use crate::render_helpers::xray::{Xray, XrayPos};
use crate::render_helpers::{BakedBuffer, RenderCtx};
use crate::rubber_band::RubberBand;
use crate::utils::transaction::{Transaction, TransactionBlocker};
use crate::utils::{
    ensure_min_max_size_maybe_zero, output_matches_name, output_size,
    round_logical_in_physical_max1, ResizeEdge,
};
use crate::window::ResolvedWindowRules;

pub mod closing_window;
pub mod focus_ring;
pub mod free;
pub mod floating;
pub mod insert_hint_element;
pub mod monitor;
pub mod ocean;
pub mod opening_window;
pub mod scrolling;
pub mod shadow;
pub mod tab_indicator;
pub mod tile;
pub mod workspace;

#[cfg(test)]
mod tests;

/// Size changes up to this many pixels don't animate.
pub const RESIZE_ANIMATION_THRESHOLD: f64 = 10.;

/// Distance within which a dragged free window snaps into alignment with a nearby edge.
pub const SNAP_DISTANCE: f64 = 16.;

/// Where a dragged free window is aligned, per axis, in ocean coordinates.
///
/// `None` means the axis did not snap; `Some` is the coordinate of the guide line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FreeSnap {
    pub x: Option<f64>,
    pub y: Option<f64>,
}

/// Direction for spatial focus and extremes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// Snaps one axis of a rectangle into alignment with candidate edges.
///
/// Returns the snapped start and the edge it aligned to, if any.
fn snap_axis(edges: &[f64], start: f64, len: f64) -> (f64, Option<f64>) {
    let mut best: Option<(f64, f64)> = None;

    for &edge in edges {
        // Align the dragged rectangle's start or end edge to this edge.
        for delta in [edge - start, edge - (start + len)] {
            if delta.abs() > SNAP_DISTANCE {
                continue;
            }
            if best.is_none_or(|(best_delta, _)| delta.abs() < best_delta.abs()) {
                best = Some((delta, edge));
            }
        }
    }

    match best {
        Some((delta, edge)) => (start + delta, Some(edge)),
        None => (start, None),
    }
}

/// Picks the nearest window in `dir` from `current`, over ocean geometry.
///
/// A candidate must lie beyond `current`'s edge in that direction (touching counts); among
/// those, the score prefers a small gap along the direction and, weighted twice as much,
/// alignment on the perpendicular axis. `exclude` skips the currently focused window.
fn pick_spatial<W: LayoutElement>(
    candidates: &[(W::Id, Rectangle<f64, Logical>)],
    current: Rectangle<f64, Logical>,
    dir: Direction,
    exclude: Option<&W::Id>,
) -> Option<W::Id> {
    let mut best: Option<(f64, &W::Id)> = None;

    for (id, rect) in candidates {
        if exclude == Some(id) {
            continue;
        }

        // Gap along the direction (negative when overlapping the current rect) and along the
        // perpendicular axis (zero when the rects overlap there).
        let (along, perp) = match dir {
            Direction::Left => (
                current.loc.x - (rect.loc.x + rect.size.w),
                axis_gap(
                    rect.loc.y,
                    rect.size.h,
                    current.loc.y,
                    current.size.h,
                ),
            ),
            Direction::Right => (
                rect.loc.x - (current.loc.x + current.size.w),
                axis_gap(
                    rect.loc.y,
                    rect.size.h,
                    current.loc.y,
                    current.size.h,
                ),
            ),
            Direction::Up => (
                current.loc.y - (rect.loc.y + rect.size.h),
                axis_gap(
                    rect.loc.x,
                    rect.size.w,
                    current.loc.x,
                    current.size.w,
                ),
            ),
            Direction::Down => (
                rect.loc.y - (current.loc.y + current.size.h),
                axis_gap(
                    rect.loc.x,
                    rect.size.w,
                    current.loc.x,
                    current.size.w,
                ),
            ),
        };

        if along < 0. {
            continue;
        }

        let score = along + 2. * perp;

        if best.is_none_or(|(best_score, _)| score < best_score) {
            best = Some((score, id));
        }
    }

    best.map(|(_, id)| id.clone())
}

/// Gap between two 1D spans, zero when they overlap.
fn axis_gap(a_start: f64, a_len: f64, b_start: f64, b_len: f64) -> f64 {
    (b_start - (a_start + a_len)).max(a_start - (b_start + b_len)).max(0.)
}

/// How far a view must shift along one axis to bring a span inside it, with a margin.
fn reveal_shift(start: f64, len: f64, view_start: f64, view_len: f64, margin: f64) -> f64 {
    let view_end = view_start + view_len;

    if start < view_start + margin {
        start - (view_start + margin)
    } else if start + len > view_end - margin {
        start + len - (view_end - margin)
    } else {
        0.
    }
}

/// Pointer needs to move this far to pull a window from the layout.
const INTERACTIVE_MOVE_START_THRESHOLD: f64 = 256. * 256.;

/// Opacity of interactively moved tiles targeting the scrolling layout.
const INTERACTIVE_MOVE_ALPHA: f64 = 0.75;

/// Amount of touchpad movement to toggle the overview.
const OVERVIEW_GESTURE_MOVEMENT: f64 = 300.;

const OVERVIEW_GESTURE_RUBBER_BAND: RubberBand = RubberBand {
    stiffness: 0.5,
    limit: 0.05,
};

/// Size-relative units.
pub struct SizeFrac;

europa_render_elements! {
    LayoutElementRenderElement<R> => {
        Wayland = WaylandSurfaceRenderElement<R>,
        SolidColor = SolidColorRenderElement,
        BackgroundEffect = BackgroundEffectElement,
    }
}

pub type LayoutElementRenderSnapshot =
    RenderSnapshot<BakedBuffer<TextureBuffer<GlesTexture>>, BakedBuffer<SolidColorBuffer>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizingMode {
    Normal,
    Maximized,
    Fullscreen,
}

pub trait LayoutElement {
    /// Type that can be used as a unique ID of this element.
    type Id: PartialEq + std::fmt::Debug + Clone;

    /// Unique ID of this element.
    fn id(&self) -> &Self::Id;

    /// Updates the config for the element.
    fn update_config(&mut self, blur_config: europa_config::Blur) {
        let _ = blur_config;
    }

    /// Visual size of the element.
    ///
    /// This is what the user would consider the size, i.e. excluding CSD shadows and whatnot.
    /// Corresponds to the Wayland window geometry size.
    fn size(&self) -> Size<i32, Logical>;

    /// Returns the location of the element's buffer relative to the element's visual geometry.
    ///
    /// I.e. if the element has CSD shadows, its buffer location will have negative coordinates.
    fn buf_loc(&self) -> Point<i32, Logical>;

    /// Checks whether a point is in the element's input region.
    ///
    /// The point is relative to the element's visual geometry.
    fn is_in_input_region(&self, point: Point<f64, Logical>) -> bool;

    /// Renders the element at the given visual location.
    ///
    /// The element should be rendered in such a way that its visual geometry ends up at the given
    /// location.
    fn render<R: EuropaRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayoutElementRenderElement<R>),
    ) {
        self.render_popups(ctx.r(), location, scale, alpha, xray_pos, push);
        self.render_normal(ctx.r(), location, scale, alpha, push);
    }

    /// Renders the non-popup parts of the element.
    fn render_normal<R: EuropaRenderer>(
        &self,
        ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
        push: &mut dyn FnMut(LayoutElementRenderElement<R>),
    ) {
        let _ = (ctx, location, scale, alpha, push);
    }

    /// Renders the popups of the element.
    fn render_popups<R: EuropaRenderer>(
        &self,
        ctx: RenderCtx<R>,
        location: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(LayoutElementRenderElement<R>),
    ) {
        let _ = (ctx, location, scale, alpha, xray_pos, push);
    }

    /// Renders the background effect behind the main surface of the element.
    #[allow(clippy::too_many_arguments)]
    fn render_background_effect(
        &self,
        _ctx: RenderCtx<GlesRenderer>,
        _geometry: Rectangle<f64, Logical>,
        _scale: f64,
        _clip_to_geometry: bool,
        _surface_anim_scale: Scale<f64>,
        _radius: CornerRadius,
        _xray_pos: XrayPos,
        _push: &mut dyn FnMut(BackgroundEffectElement),
    ) {
    }

    /// Requests the element to change its size.
    ///
    /// The size request is stored and will be continuously sent to the element on any further
    /// state changes.
    fn request_size(
        &mut self,
        size: Size<i32, Logical>,
        mode: SizingMode,
        animate: bool,
        transaction: Option<Transaction>,
    );

    /// Requests the element to change size once, clearing the request afterwards.
    fn request_size_once(&mut self, size: Size<i32, Logical>, animate: bool) {
        self.request_size(size, SizingMode::Normal, animate, None);
    }

    /// Whether the element is idle size-wise: no size request of ours is outstanding, and
    /// there is no interactive resize in flight.
    ///
    /// Free windows use this to decide whether to hand sizing back to the window itself.
    fn size_request_idle(&self) -> bool;


    fn min_size(&self) -> Size<i32, Logical>;
    fn max_size(&self) -> Size<i32, Logical>;
    fn is_wl_surface(&self, wl_surface: &WlSurface) -> bool;
    fn has_ssd(&self) -> bool;
    fn set_preferred_scale_transform(&self, scale: output::Scale, transform: Transform);
    fn output_enter(&self, output: &Output);
    fn output_leave(&self, output: &Output);
    fn set_offscreen_data(&self, data: Option<OffscreenData>);
    fn set_activated(&mut self, active: bool);
    fn set_active_in_column(&mut self, active: bool);
    fn set_floating(&mut self, floating: bool);
    fn set_bounds(&self, bounds: Size<i32, Logical>);
    fn is_ignoring_opacity_window_rule(&self) -> bool;

    fn is_urgent(&self) -> bool;

    fn configure_intent(&self) -> ConfigureIntent;
    fn send_pending_configure(&mut self);

    /// The element's current sizing mode.
    ///
    /// This will *not* switch immediately after a [`LayoutElement::request_size()`] call.
    fn sizing_mode(&self) -> SizingMode;

    /// The sizing mode that we're requesting the element to assume.
    ///
    /// This *will* switch immediately after a [`LayoutElement::request_size()`] call.
    fn pending_sizing_mode(&self) -> SizingMode;

    /// Size previously requested through [`LayoutElement::request_size()`].
    fn requested_size(&self) -> Option<Size<i32, Logical>>;

    /// Non-fullscreen size that we expect this window has or will shortly have.
    ///
    /// This can be different from [`requested_size()`](LayoutElement::requested_size()). For
    /// example, for floating windows this will generally return the current window size, rather
    /// than the last size that we requested, since we want floating windows to be able to change
    /// size freely. But not always: if we just requested a floating window to resize and it hasn't
    /// responded to it yet, this will return the newly requested size.
    ///
    /// This function should never return a 0 size component. `None` means there's no known
    /// expected size (for example, the window is fullscreen).
    ///
    /// The default impl is for testing only, it will not preserve the window's own size changes.
    fn expected_size(&self) -> Option<Size<i32, Logical>> {
        if self.sizing_mode().is_fullscreen() {
            return None;
        }

        let mut requested = self.requested_size().unwrap_or_default();
        let current = self.size();
        if requested.w == 0 {
            requested.w = current.w;
        }
        if requested.h == 0 {
            requested.h = current.h;
        }
        Some(requested)
    }

    fn is_windowed_fullscreen(&self) -> bool {
        false
    }
    fn is_pending_windowed_fullscreen(&self) -> bool {
        false
    }
    fn request_windowed_fullscreen(&mut self, value: bool) {
        let _ = value;
    }

    /// The effective geometry corner radius for this element.
    ///
    /// Returns zero when the element is in windowed fullscreen, since fullscreen windows have
    /// square corners.
    ///
    /// This method only handles windowed fullscreen and not maximized/real fullscreen. This is
    /// because windowed fullscreen is handled by the element itself, whereas other sizing modes
    /// are handled externally by the Tile, so the corner radius changes for those modes is also
    /// handled externally.
    fn geometry_corner_radius(&self) -> CornerRadius {
        let rules = self.rules();

        // When windows think they're fullscreen, they square their corners.
        //
        // However, if the user is clipping the window to geometry, they are likely going for
        // consistent corner radius, and want this radius to remain in windowed fullscreen.
        if self.is_windowed_fullscreen() && rules.clip_to_geometry != Some(true) {
            return CornerRadius::default();
        }

        rules.geometry_corner_radius.unwrap_or_default()
    }

    fn is_child_of(&self, parent: &Self) -> bool;

    fn rules(&self) -> &ResolvedWindowRules;

    /// Runs periodic clean-up tasks.
    fn refresh(&self);

    fn take_animation_snapshot(&mut self) -> Option<LayoutElementRenderSnapshot>;

    fn set_interactive_resize(&mut self, data: Option<InteractiveResizeData>);
    fn cancel_interactive_resize(&mut self);
    fn interactive_resize_data(&self) -> Option<InteractiveResizeData>;

    fn on_commit(&mut self, serial: Serial);
}

#[derive(Debug)]
pub struct Layout<W: LayoutElement> {
    /// Monitors and workspaes in the layout.
    monitor_set: MonitorSet<W>,
    /// Global storage for all islands (windows grouped into tiling strips).
    ///
    /// Monitors and the no-outputs state hold only id stacks into this storage.
    ocean: Ocean<W>,
    /// Whether the layout should draw as active.
    ///
    /// This normally indicates that the layout has keyboard focus, but not always. E.g. when the
    /// screenshot UI is open, it keeps the layout drawing as active.
    is_active: bool,
    /// Map from monitor name to id of its last active workspace.
    ///
    /// This data is stored upon monitor removal and is used to restore the active workspace when
    /// the monitor is reconnected.
    ///
    /// The workspace id does not necessarily point to a valid workspace. If it doesn't, then it is
    /// simply ignored.
    last_active_workspace_id: HashMap<String, WorkspaceId>,
    /// Ongoing interactive move.
    interactive_move: Option<InteractiveMoveState<W>>,
    /// Ongoing drag-and-drop operation.
    dnd: Option<DndData<W>>,
    /// Ongoing drag of a free window.
    free_drag: Option<FreeWindowDrag<W>>,
    /// Ongoing drag of a whole island.
    island_drag: Option<IslandDrag<W>>,
    /// Snap guides for the ongoing free drag, in ocean coordinates.
    free_snap: Option<FreeSnap>,
    /// Clock for driving animations.
    clock: Clock,
    /// Time that we last updated render elements for.
    update_render_elements_time: Duration,
    /// Whether the overview is open.
    ///
    /// This is a boolean flag that controls things like where input goes to. The actual animation
    /// is controlled by overview_progress.
    overview_open: bool,
    /// The overview zoom progress.
    overview_progress: Option<OverviewProgress>,
    /// Configurable properties of the layout.
    options: Rc<Options>,
}

#[derive(Debug)]
enum MonitorSet<W: LayoutElement> {
    /// At least one output is connected.
    Normal {
        /// Connected monitors.
        monitors: Vec<Monitor<W>>,
        /// Index of the primary monitor.
        primary_idx: usize,
        /// Index of the active monitor.
        active_monitor_idx: usize,
    },
    /// No outputs are connected, and these are the islands.
    NoOutputs {
        /// Stack of island ids shown while no outputs are connected.
        island_ids: Vec<IslandId>,
        /// Phantom data for the window type (windows live in the ocean).
        _phantom: std::marker::PhantomData<W>,
    },
}

impl<W: LayoutElement> MonitorSet<W> {
    /// Returns an iterator over mutable monitors.
    ///
    /// Lives here (not on Layout) so callers can borrow `monitor_set` and
    /// `ocean` on Layout disjointly.
    pub fn monitors_mut(&mut self) -> impl Iterator<Item = &mut Monitor<W>> + '_ {
        let monitors = if let MonitorSet::Normal { monitors, .. } = self {
            &mut monitors[..]
        } else {
            &mut [][..]
        };

        monitors.iter_mut()
    }

    pub fn active_monitor_mut(&mut self) -> Option<&mut Monitor<W>> {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = self
        else {
            return None;
        };

        Some(&mut monitors[*active_monitor_idx])
    }

    pub fn monitor_for_output_mut(&mut self, output: &Output) -> Option<&mut Monitor<W>> {
        self.monitors_mut().find(|mon| &mon.output == output)
    }

    pub fn monitor_for_output(&self, output: &Output) -> Option<&Monitor<W>> {
        let monitors = if let MonitorSet::Normal { monitors, .. } = self {
            &monitors[..]
        } else {
            &[][..]
        };

        monitors.iter().find(|mon| &mon.output == output)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Options {
    pub layout: europa_config::Layout,
    pub animations: europa_config::Animations,
    pub gestures: europa_config::Gestures,
    pub overview: europa_config::Overview,
    pub blur: europa_config::Blur,
    // Debug flags.
    pub disable_resize_throttling: bool,
    pub disable_transactions: bool,
    pub deactivate_unfocused_windows: bool,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
enum InteractiveMoveState<W: LayoutElement> {
    /// Initial rubberbanding; the window remains in the layout.
    Starting {
        /// The window we're moving.
        window_id: W::Id,
        /// Current pointer delta from the starting location.
        pointer_delta: Point<f64, Logical>,
        /// Pointer location within the visual window geometry as ratio from geometry size.
        ///
        /// This helps the pointer remain inside the window as it resizes.
        pointer_ratio_within_window: (f64, f64),
    },
    /// Moving; the window is no longer in the layout.
    Moving(InteractiveMoveData<W>),
}

#[derive(Debug)]
struct InteractiveMoveData<W: LayoutElement> {
    /// The window being moved.
    pub(self) tile: Tile<W>,
    /// Output where the window is currently located/rendered.
    pub(self) output: Output,
    /// Current pointer position within output.
    pub(self) pointer_pos_within_output: Point<f64, Logical>,
    /// Window column width.
    pub(self) width: ColumnWidth,
    /// Whether the window column was full-width.
    pub(self) is_full_width: bool,
    /// Whether the window targets the floating layout.
    pub(self) is_floating: bool,
    /// Pointer location within the visual window geometry as ratio from geometry size.
    ///
    /// This helps the pointer remain inside the window as it resizes.
    pub(self) pointer_ratio_within_window: (f64, f64),
    /// Config overrides for the output where the window is currently located.
    ///
    /// Cached here to be accessible while an output is removed.
    pub(self) output_config: Option<europa_config::LayoutPart>,
    /// Config overrides for the workspace where the window is currently located.
    ///
    /// To avoid sudden window changes when starting an interactive move, it will remember the
    /// config overrides for the workspace where the move originated from. As soon as the window
    /// moves over some different workspace though, this override will reset.
    pub(self) workspace_config: Option<(WorkspaceId, europa_config::LayoutPart)>,
}

#[derive(Debug)]
struct IslandDrag<W: LayoutElement> {
    /// The island being dragged.
    island_id: IslandId,
    /// Output the pointer is on.
    output: Output,
    /// Offset from the island's origin to the pointer, in ocean coordinates.
    grab_offset: Point<f64, Logical>,
    /// _Phantom data for the window type.
    _phantom: std::marker::PhantomData<W>,
}

/// Ongoing drag of a free window.
///
/// Free windows are not removed from the ocean while dragged (they have nowhere to be
/// inserted), so this only tracks the pointer's grab offset within the window.
#[derive(Debug)]
struct FreeWindowDrag<W: LayoutElement> {
    /// The window being dragged.
    window: W::Id,
    /// Output the pointer is on.
    output: Output,
    /// Offset from the window's ocean top-left to the pointer, in ocean coordinates.
    grab_offset: Point<f64, Logical>,
    /// Last pointer position, in ocean coordinates.
    ///
    /// Dropping uses this (not the window's centre) to pick where the window lands.
    pointer_ocean: Point<f64, Logical>,
    /// _Phantom data for the window type.
    _phantom: std::marker::PhantomData<W>,
}

#[derive(Debug)]
struct DndData<W: LayoutElement> {
    /// Output where the pointer is currently located.
    output: Output,
    /// Current pointer position within output.
    pointer_pos_within_output: Point<f64, Logical>,
    /// Ongoing DnD hold to activate something.
    hold: Option<DndHold<W>>,
}

#[derive(Debug)]
struct DndHold<W: LayoutElement> {
    /// Time when we started holding on the target.
    start_time: Duration,
    target: DndHoldTarget<W::Id>,
}

#[derive(Debug, PartialEq, Eq)]
enum DndHoldTarget<WindowId> {
    Window(WindowId),
    Workspace(WorkspaceId),
}

#[derive(Debug, Clone, Copy)]
pub struct InteractiveResizeData {
    pub(self) edges: ResizeEdge,
}

#[derive(Debug, Clone, Copy)]
pub enum ConfigureIntent {
    /// A configure is not needed (no changes to server pending state).
    NotNeeded,
    /// A configure is throttled (due to resizing too fast for example).
    Throttled,
    /// Can send the configure if it isn't throttled externally (only size changed).
    CanSend,
    /// Should send the configure regardless of external throttling (something other than size
    /// changed).
    ShouldSend,
}

/// Tile that was just removed from the layout.
pub struct RemovedTile<W: LayoutElement> {
    tile: Tile<W>,
    /// Width of the column the tile was in.
    width: ColumnWidth,
    /// Whether the column the tile was in was full-width.
    is_full_width: bool,
    /// Whether the tile was floating.
    is_floating: bool,
}

/// Whether to activate a newly added window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ActivateWindow {
    /// Activate unconditionally.
    Yes,
    /// Activate based on heuristics.
    #[default]
    Smart,
    /// Do not activate.
    No,
}

/// Where to put a newly added window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AddWindowTarget<'a, W: LayoutElement> {
    /// No particular preference.
    #[default]
    Auto,
    /// On this output.
    Output(&'a Output),
    /// On this workspace.
    Workspace(WorkspaceId),
    /// Next to this existing window.
    NextTo(&'a W::Id),
}

/// Type of the window hit from `window_under()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitType {
    /// The hit is within a window's input region and can be used for sending events to it.
    Input {
        /// Position of the window's buffer.
        win_pos: Point<f64, Logical>,
    },
    /// The hit can activate a window, but it is not in the input region so cannot send events.
    ///
    /// For example, this could be clicking on a tile border outside the window.
    Activate {
        /// Whether the hit was on the tab indicator.
        is_tab_indicator: bool,
    },
}

#[derive(Debug)]
enum OverviewProgress {
    Animation(Animation),
    Gesture(OverviewGesture),
    Open,
}

#[derive(Debug)]
struct OverviewGesture {
    tracker: SwipeTracker,
    /// Start point.
    start: f64,
    /// Current progress.
    value: f64,
}

/// Layer of windows to render.
#[derive(Clone, Copy)]
pub enum RenderLayer {
    Normal,
    /// Windows currently moving between workspaces.
    MovingBetweenWorkspaces,
}

impl SizingMode {
    #[must_use]
    pub fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }

    #[must_use]
    pub fn is_fullscreen(&self) -> bool {
        matches!(self, Self::Fullscreen)
    }

    #[must_use]
    pub fn is_maximized(&self) -> bool {
        matches!(self, Self::Maximized)
    }
}

impl<W: LayoutElement> InteractiveMoveState<W> {
    fn moving(&self) -> Option<&InteractiveMoveData<W>> {
        match self {
            InteractiveMoveState::Moving(move_) => Some(move_),
            _ => None,
        }
    }

    fn moving_mut(&mut self) -> Option<&mut InteractiveMoveData<W>> {
        match self {
            InteractiveMoveState::Moving(move_) => Some(move_),
            _ => None,
        }
    }
}

impl<W: LayoutElement> InteractiveMoveData<W> {
    fn tile_render_location(&self, zoom: f64) -> Point<f64, Logical> {
        let scale = Scale::from(self.output.current_scale().fractional_scale());
        let window_size = self.tile.window_size();
        let pointer_offset_within_window = Point::from((
            window_size.w * self.pointer_ratio_within_window.0,
            window_size.h * self.pointer_ratio_within_window.1,
        ));
        let pos = self.pointer_pos_within_output
            - (pointer_offset_within_window + self.tile.window_loc() - self.tile.render_offset())
                .upscale(zoom);
        // Round to physical pixels.
        pos.to_physical_precise_round(scale).to_logical(scale)
    }
}

impl ActivateWindow {
    pub fn map_smart(self, f: impl FnOnce() -> bool) -> bool {
        match self {
            ActivateWindow::Yes => true,
            ActivateWindow::Smart => f(),
            ActivateWindow::No => false,
        }
    }
}

impl HitType {
    /// Scales the hit's window position, for hits taken in a zoomed space.
    pub fn scale_win_pos(mut self, zoom: f64) -> Self {
        match &mut self {
            HitType::Input { win_pos } => *win_pos = win_pos.upscale(zoom),
            HitType::Activate { .. } => (),
        }
        self
    }

    pub fn offset_win_pos(mut self, offset: Point<f64, Logical>) -> Self {
        match &mut self {
            HitType::Input { win_pos } => *win_pos += offset,
            HitType::Activate { .. } => (),
        }
        self
    }

    pub fn hit_tile<W: LayoutElement>(
        tile: &Tile<W>,
        tile_pos: Point<f64, Logical>,
        point: Point<f64, Logical>,
    ) -> Option<(&W, Self)> {
        let pos_within_tile = point - tile_pos;
        tile.hit(pos_within_tile)
            .map(|hit| (tile.window(), hit.offset_win_pos(tile_pos)))
    }

    pub fn to_activate(self) -> Self {
        match self {
            HitType::Input { .. } => HitType::Activate {
                is_tab_indicator: false,
            },
            HitType::Activate { .. } => self,
        }
    }
}

impl Options {
    fn from_config(config: &Config) -> Self {
        Self {
            layout: config.layout.clone(),
            animations: config.animations.clone(),
            gestures: config.gestures,
            overview: config.overview,
            blur: config.blur,
            disable_resize_throttling: config.debug.disable_resize_throttling,
            disable_transactions: config.debug.disable_transactions,
            deactivate_unfocused_windows: config.debug.deactivate_unfocused_windows,
        }
    }

    fn with_merged_layout(mut self, part: Option<&europa_config::LayoutPart>) -> Self {
        if let Some(part) = part {
            self.layout.merge_with(part);
        }
        self
    }

    fn adjusted_for_scale(mut self, scale: f64) -> Self {
        self.layout.gaps = round_logical_in_physical_max1(scale, self.layout.gaps);
        self
    }
}

impl OverviewProgress {
    fn value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.value(),
            OverviewProgress::Gesture(gesture) => gesture.value,
            OverviewProgress::Open => 1.,
        }
    }

    fn is_animation(&self) -> bool {
        matches!(self, OverviewProgress::Animation(_))
    }
}

impl RenderLayer {
    /// Returns `true` if the render layer is [`Normal`].
    ///
    /// [`Normal`]: RenderLayer::Normal
    #[must_use]
    pub fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }
}

impl<W: LayoutElement> Layout<W> {
    pub fn new(clock: Clock, config: &Config) -> Self {
        Self::with_options_and_workspaces(clock, config, Options::from_config(config))
    }

    pub fn with_options(clock: Clock, options: Options) -> Self {
        Self {
            monitor_set: MonitorSet::NoOutputs {
                island_ids: vec![],
                _phantom: std::marker::PhantomData,
            },
            ocean: Ocean::new(),
            is_active: true,
            last_active_workspace_id: HashMap::new(),
            interactive_move: None,
            free_drag: None,
            island_drag: None,
            free_snap: None,
            dnd: None,
            clock,
            update_render_elements_time: Duration::ZERO,
            overview_open: false,
            overview_progress: None,
            options: Rc::new(options),
        }
    }

    fn with_options_and_workspaces(clock: Clock, config: &Config, options: Options) -> Self {
        let opts = Rc::new(options);

        // Islands are shared ocean objects. Named workspaces become islands laid out in a row
        // in config order; with none configured there is a single island by default.
        let mut ocean = Ocean::new();

        let island_ids: Vec<IslandId> = if config.workspaces.is_empty() {
            let ws = Workspace::new_with_config_no_outputs(None, clock.clone(), opts.clone());
            vec![ocean.insert(Island::new(ws))]
        } else {
            let mut ids = Vec::new();
            let mut x = 0.;

            for ws_config in &config.workspaces {
                let ws = Workspace::new_with_config_no_outputs(
                    Some(ws_config.clone()),
                    clock.clone(),
                    opts.clone(),
                );
                let size = ws.view_size();

                let mut island = Island::new(ws);
                island.origin = Point::from((x, 0.));
                ids.push(ocean.insert(island));

                // Islands sit side by side, with the same gap niri leaves between them.
                x += size.w * 1.1;
            }

            ids
        };

        Self {
            monitor_set: MonitorSet::NoOutputs {
                island_ids,
                _phantom: std::marker::PhantomData,
            },
            ocean,
            is_active: true,
            last_active_workspace_id: HashMap::new(),
            interactive_move: None,
            free_drag: None,
            island_drag: None,
            free_snap: None,
            dnd: None,
            clock,
            update_render_elements_time: Duration::ZERO,
            overview_open: false,
            overview_progress: None,
            options: opts,
        }
    }

    pub fn add_output(&mut self, output: Output, layout_config: Option<LayoutPart>) {
        // Islands are shared: a new monitor joins every island in ocean order, so all cameras
        // start out looking at the same space. The first monitor creates the default island.
        if self.ocean.iter().next().is_none() {
            self.add_island_at(Point::from((0., 0.)), None);
        }

        let island_ids: Vec<IslandId> = self.ocean.iter().map(|island| island.id()).collect();

        self.monitor_set = match mem::take(&mut self.monitor_set) {
            MonitorSet::Normal {
                mut monitors,
                primary_idx,
                active_monitor_idx,
            } => {
                let ws_id_to_activate = self.last_active_workspace_id.remove(&output.name());

                let mut monitor = Monitor::new(
                    output,
                    &mut self.ocean,
                    island_ids,
                    ws_id_to_activate,
                    self.clock.clone(),
                    self.options.clone(),
                    layout_config,
                );
                monitor.overview_open = self.overview_open;
                monitor.set_overview_progress(self.overview_progress.as_ref());
                monitors.push(monitor);

                MonitorSet::Normal {
                    monitors,
                    primary_idx,
                    active_monitor_idx,
                }
            }
            MonitorSet::NoOutputs { .. } => {
                // Islands are shared: the new monitor joins every island in the ocean, not the
                // list that was parked while there were no outputs.
                let ws_id_to_activate = self.last_active_workspace_id.remove(&output.name());

                let mut monitor = Monitor::new(
                    output,
                    &mut self.ocean,
                    island_ids,
                    ws_id_to_activate,
                    self.clock.clone(),
                    self.options.clone(),
                    layout_config,
                );
                monitor.overview_open = self.overview_open;
                monitor.set_overview_progress(self.overview_progress.as_ref());

                MonitorSet::Normal {
                    monitors: vec![monitor],
                    primary_idx: 0,
                    active_monitor_idx: 0,
                }
            }
        };

        self.sync_view_orders();
    }


    pub fn remove_output(&mut self, output: &Output) {
        self.monitor_set = match mem::take(&mut self.monitor_set) {
            MonitorSet::Normal {
                mut monitors,
                mut primary_idx,
                mut active_monitor_idx,
            } => {
                let idx = monitors
                    .iter()
                    .position(|mon| &mon.output == output)
                    .expect("trying to remove non-existing output");
                let monitor = monitors.remove(idx);

                self.last_active_workspace_id.insert(
                    monitor.output_name().clone(),
                    monitor.island_ids[monitor.active_workspace_idx],
                );

                // Islands stay in the ocean: they are shared objects, not the monitor's.
                let island_ids = monitor.into_island_ids(&mut self.ocean);

                if monitors.is_empty() {
                    // Removed the last monitor.

                    for &id in &island_ids {
                        // Reset base options to layout ones.
                        if let Some(ws) = self.ocean.workspace_mut(id) {
                            ws.update_config(self.options.clone());
                        }
                    }

                    MonitorSet::NoOutputs {
                        island_ids,
                        _phantom: std::marker::PhantomData,
                    }
                } else {
                    if primary_idx >= idx {
                        // Update primary_idx to either still point at the same monitor, or at some
                        // other monitor if the primary has been removed.
                        primary_idx = primary_idx.saturating_sub(1);
                    }
                    if active_monitor_idx >= idx {
                        // Update active_monitor_idx to either still point at the same monitor, or
                        // at some other monitor if the active monitor has
                        // been removed.
                        active_monitor_idx = active_monitor_idx.saturating_sub(1);
                    }

                    MonitorSet::Normal {
                        monitors,
                        primary_idx,
                        active_monitor_idx,
                    }
                }
            }
            MonitorSet::NoOutputs { .. } => {
                panic!("tried to remove output when there were already none")
            }
        };

        self.sync_view_orders();
    }

    pub fn add_column_by_idx(
        &mut self,
        monitor_idx: usize,
        workspace_idx: usize,
        column: Column<W>,
        activate: bool,
    ) {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        else {
            panic!()
        };

        monitors[monitor_idx].add_column(&mut self.ocean, workspace_idx, column, activate, None);

        if activate {
            *active_monitor_idx = monitor_idx;
        }
    }

    /// Adds a new window to the layout.
    ///
    /// Returns an output that the window was added to, if there were any outputs.
    #[allow(clippy::too_many_arguments)]
    pub fn add_window(
        &mut self,
        window: W,
        target: AddWindowTarget<W>,
        width: Option<PresetSize>,
        height: Option<PresetSize>,
        is_full_width: bool,
        is_floating: bool,
        activate: ActivateWindow,
    ) -> Option<&Output> {
        let scrolling_height = height.map(SizeChange::from);
        let id = window.id().clone();

        match &mut self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => {
                let (mon_idx, target) = match target {
                    AddWindowTarget::Auto => (*active_monitor_idx, MonitorAddWindowTarget::Auto),
                    AddWindowTarget::Output(output) => {
                        let mon_idx = monitors
                            .iter()
                            .position(|mon| mon.output == *output)
                            .unwrap();

                        (mon_idx, MonitorAddWindowTarget::Auto)
                    }
                    AddWindowTarget::Workspace(ws_id) => {
                        let mon_idx = monitors.iter().position(|mon| mon.has_ws(ws_id)).unwrap();

                        (
                            mon_idx,
                            MonitorAddWindowTarget::Workspace {
                                id: ws_id,
                                column_idx: None,
                            },
                        )
                    }
                    AddWindowTarget::NextTo(next_to) => {
                        if let Some(output) = self
                            .interactive_move
                            .as_ref()
                            .and_then(|move_| {
                                if let InteractiveMoveState::Moving(move_) = move_ {
                                    Some(move_)
                                } else {
                                    None
                                }
                            })
                            .filter(|move_| next_to == move_.tile.window().id())
                            .map(|move_| move_.output.clone())
                        {
                            // The next_to window is being interactively moved.
                            let mon_idx = monitors
                                .iter()
                                .position(|mon| mon.output == output)
                                .unwrap_or(*active_monitor_idx);

                            (mon_idx, MonitorAddWindowTarget::Auto)
                        } else {
                            let mon_idx = monitors
                                .iter()
                                .position(|mon| {
                                    mon.island_ids.iter().any(|&id| {
                                        self.ocean
                                            .workspace(id)
                                            .expect("island missing from ocean")
                                            .has_window(next_to)
                                    })
                                })
                                .unwrap();
                            (mon_idx, MonitorAddWindowTarget::NextTo(next_to))
                        }
                    }
                };
                let mon = &mut monitors[mon_idx];

                let (ws_idx, _) = mon.resolve_add_window_target(&self.ocean, target);

                if is_floating {
                    // Floating means free: the window opens on the ocean, placed by its rules
                    // relative to this monitor's view.
                    let ws = self
                        .ocean
                        .workspace(mon.island_ids[ws_idx])
                        .expect("island missing from ocean");
                    let tile = ws.make_tile(window);
                    let rules = tile.window().rules().clone();
                    let size = tile.tile_size();

                    let pos = self.ocean.free().new_window_position(&rules, size);
                    let origin = mon.camera_home_ocean(&self.ocean) + mon.camera.pan;

                    self.ocean
                        .free_mut()
                        .add_tile(tile, origin + pos, activate != ActivateWindow::No);

                    if activate.map_smart(|| false) {
                        *active_monitor_idx = mon_idx;
                    }

                    return Some(&mon.output);
                }
                let ws = self
                    .ocean
                    .workspace(mon.island_ids[ws_idx])
                    .expect("island missing from ocean");
                let scrolling_width = ws.resolve_scrolling_width(&window, width);

                mon.add_window(
                    &mut self.ocean,
                    window,
                    target,
                    activate,
                    scrolling_width,
                    is_full_width,
                    is_floating,
                );

                if activate.map_smart(|| false) {
                    *active_monitor_idx = mon_idx;
                }

                // Set the default height for scrolling windows.
                if !is_floating {
                    if let Some(change) = scrolling_height {
                        let ws_id = mon
                            .island_ids
                            .iter()
                            .copied()
                            .find(|&ws_id| {
                                self.ocean
                                    .workspace(ws_id)
                                    .expect("island missing from ocean")
                                    .has_window(&id)
                            })
                            .unwrap();
                        let ws = self
                            .ocean
                            .workspace_mut(ws_id)
                            .expect("island missing from ocean");
                        ws.set_window_height(Some(&id), change);
                    }
                }

                Some(&mon.output)
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                let (ws_idx, target) = match target {
                    AddWindowTarget::Auto => {
                        if island_ids.is_empty() {
                            let ws = Workspace::new_no_outputs(
                                self.clock.clone(),
                                self.options.clone(),
                            );
                            island_ids.push(self.ocean.insert(Island::new(ws)));
                        }

                        (0, WorkspaceAddWindowTarget::Auto)
                    }
                    AddWindowTarget::Output(_) => panic!(),
                    AddWindowTarget::Workspace(ws_id) => {
                        let ws_idx = island_ids.iter().position(|&id| id == ws_id).unwrap();
                        (ws_idx, WorkspaceAddWindowTarget::Auto)
                    }
                    AddWindowTarget::NextTo(next_to) => {
                        if self
                            .interactive_move
                            .as_ref()
                            .and_then(|move_| {
                                if let InteractiveMoveState::Moving(move_) = move_ {
                                    Some(move_)
                                } else {
                                    None
                                }
                            })
                            .filter(|move_| next_to == move_.tile.window().id())
                            .is_some()
                        {
                            // The next_to window is being interactively moved. If there are no
                            // other windows, we may have no workspaces at all.
                            if island_ids.is_empty() {
                                let ws = Workspace::new_no_outputs(
                                    self.clock.clone(),
                                    self.options.clone(),
                                );
                                island_ids.push(self.ocean.insert(Island::new(ws)));
                            }

                            (0, WorkspaceAddWindowTarget::Auto)
                        } else {
                            let ws_idx = island_ids
                                .iter()
                                .position(|&id| {
                                    self.ocean
                                        .workspace(id)
                                        .expect("island missing from ocean")
                                        .has_window(next_to)
                                })
                                .unwrap();
                            (ws_idx, WorkspaceAddWindowTarget::NextTo(next_to))
                        }
                    }
                };
                let ws = self
                    .ocean
                    .workspace_mut(island_ids[ws_idx])
                    .expect("island missing from ocean");

                let scrolling_width = ws.resolve_scrolling_width(&window, width);

                let tile = ws.make_tile(window);
                ws.add_tile(
                    tile,
                    target,
                    activate,
                    scrolling_width,
                    is_full_width,
                    is_floating,
                    None,
                );

                // Set the default height for scrolling windows.
                if !is_floating {
                    if let Some(change) = scrolling_height {
                        ws.set_window_height(Some(&id), change);
                    }
                }

                None
            }
        }
    }

    pub fn remove_window(
        &mut self,
        window: &W::Id,
        transaction: Transaction,
    ) -> Option<RemovedTile<W>> {
        if let Some(state) = &self.interactive_move {
            match state {
                InteractiveMoveState::Starting { window_id, .. } => {
                    if window_id == window {
                        self.interactive_move_end(window);
                    }
                }
                InteractiveMoveState::Moving(move_) => {
                    if move_.tile.window().id() == window {
                        let Some(InteractiveMoveState::Moving(move_)) =
                            self.interactive_move.take()
                        else {
                            unreachable!()
                        };

                        for mon in self.monitor_set.monitors_mut() {
                            mon.dnd_scroll_gesture_end();
                        }

                        // Unlock the view on the workspaces.
                        for ws in self.workspaces_mut() {
                            ws.dnd_scroll_gesture_end();
                        }

                        return Some(RemovedTile {
                            tile: move_.tile,
                            width: move_.width,
                            is_full_width: move_.is_full_width,
                            is_floating: false,
                        });
                    }
                }
            }
        }

        // Free windows live on the ocean, not in any island.
        if self.ocean.free().has_window(window) {
            let tile = self
                .ocean
                .free_mut()
                .remove_tile(window)
                .expect("window vanished between passes");

            return Some(RemovedTile {
                tile,
                // Not in a column; these only matter when re-adding to an island.
                width: ColumnWidth::Proportion(1.),
                is_full_width: false,
                is_floating: true,
            });
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for (idx, &id) in mon.island_ids.iter().enumerate() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            let removed = ws.remove_tile(window, transaction);

                            // Clean up empty workspaces that are not active and not last.
                            if !ws.has_windows_or_name()
                                && idx != mon.active_workspace_idx
                                && idx != mon.island_ids.len() - 1
                                && mon.workspace_switch.is_none()
                            {
                                mon.island_ids.remove(idx);
                                self.ocean.remove(id);

                                if idx < mon.active_workspace_idx {
                                    mon.active_workspace_idx -= 1;
                                }
                            }

                            // Special case handling when empty_workspace_above_first is set and all
                            // workspaces are empty.
                            if mon.options.layout.empty_workspace_above_first
                                && mon.island_ids.len() == 2
                                && mon.workspace_switch.is_none()
                            {
                                assert!(!self
                                    .ocean
                                    .workspace(mon.island_ids[0])
                                    .expect("island missing from ocean")
                                    .has_windows_or_name());
                                assert!(!self
                                    .ocean
                                    .workspace(mon.island_ids[1])
                                    .expect("island missing from ocean")
                                    .has_windows_or_name());
                                let id = mon.island_ids.remove(1);
                                self.ocean.remove(id);
                                mon.active_workspace_idx = 0;
                            }
                            return Some(removed);
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for (idx, &id) in island_ids.iter().enumerate() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        let removed = ws.remove_tile(window, transaction);

                        // Clean up empty workspaces.
                        if !ws.has_windows_or_name() {
                            island_ids.remove(idx);
                            self.ocean.remove(id);
                        }

                        return Some(removed);
                    }
                }
            }
        }

        None
    }

    pub fn descendants_added(&mut self, id: &W::Id) -> bool {
        if self.ocean.free_mut().descendants_added(id) {
            return true;
        }

        for ws in self.workspaces_mut() {
            if ws.descendants_added(id) {
                return true;
            }
        }

        false
    }

    pub fn update_window(&mut self, window: &W::Id, serial: Option<Serial>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if move_.tile.window().id() == window {
                // Do this before calling update_window() so it can get up-to-date info.
                if let Some(serial) = serial {
                    move_.tile.window_mut().on_commit(serial);
                }

                move_.tile.update_window();
                return;
            }
        }

        if let Some(tile) = self.ocean.free_mut().tile_mut(window) {
            // Do this before calling update_window() so it can get up-to-date info.
            if let Some(serial) = serial {
                tile.window_mut().on_commit(serial);
            }

            tile.update_window();
            return;
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            ws.update_window(window, serial);
                            return;
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        if let Some(ws) = self.ocean.workspace_mut(id) {
                            ws.update_window(window, serial);
                        }
                        return;
                    }
                }
            }
        }
    }

    pub fn find_workspace_by_id(&self, id: WorkspaceId) -> Option<(usize, &Workspace<W>)> {
        match &self.monitor_set {
            MonitorSet::Normal { ref monitors, .. } => {
                for mon in monitors {
                    if let Some(index) = mon.idx_of_ws(id) {
                        let workspace = self
                            .ocean
                            .workspace(mon.island_ids[index])
                            .expect("island missing from ocean");
                        return Some((index, workspace));
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                if let Some((index, &id)) = island_ids.iter().enumerate().find(|(_, &id)| id == id) {
                    let workspace = self.ocean.workspace(id).expect("island missing from ocean");
                    return Some((index, workspace));
                }
            }
        }

        None
    }

    pub fn find_workspace_by_name(&self, workspace_name: &str) -> Option<(usize, &Workspace<W>)> {
        match &self.monitor_set {
            MonitorSet::Normal { ref monitors, .. } => {
                for mon in monitors {
                    if let Some((index, &id)) = mon
                        .island_ids
                        .iter()
                        .enumerate()
                        .find(|(_, &id)| {
                            self.ocean
                                .workspace(id)
                                .expect("island missing from ocean")
                                .name
                                .as_ref()
                                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
                        })
                    {
                        let workspace = self.ocean.workspace(id).expect("island missing from ocean");
                        return Some((index, workspace));
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                if let Some((index, &id)) = island_ids.iter().enumerate().find(|(_, &id)| {
                    self.ocean
                        .workspace(id)
                        .expect("island missing from ocean")
                        .name
                        .as_ref()
                        .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
                }) {
                    let workspace = self.ocean.workspace(id).expect("island missing from ocean");
                    return Some((index, workspace));
                }
            }
        }

        None
    }

    pub fn find_workspace_by_ref(
        &mut self,
        reference: WorkspaceReference,
    ) -> Option<&mut Workspace<W>> {
        if let WorkspaceReference::Index(index) = reference {
            let id = self.monitor_set.active_monitor_mut().and_then(|m| {
                let index = index.saturating_sub(1) as usize;
                m.island_ids.get(index).copied()
            });
            id.and_then(|id| self.ocean.workspace_mut(id))
        } else {
            self.workspaces_mut().find(|ws| match &reference {
                WorkspaceReference::Name(ref_name) => ws
                    .name
                    .as_ref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(ref_name)),
                WorkspaceReference::Id(id) => ws.id().get() == *id,
                WorkspaceReference::Index(_) => unreachable!(),
            })
        }
    }

    pub fn unname_workspace(&mut self, workspace_name: &str) {
        self.unname_workspace_by_ref(WorkspaceReference::Name(workspace_name.into()));
    }

    pub fn unname_workspace_by_ref(&mut self, reference: WorkspaceReference) {
        let id = self.find_workspace_by_ref(reference).map(|ws| ws.id());
        if let Some(id) = id {
            self.unname_workspace_by_id(id);
        }
    }

    pub fn unname_workspace_by_id(&mut self, id: WorkspaceId) {
        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    if mon.unname_workspace(&mut self.ocean, id) {
                        return;
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for (idx, &ws_id) in island_ids.iter().enumerate() {
                    if ws_id == id {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        ws.unname();

                        // Clean up empty workspaces.
                        if !ws.has_windows() {
                            island_ids.remove(idx);
                            self.ocean.remove(id);
                        }

                        return;
                    }
                }
            }
        }
    }

    pub fn find_window_and_output(&self, wl_surface: &WlSurface) -> Option<(&W, Option<&Output>)> {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().is_wl_surface(wl_surface) {
                return Some((move_.tile.window(), Some(&move_.output)));
            }
        }

        if let Some(window) = self.ocean.free().find_wl_surface(wl_surface) {
            return Some((window, None));
        }

        match &self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace(id)
                            .expect("island missing from ocean");
                        if let Some(window) = ws.find_wl_surface(wl_surface) {
                            return Some((window, Some(&mon.output)));
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace(id)
                        .expect("island missing from ocean");
                    if let Some(window) = ws.find_wl_surface(wl_surface) {
                        return Some((window, None));
                    }
                }
            }
        }

        None
    }

    pub fn find_window_and_output_mut(
        &mut self,
        wl_surface: &WlSurface,
    ) -> Option<(&mut W, Option<&Output>)> {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if move_.tile.window().is_wl_surface(wl_surface) {
                return Some((move_.tile.window_mut(), Some(&move_.output)));
            }
        }

        if self.ocean.free().find_wl_surface(wl_surface).is_some() {
            let window = self
                .ocean
                .free_mut()
                .find_wl_surface_mut(wl_surface)
                .expect("window vanished between passes");
            return Some((window, None));
        }

        // Find the island (and monitor) containing the surface with a shared pass,
        // then re-borrow ocean mutably: keeps the two returned refs disjoint.
        let (island_id, mon_idx) = match &self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors
                .iter()
                .enumerate()
                .find_map(|(i, mon)| {
                    mon.island_ids
                        .iter()
                        .copied()
                        .find(|&id| {
                            self.ocean
                                .workspace(id)
                                .is_some_and(|ws| ws.find_wl_surface(wl_surface).is_some())
                        })
                        .map(|id| (id, Some(i)))
                })?,
            MonitorSet::NoOutputs { island_ids, .. } => {
                let id = island_ids.iter().copied().find(|&id| {
                    self.ocean
                        .workspace(id)
                        .is_some_and(|ws| ws.find_wl_surface(wl_surface).is_some())
                })?;
                (id, None)
            }
        };

        let window = self
            .ocean
            .workspace_mut(island_id)?
            .find_wl_surface_mut(wl_surface)?;
        let output = match mon_idx {
            Some(i) => match &self.monitor_set {
                MonitorSet::Normal { monitors, .. } => Some(&monitors[i].output),
                _ => None,
            },
            None => None,
        };
        Some((window, output))
    }

    /// Computes the window-geometry-relative target rect for popup unconstraining.
    ///
    /// We will try to fit popups inside this rect.
    pub fn popup_target_rect(&self, window: &W::Id) -> Rectangle<f64, Logical> {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                // Follow the scrolling layout logic and fit the popup horizontally within the
                // window geometry.
                let width = move_.tile.window_size().w;
                let height = output_size(&move_.output).h;
                let mut target = Rectangle::from_size(Size::from((width, height)));
                // FIXME: ideally this shouldn't include the tile render offset, but the code
                // duplication would be a bit annoying for this edge case.
                target.loc.y -= move_.tile_render_location(1.).y;
                target.loc.y -= move_.tile.window_loc().y;
                return target;
            }
        }

        self.workspaces()
            .find_map(|(_, _, ws)| ws.popup_target_rect(window))
            .unwrap()
    }

    pub fn update_output_size(&mut self, output: &Output) {
        let _span = tracy_client::span!("Layout::update_output_size");

        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            error!("monitor missing in update_output_size()");
            return;
        };

        mon.update_output_size(&mut self.ocean);

        self.sync_view_orders();
    }

    pub fn scroll_amount_to_activate(&self, window: &W::Id) -> f64 {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return 0.;
            }
        }

        for mon in self.monitors() {
            for &id in mon.island_ids.iter() {
                let ws = self
                    .ocean
                    .workspace(id)
                    .expect("island missing from ocean");
                if ws.has_window(window) {
                    return ws.scroll_amount_to_activate(window);
                }
            }
        }

        0.
    }

    pub fn should_trigger_focus_follows_mouse_on(&self, window: &W::Id) -> bool {
        // During an animation, it's easy to trigger focus-follows-mouse on the previous workspace,
        // especially when clicking to switch workspace on a bar of some kind. This cancels the
        // workspace switch, which is annoying and not intended.
        //
        // This function allows focus-follows-mouse to trigger only on the animation target
        // workspace.
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return true;
            }
        }

        let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
            return true;
        };

        let (mon, ws_idx) = monitors
            .iter()
            .find_map(|mon| {
                mon.island_ids
                    .iter()
                    .position(|&id| {
                        self.ocean
                            .workspace(id)
                            .expect("island missing from ocean")
                            .has_window(window)
                    })
                    .map(|ws_idx| (mon, ws_idx))
            })
            .unwrap();

        // During a gesture, focus-follows-mouse does not cause any unintended workspace switches.
        if let Some(WorkspaceSwitch::Gesture(_)) = mon.workspace_switch {
            return true;
        }

        ws_idx == mon.active_workspace_idx
    }

    pub fn activate_window(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        // Free windows focus independently of any island; the island keeps its own active
        // window, so focus falls back to it when the free window goes away.
        if self.ocean.free_mut().activate_window(window) {
            return;
        }

        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        else {
            return;
        };

        for (monitor_idx, mon) in monitors.iter_mut().enumerate() {
            for (workspace_idx, &id) in mon.island_ids.iter().enumerate() {
                let ws = self
                    .ocean
                    .workspace_mut(id)
                    .expect("island missing from ocean");
                if ws.activate_window(window) {
                    *active_monitor_idx = monitor_idx;

                    // If currently in the middle of a vertical swipe between the target workspace
                    // and some other, don't switch the workspace.
                    match &mon.workspace_switch {
                        Some(WorkspaceSwitch::Gesture(gesture))
                            if gesture.current_idx.floor() == workspace_idx as f64
                                || gesture.current_idx.ceil() == workspace_idx as f64 => {}
                        _ => mon.switch_workspace(workspace_idx),
                    }

                    // Focusing an island window drops focus from any free window.
                    self.ocean.free_mut().clear_active_window();

                    return;
                }
            }
        }
    }

    pub fn activate_window_without_raising(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        else {
            return;
        };

        for (monitor_idx, mon) in monitors.iter_mut().enumerate() {
            for (workspace_idx, &id) in mon.island_ids.iter().enumerate() {
                let ws = self
                    .ocean
                    .workspace_mut(id)
                    .expect("island missing from ocean");
                if ws.activate_window_without_raising(window) {
                    *active_monitor_idx = monitor_idx;

                    // If currently in the middle of a vertical swipe between the target workspace
                    // and some other, don't switch the workspace.
                    match &mon.workspace_switch {
                        Some(WorkspaceSwitch::Gesture(gesture))
                            if gesture.current_idx.floor() == workspace_idx as f64
                                || gesture.current_idx.ceil() == workspace_idx as f64 => {}
                        _ => mon.switch_workspace(workspace_idx),
                    }

                    // Focusing an island window drops focus from any free window.
                    self.ocean.free_mut().clear_active_window();

                    return;
                }
            }
        }
    }

    pub fn active_output(&self) -> Option<&Output> {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return None;
        };

        Some(&monitors[*active_monitor_idx].output)
    }

    pub fn active_workspace(&self) -> Option<&Workspace<W>> {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return None;
        };

        let mon = &monitors[*active_monitor_idx];
        self.ocean.workspace(mon.island_ids[mon.active_workspace_idx])
    }

    pub fn active_workspace_mut(&mut self) -> Option<&mut Workspace<W>> {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return None;
        };

        let mon = &monitors[*active_monitor_idx];
        let id = mon.island_ids[mon.active_workspace_idx];
        self.ocean.workspace_mut(id)
    }

    pub fn windows_for_output(&self, output: &Output) -> impl Iterator<Item = &W> + '_ {
        let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
            panic!()
        };

        let moving_window = self
            .interactive_move
            .as_ref()
            .and_then(|x| x.moving())
            .filter(|move_| move_.output == *output)
            .map(|move_| move_.tile.window())
            .into_iter();

        let mon = monitors.iter().find(|mon| &mon.output == output).unwrap();
        let ocean = &self.ocean;
        let mon_windows = mon
            .island_ids
            .iter()
            .filter_map(move |&id| ocean.workspace(id))
            .flat_map(|ws| ws.windows());

        moving_window.chain(mon_windows)
    }

    pub fn windows_for_output_mut(&mut self, output: &Output) -> impl Iterator<Item = &mut W> + '_ {
        // Collect the island ids belonging to this output's monitor, then iterate
        // ocean mutably and filter: ocean order rather than stack order, which is
        // fine for the callers (activate/update-all).
        let ids: Vec<IslandId> = {
            let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
                panic!()
            };
            let mon = monitors.iter().find(|mon| &mon.output == output).unwrap();
            mon.island_ids.clone()
        };

        let moving_window = self
            .interactive_move
            .as_mut()
            .and_then(|x| x.moving_mut())
            .filter(|move_| move_.output == *output)
            .map(|move_| move_.tile.window_mut())
            .into_iter();

        let mon_windows = self
            .ocean
            .iter_mut()
            .filter(move |island| ids.contains(&island.id()))
            .flat_map(|island| island.workspace.windows_mut());

        moving_window.chain(mon_windows)
    }

    pub fn with_windows(
        &self,
        mut f: impl FnMut(&W, Option<&Output>, Option<WorkspaceId>, WindowLayout),
    ) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            // We don't fill any positions for interactively moved windows.
            let layout = move_.tile.ipc_layout_template();
            f(move_.tile.window(), Some(&move_.output), None, layout);
        }

        // Free windows: no output, no island; position is their ocean-absolute top-left.
        for (tile, layout) in self.ocean.free().tiles_with_ipc_layouts() {
            f(tile.window(), None, None, layout);
        }

        match &self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace(id)
                            .expect("island missing from ocean");
                        for (tile, layout) in ws.tiles_with_ipc_layouts() {
                            f(tile.window(), Some(&mon.output), Some(ws.id()), layout);
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace(id)
                        .expect("island missing from ocean");
                    for (tile, layout) in ws.tiles_with_ipc_layouts() {
                        f(tile.window(), None, Some(ws.id()), layout);
                    }
                }
            }
        }
    }

    /// Reconciles every monitor's view order against the ocean.
    ///
    /// Islands are shared, so a monitor that cleans up an empty one leaves its id dangling in
    /// the other monitors' view orders. Everything that walks islands has to tolerate that, so
    /// this runs before such walks, and repopulates a monitor that is left with no island.
    pub fn prune_dangling_islands(&mut self) {
        let mut needs_island = Vec::new();

        {
            let Layout {
                ocean, monitor_set, ..
            } = self;

            match monitor_set {
                MonitorSet::Normal { monitors, .. } => {
                    for (idx, mon) in monitors.iter_mut().enumerate() {
                        if mon.prune_islands_missing_from(ocean) {
                            needs_island.push(idx);
                        }
                    }
                }
                MonitorSet::NoOutputs { island_ids, .. } => {
                    island_ids.retain(|id| ocean.workspace(*id).is_some());
                }
            }
        }

        for idx in needs_island {
            let Layout {
                ocean, monitor_set, ..
            } = self;

            let MonitorSet::Normal { monitors, .. } = monitor_set else {
                break;
            };

            monitors[idx].add_workspace_bottom(ocean);
        }
    }

    pub fn with_windows_mut(&mut self, mut f: impl FnMut(&mut W, Option<&Output>)) {
        self.prune_dangling_islands();

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            f(move_.tile.window_mut(), Some(&move_.output));
        }

        // Free windows belong to no output.
        for tile in self.ocean.free_mut().tiles_mut() {
            f(tile.window_mut(), None);
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        for win in ws.windows_mut() {
                            f(win, Some(&mon.output));
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    for win in ws.windows_mut() {
                        f(win, None);
                    }
                }
            }
        }
    }

    pub fn active_monitor_ref(&self) -> Option<&Monitor<W>> {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return None;
        };

        Some(&monitors[*active_monitor_idx])
    }

    /// The global island storage.
    pub fn ocean(&self) -> &Ocean<W> {
        &self.ocean
    }

    /// Creates an island for every monitor that has none in its view order yet.
    ///
    /// Islands are shared: a monitor's view order is the list of islands its camera can
    /// switch between, and a new island joins every monitor's order.
    pub fn sync_view_orders(&mut self) {
        let island_ids: Vec<IslandId> = self.ocean.iter().map(|island| island.id()).collect();
        if island_ids.is_empty() {
            return;
        }

        let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set else {
            return;
        };

        for mon in monitors {
            for &id in &island_ids {
                if !mon.island_ids.contains(&id) {
                    mon.island_ids.push(id);
                }
            }
        }
    }

    /// Snaps a free window's ocean position into alignment with nearby edges.
    ///
    /// Candidates are the edges of every island and of the other free windows: if an edge of
    /// the dragged window lands within [`SNAP_DISTANCE`] of a candidate edge, it is aligned to
    /// it. Snapping only ever nudges: overlapping stays allowed (snap, don't block).
    pub fn snap_free_position(&self, window: &W::Id, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        self.snap_free_position_with_guides(window, pos).0
    }

    /// [`Self::snap_free_position`], also reporting where guides should be drawn.
    fn snap_free_position_with_guides(
        &self,
        window: &W::Id,
        pos: Point<f64, Logical>,
    ) -> (Point<f64, Logical>, FreeSnap) {
        let Some(size) = self
            .ocean
            .free()
            .tile(window)
            .map(|tile| tile.tile_size().to_f64())
        else {
            return (pos, FreeSnap { x: None, y: None });
        };

        let (xs, ys) = self.snap_edges(Some(window), None);

        let (x, guide_x) = snap_axis(&xs, pos.x, size.w);
        let (y, guide_y) = snap_axis(&ys, pos.y, size.h);

        (
            Point::from((x, y)),
            FreeSnap {
                x: guide_x,
                y: guide_y,
            },
        )
    }

    /// Edges of every island and free window, for snapping (excluding the dragged ones).
    fn snap_edges(
        &self,
        exclude_window: Option<&W::Id>,
        exclude_island: Option<IslandId>,
    ) -> (Vec<f64>, Vec<f64>) {
        let mut xs = Vec::new();
        let mut ys = Vec::new();

        for island in self.ocean.iter() {
            if Some(island.id()) == exclude_island {
                continue;
            }
            let geo = Rectangle::new(island.origin, island.workspace.view_size());
            xs.push(geo.loc.x);
            xs.push(geo.loc.x + geo.size.w);
            ys.push(geo.loc.y);
            ys.push(geo.loc.y + geo.size.h);
        }

        for (tile, other_pos) in self.ocean.free().tiles_with_positions() {
            if exclude_window == Some(tile.window().id()) {
                continue;
            }
            let other = Rectangle::new(other_pos, tile.tile_size().to_f64());
            xs.push(other.loc.x);
            xs.push(other.loc.x + other.size.w);
            ys.push(other.loc.y);
            ys.push(other.loc.y + other.size.h);
        }

        (xs, ys)
    }

    /// Snap guides to draw while dragging, in ocean coordinates.
    pub fn free_snap_guides(&self) -> Option<FreeSnap> {
        self.free_snap
    }

    /// Pans the camera while a window is dragged against the view's edge.
    fn pan_camera_for_drag(
        &mut self,
        output: &Output,
        pointer_pos_within_output: Point<f64, Logical>,
        pointer_delta: Point<f64, Logical>,
    ) {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return;
        };

        let pan = mon.drag_pan_delta(pointer_pos_within_output, pointer_delta);
        mon.camera.pan_by(pan);
    }

    /// The first free ocean position for a new island, starting at `anchor` and moving right.
    ///
    /// Islands never overlap, so an automatic placement skips over the ones already there.
    pub fn free_island_origin(
        &self,
        anchor: Point<f64, Logical>,
        size: Size<f64, Logical>,
        offset: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let mut origin = anchor;

        for _ in 0..self.ocean.iter().count() + 1 {
            let candidate = Rectangle::new(origin, size);
            let overlaps = self
                .ocean
                .iter()
                .any(|island| {
                    let rect = Rectangle::new(island.origin, island.workspace.view_size());
                    rect.overlaps(candidate)
                });

            if !overlaps {
                break;
            }

            origin += offset;
        }

        origin
    }

    /// Creates an island at an ocean position; every monitor gets a view of it.
    ///
    /// Islands are shared ocean objects: a monitor's view order is the list of islands its
    /// camera can switch between, and a new island joins every order.
    pub fn add_island_at(
        &mut self,
        origin: Point<f64, Logical>,
        name: Option<europa_config::workspace::Workspace>,
    ) -> IslandId {
        let ws = Workspace::new_with_config_no_outputs(name, self.clock.clone(), self.options.clone());
        let mut island = Island::new(ws);
        island.origin = origin;
        let id = self.ocean.insert(island);

        self.sync_view_orders();
        id
    }

    /// Creates an empty island to the right of the active one and switches to it.
    pub fn new_island(&mut self) -> bool {
        let Some(mon) = self.active_monitor_ref() else {
            return false;
        };
        let Some(&active_id) = mon.island_ids.get(mon.active_workspace_idx) else {
            return false;
        };
        let Some(rect) = self.island_ocean_rect(active_id) else {
            return false;
        };
        let offset = mon.island_placement_offset();
        let size = mon.view_size();
        let origin = self.free_island_origin(rect.loc + offset, size, offset);

        let id = self.add_island_at(origin, None);

        // The active monitor moves its camera to the new island.
        let Some(output) = self.active_output().cloned() else {
            return false;
        };
        let Some(mon) = self.monitor_set.active_monitor_mut() else {
            return false;
        };
        let Some(idx) = mon.idx_of_ws(id) else {
            return false;
        };
        mon.switch_workspace(idx);
        self.adopt_active_island(&output);
        true
    }

    /// Moves an island by an ocean-space delta, snapping it to nearby edges.
    pub fn move_island_by(&mut self, id: IslandId, delta: Point<f64, Logical>, snap: bool) -> bool {
        let Some(island) = self.ocean.island(id) else {
            return false;
        };

        let mut origin = island.origin + delta;
        if snap {
            origin = self.snap_island_origin(id, origin);
        }

        self.ocean.move_island(id, origin)
    }

    /// Snaps an island's origin into alignment with other islands and free windows.
    fn snap_island_origin(&self, id: IslandId, origin: Point<f64, Logical>) -> Point<f64, Logical> {
        let Some(island) = self.ocean.island(id) else {
            return origin;
        };
        let size = island.workspace.view_size();

        let (xs, ys) = self.snap_edges(None, Some(id));

        let (x, _) = snap_axis(&xs, origin.x, size.w);
        let (y, _) = snap_axis(&ys, origin.y, size.h);

        Point::from((x, y))
    }

    /// Maps an output-local point to ocean-absolute coordinates, for input handling.
    pub fn output_to_ocean(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        match self.monitor_for_output(output) {
            Some(mon) => mon.output_to_ocean(&self.ocean, pos_within_output),
            None => pos_within_output,
        }
    }

    /// The island under an ocean point.
    pub fn island_at(&self, ocean_pos: Point<f64, Logical>) -> Option<IslandId> {
        self.ocean.iter().find_map(|island| {
            let rect = Rectangle::new(island.origin, island.workspace.view_size());
            rect.contains(ocean_pos).then_some(island.id())
        })
    }

    /// Starts dragging a whole island from a point within it.
    pub fn island_drag_begin(
        &mut self,
        island_id: IslandId,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> bool {
        let Some(mon) = self.monitor_for_output(output) else {
            return false;
        };
        let Some(island) = self.ocean.island(island_id) else {
            return false;
        };

        let pointer_ocean = mon.output_to_ocean(&self.ocean, pos_within_output);

        self.island_drag = Some(IslandDrag {
            island_id,
            output: output.clone(),
            grab_offset: pointer_ocean - island.origin,
            _phantom: std::marker::PhantomData,
        });

        true
    }

    /// Moves the dragged island with the pointer.
    pub fn island_drag_update(&mut self, pos_within_output: Point<f64, Logical>) -> bool {
        let Some(drag) = &self.island_drag else {
            return false;
        };
        let (island_id, grab_offset, output) =
            (drag.island_id, drag.grab_offset, drag.output.clone());

        let Some(mon) = self.monitor_for_output(&output) else {
            return false;
        };
        let pointer_ocean = mon.output_to_ocean(&self.ocean, pos_within_output);
        let origin = pointer_ocean - grab_offset;

        let origin = self.snap_island_origin(island_id, origin);
        self.ocean.move_island(island_id, origin)
    }

    pub fn island_drag_end(&mut self) {
        self.island_drag = None;
    }

    /// Whether an island is being dragged right now.
    pub fn island_drag_is_active(&self) -> bool {
        self.island_drag.is_some()
    }

    /// Moves the active island by a tenth of the view in the given direction.
    pub fn move_active_island(&mut self, dir: Point<f64, Logical>) -> bool {
        let Some(mon) = self.active_monitor_ref() else {
            return false;
        };
        let Some(&island_id) = mon.island_ids.get(mon.active_workspace_idx) else {
            return false;
        };
        let view = mon.view_size();

        let delta = Point::from((dir.x * view.w * 0.1, dir.y * view.h * 0.1));
        self.move_island_by(island_id, delta, true)
    }

    /// Whether the window is a free window (on the ocean, not in any island).
    pub fn is_window_free(&self, window: &W::Id) -> bool {
        self.ocean.free().has_window(window)
    }

    /// Moves a window between its island's strip and the ocean (free), or back.
    ///
    /// Detaching keeps the window where it sits on screen (its island-local render position
    /// becomes its ocean position); attaching returns it to the focused island's strip.
    ///
    /// Returns whether anything moved.
    pub fn toggle_window_free(&mut self, window: Option<&W::Id>) -> bool {
        let Some(id) = window.cloned().or_else(|| self.focus().map(|win| win.id().clone()))
        else {
            return false;
        };

        // Attach: a free window goes back into the focused island's strip.
        if self.ocean.free().has_window(&id) {
            let tile = self
                .ocean
                .free_mut()
                .remove_tile(&id)
                .expect("window vanished between passes");

            let Some(ws) = self.active_workspace_mut() else {
                // No monitor to attach to: put it back and give up.
                self.ocean.free_mut().add_tile(tile, Point::from((0., 0.)), true);
                return false;
            };

            let window_ref = tile.window();
            let width = ws.resolve_scrolling_width(window_ref, None);
            let mut tile = tile;

            // Remember the size the window had while free, so freeing it again restores it
            // instead of the island's tile size. Only when there is one: a window that came
            // free straight out of fullscreen/maximize never had a size of its own to keep.
            if tile.floating_window_size.is_some() {
                tile.floating_window_size = Some(tile.window().size());
            }

            ws.add_tile(
                tile,
                WorkspaceAddWindowTarget::Auto,
                ActivateWindow::Yes,
                width,
                false,
                false,
                None,
            );

            return true;
        }

        // Detach: find the window in an island and free it in place.
        let mut found = None;
        if let MonitorSet::Normal { monitors, .. } = &self.monitor_set {
            for mon in monitors {
                for &island_id in mon.island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace(island_id)
                        .expect("island missing from ocean");
                    if !ws.has_window(&id) {
                        continue;
                    }

                    let tile_pos = ws
                        .tiles_with_render_positions()
                        .find_map(|(tile, pos, visible)| {
                            (tile.window().id() == &id).then_some((
                                pos,
                                visible,
                                // Read before the unfullscreen below: the floating-size rule
                                // needs to know the window was fullscreen/maximized.
                                !tile.window().pending_sizing_mode().is_normal(),
                            ))
                        });

                    found = Some((island_id, tile_pos));
                    break;
                }

                if found.is_some() {
                    break;
                }
            }
        }
        let Some((island_id, tile_pos)) = found else {
            return false;
        };
        let was_fullscreen_or_maximized = tile_pos.map(|(_, _, special)| special).unwrap_or(false);

        // Unset fullscreen/maximize first so the tile comes back to a normal size.
        {
            let ws = self
                .ocean
                .workspace_mut(island_id)
                .expect("island missing from ocean");
            ws.set_fullscreen(&id, false);
            ws.set_maximized(&id, false);
        }

        let island_origin = match self.island_ocean_rect(island_id) {
            Some(rect) => rect.loc,
            None => return false,
        };

        // The tile's island-local render position becomes its ocean position, so the window
        // does not move on screen when it is freed.
        let tile_offset = tile_pos.map(|(pos, _, _)| pos).unwrap_or_default();

        let removed = self
            .ocean
            .workspace_mut(island_id)
            .expect("island missing from ocean")
            .remove_tile(&id, Transaction::new());

        let RemovedTile { mut tile, .. } = removed;
        tile.stop_move_animations();
        tile.interactive_move_offset = Point::from((0., 0.));

        // Free windows take their sizing config from the active monitor.
        if let Some(mon) = self.active_monitor_ref() {
            tile.update_config(
                mon.view_size(),
                mon.scale().fractional_scale(),
                mon.options.clone(),
            );
        }

        // Restore the size the window had the last time it was free, if any. Without one, a
        // window that was fullscreen or maximized asks for (0, 0) (the window picks), and a
        // tiled window keeps its current size. This is niri's floating-size rule, which used to
        // live in the per-island floating layer.
        let floating_size = tile.floating_window_size;
        let requested_size = {
            let win = tile.window_mut();
            let mut size = if was_fullscreen_or_maximized {
                // Fullscreen/maximized with no remembered size: let the window pick.
                floating_size.unwrap_or_default()
            } else {
                floating_size.unwrap_or_else(|| win.expected_size().unwrap_or_default())
            };

            // A window rule can fix min/max size; apply it to the size we restore.
            let min_size = win.min_size();
            let max_size = win.max_size();
            size.w = ensure_min_max_size_maybe_zero(size.w, min_size.w, max_size.w);
            size.h = ensure_min_max_size_maybe_zero(size.h, min_size.h, max_size.h);

            win.request_size_once(size, false);
            size
        };

        // Remember the size for the next time the window is freed; fullscreen/maximized windows
        // have nothing of their own to remember.
        tile.floating_window_size = if was_fullscreen_or_maximized {
            None
        } else {
            tile.window().expected_size().or(Some(requested_size))
        };

        let pos = island_origin + tile_offset;
        self.ocean.free_mut().add_tile(tile, pos, true);
        true
    }

    /// Ocean-absolute rectangle of an island.
    ///
    /// Used for snapping against island edges and for finding the island under a point.
    pub fn island_ocean_rect(&self, id: IslandId) -> Option<Rectangle<f64, Logical>> {
        let island = self.ocean.island(id)?;
        Some(Rectangle::new(island.origin, island.workspace.view_size()))
    }

    /// The island containing an ocean point, with the island's origin.
    fn island_containing(
        &self,
        ocean_pos: Point<f64, Logical>,
    ) -> Option<(IslandId, Point<f64, Logical>)> {
        for island in self.ocean.iter() {
            let Some(rect) = self.island_ocean_rect(island.id()) else {
                continue;
            };

            if rect.contains(ocean_pos) {
                return Some((island.id(), rect.loc));
            }
        }

        None
    }

    /// Attaches a dropped free window to the island it was dropped on, if any.
    ///
    /// The pointer decides where it lands: over an island, the window joins that island's strip
    /// at the column under the pointer. Away from every island it stays free (the ocean is a
    /// valid place to be).
    fn attach_dropped_free_window(&mut self, window: &W::Id) -> bool {
        let Some(rect) = self.ocean.free().render_rectangle(window) else {
            return false;
        };

        // Where the pointer was, falling back to the window's centre.
        let anchor = self
            .free_drag
            .as_ref()
            .map(|drag| drag.pointer_ocean)
            .filter(|pos| self.island_containing(*pos).is_some())
            .unwrap_or_else(|| {
                Point::from((
                    rect.loc.x + rect.size.w / 2.,
                    rect.loc.y + rect.size.h / 2.,
                ))
            });

        let Some((island_id, origin)) = self.island_containing(anchor) else {
            return false;
        };

        let tile = self
            .ocean
            .free_mut()
            .remove_tile(window)
            .expect("window vanished between passes");

        let ws = self
            .ocean
            .workspace_mut(island_id)
            .expect("island missing from ocean");

        let target = match ws.scrolling_insert_position(anchor - origin) {
            InsertPosition::NewColumn(idx) => WorkspaceAddWindowTarget::NewColumnAt(idx),
            _ => WorkspaceAddWindowTarget::Auto,
        };

        let width = ws.resolve_scrolling_width(tile.window(), None);
        ws.add_tile(tile, target, ActivateWindow::Yes, width, false, false, None);

        true
    }

    /// Pans the camera of the monitor showing `output` by `delta`.
    ///
    /// Returns `false` if there's no such monitor.
    pub fn pan_camera(&mut self, output: &Output, delta: Point<f64, Logical>) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.camera.pan_by(delta);
        true
    }

    /// The zoom of the camera of the monitor showing `output`.
    ///
    /// Returns `None` if there's no such monitor.
    pub fn camera_zoom(&self, output: &Output) -> Option<f64> {
        self.monitor_set
            .monitor_for_output(output)
            .map(|mon| mon.camera.zoom)
    }

    /// Zooms the camera of the monitor showing `output` by `factor`.
    ///
    /// Returns `false` if there's no such monitor.
    pub fn zoom_camera(&mut self, output: &Output, factor: f64) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.camera.zoom_by(factor);
        true
    }

    /// Resets the camera of the monitor showing `output` back home.
    pub fn reset_camera(&mut self, output: &Output) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.camera = Default::default();
        true
    }

    /// Monitor for an output together with the ocean, for callers that need
    /// both to call monitor methods that touch island content.
    pub fn monitor_and_ocean_mut(
        &mut self,
        output: &Output,
    ) -> Option<(&mut Monitor<W>, &mut Ocean<W>)> {
        let mon = self.monitor_set.monitor_for_output_mut(output)?;
        Some((mon, &mut self.ocean))
    }

    /// Mutable monitor iterator plus the ocean, for callers that need both.
    pub fn monitors_and_ocean_mut(
        &mut self,
    ) -> (impl Iterator<Item = &mut Monitor<W>> + '_, &mut Ocean<W>) {
        let monitors = self.monitor_set.monitors_mut();
        (monitors, &mut self.ocean)
    }

    pub fn monitors(&self) -> impl Iterator<Item = &Monitor<W>> + '_ {
        let monitors = if let MonitorSet::Normal { monitors, .. } = &self.monitor_set {
            &monitors[..]
        } else {
            &[][..]
        };

        monitors.iter()
    }

    pub fn monitors_mut(&mut self) -> impl Iterator<Item = &mut Monitor<W>> + '_ {
        let monitors = if let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set {
            &mut monitors[..]
        } else {
            &mut [][..]
        };

        monitors.iter_mut()
    }

    pub fn monitor_for_output(&self, output: &Output) -> Option<&Monitor<W>> {
        self.monitors().find(|mon| &mon.output == output)
    }

    pub fn monitor_for_output_mut(&mut self, output: &Output) -> Option<&mut Monitor<W>> {
        self.monitor_set.monitors_mut().find(|mon| &mon.output == output)
    }

    pub fn monitor_for_workspace(&self, workspace_name: &str) -> Option<&Monitor<W>> {
        self.monitors().find(|monitor| {
            monitor.island_ids.iter().any(|&id| {
                self.ocean
                    .workspace(id)
                    .expect("island missing from ocean")
                    .name
                    .as_ref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
            })
        })
    }

    pub fn outputs(&self) -> impl Iterator<Item = &Output> + '_ {
        self.monitors().map(|mon| &mon.output)
    }

    pub fn move_left(&mut self) {
        if self.move_free_window(Point::from((-1., 0.))) {
            return;
        }

        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_left();
    }

    pub fn move_right(&mut self) {
        if self.move_free_window(Point::from((1., 0.))) {
            return;
        }

        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_right();
    }

    /// Moves the focused free window by a tenth of the view in the given direction.
    ///
    /// Free windows are in no column, so the move-window actions mean "move the window" for
    /// them (keyboard parity with dragging). Returns whether a free window was moved.
    fn move_free_window(&mut self, dir: Point<f64, Logical>) -> bool {
        let Some(id) = self.ocean.free().active_window_id().cloned() else {
            return false;
        };

        let Some(mon) = self.active_monitor_ref() else {
            return false;
        };
        let view = mon.view_size();
        let delta = Point::from((dir.x * view.w * 0.1, dir.y * view.h * 0.1));

        self.ocean.free_mut().move_by(&id, delta, true);
        true
    }

    pub fn move_column_to_first(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_column_to_first();
    }

    pub fn move_column_to_last(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_column_to_last();
    }

    pub fn move_column_left_or_to_output(&mut self, output: &Output) -> bool {
        if let Some(workspace) = self.active_workspace_mut() {
            if workspace.move_left() {
                return false;
            }
        }

        self.move_column_to_output(output, None, true);
        true
    }

    pub fn move_column_right_or_to_output(&mut self, output: &Output) -> bool {
        if let Some(workspace) = self.active_workspace_mut() {
            if workspace.move_right() {
                return false;
            }
        }

        self.move_column_to_output(output, None, true);
        true
    }

    pub fn move_column_to_index(&mut self, index: usize) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_column_to_index(index);
    }

    pub fn move_down(&mut self) {
        if self.move_free_window(Point::from((0., 1.))) {
            return;
        }

        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_down();
    }

    pub fn move_up(&mut self) {
        if self.move_free_window(Point::from((0., -1.))) {
            return;
        }

        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.move_up();
    }

    pub fn move_down_or_to_workspace_down(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_down_or_to_workspace_down(&mut self.ocean);
    }

    pub fn move_up_or_to_workspace_up(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_up_or_to_workspace_up(&mut self.ocean);
    }

    pub fn consume_or_expel_window_left(&mut self, window: Option<&W::Id>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.consume_or_expel_window_left(window);
    }

    pub fn consume_or_expel_window_right(&mut self, window: Option<&W::Id>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.consume_or_expel_window_right(window);
    }

    pub fn focus_left(&mut self) {
        self.focus_spatial(Direction::Left);
    }

    pub fn focus_right(&mut self) {
        self.focus_spatial(Direction::Right);
    }

    pub fn focus_column_first(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_column_first();
    }

    pub fn focus_column_last(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_column_last();
    }

    pub fn focus_column_right_or_first(&mut self) {
        // "or first/last" wraps around the ocean: the rightmost/leftmost window overall.
        if !self.focus_spatial(Direction::Right) {
            self.focus_extreme(Direction::Left);
        }
    }

    pub fn focus_column_left_or_last(&mut self) {
        if !self.focus_spatial(Direction::Left) {
            self.focus_extreme(Direction::Right);
        }
    }

    pub fn focus_column(&mut self, index: usize) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_column(index);
    }

    pub fn focus_window_up_or_output(&mut self, output: &Output) -> bool {
        if let Some(workspace) = self.active_workspace_mut() {
            if workspace.focus_up() {
                return false;
            }
        }

        self.focus_output(output);
        true
    }

    pub fn focus_window_down_or_output(&mut self, output: &Output) -> bool {
        if self.focus_spatial(Direction::Down) {
            return false;
        }

        self.focus_output(output);
        true
    }

    pub fn focus_column_left_or_output(&mut self, output: &Output) -> bool {
        if self.focus_spatial(Direction::Left) {
            return false;
        }

        self.focus_output(output);
        true
    }

    pub fn focus_column_right_or_output(&mut self, output: &Output) -> bool {
        if self.focus_spatial(Direction::Right) {
            return false;
        }

        self.focus_output(output);
        true
    }

    /// Focuses the nearest window in the given direction, over the whole ocean.
    ///
    /// Candidates are the windows of every island plus every free window: islands and free
    /// windows are both just rectangles on the ocean, so one nearest-neighbour rule covers
    /// both. The window is activated (which switches island/monitor as needed) and the camera
    /// is panned if it would otherwise stay off-screen.
    ///
    /// Returns whether the focus moved.
    pub fn focus_spatial(&mut self, dir: Direction) -> bool {
        let candidates = self.window_ocean_rects();

        let current = self
            .focus()
            .and_then(|win| {
                let id = win.id();
                candidates
                    .iter()
                    .find(|(wid, _)| wid == id)
                    .map(|(_, rect)| *rect)
            })
            .or_else(|| {
                // Nothing focused: move relative to what the active camera shows.
                let mon = self.active_monitor_ref()?;
                Some(mon.ocean_view_rect(&self.ocean))
            });

        let Some(current) = current else {
            return false;
        };

        let focused = self.focus().map(|win| win.id().clone());
        let Some(target) = pick_spatial::<W>(&candidates, current, dir, focused.as_ref()) else {
            return false;
        };

        self.activate_window(&target);
        self.reveal_window(&target);
        true
    }

    /// Ocean-absolute rectangles of every window in the layout, islands and free alike.
    fn window_ocean_rects(&self) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        let mut out = Vec::new();

        for (_, _, ws) in self.workspaces() {
            let Some(island) = self.island_ocean_rect(ws.id()) else {
                continue;
            };

            for (tile, pos, _) in ws.tiles_with_render_positions() {
                let rect = Rectangle::new(island.loc + pos, tile.tile_size());
                out.push((tile.window().id().clone(), rect));
            }
        }

        for (tile, pos) in self.ocean.free().tiles_with_positions() {
            out.push((
                tile.window().id().clone(),
                Rectangle::new(pos, tile.tile_size()),
            ));
        }

        out
    }

    /// Focuses the window with the smallest/largest ocean coordinate in the given axis.
    pub fn focus_extreme(&mut self, dir: Direction) -> bool {
        let candidates = self.window_ocean_rects();

        let key = |rect: &Rectangle<f64, Logical>| match dir {
            Direction::Left => rect.loc.x,
            Direction::Right => -(rect.loc.x + rect.size.w),
            Direction::Up => rect.loc.y,
            Direction::Down => -(rect.loc.y + rect.size.h),
        };

        let Some((id, _)) = candidates
            .into_iter()
            .min_by(|(_, a), (_, b)| key(a).total_cmp(&key(b)))
        else {
            return false;
        };

        self.activate_window(&id);
        self.reveal_window(&id);
        true
    }

    /// Pans the active monitor's camera minimally so a window is inside its view.
    ///
    /// Island switches animate the view themselves, so this only acts once the view is at
    /// rest: it covers free windows (which no island brings into view) and cameras that were
    /// panned away from their islands.
    fn reveal_window(&mut self, window: &W::Id) {
        let Some(rect) = self
            .ocean
            .free()
            .render_rectangle(window)
            .or_else(|| {
                let id = self.focus()?.id().clone();
                let (_, _, ws) = self.workspaces().find(|(_, _, ws)| ws.has_window(&id))?;
                let island = self.island_ocean_rect(ws.id())?;
                ws.tiles_with_render_positions()
                    .find(|(tile, _, _)| tile.window().id() == &id)
                    .map(|(tile, pos, _)| Rectangle::new(island.loc + pos, tile.tile_size()))
            })
        else {
            return;
        };

        let is_free = self.ocean.free().has_window(window);

        let Some(mon) = self.monitor_set.active_monitor_mut() else {
            return;
        };

        // Island switches animate the view towards their island themselves; don't fight that.
        // Free windows have no such animation, so they are revealed even mid-switch.
        if !is_free && mon.workspace_switch.is_some() {
            return;
        }

        // Keep a margin so the window doesn't land exactly at the edge (constant on screen).
        let margin = 32. / mon.view_zoom();

        let view = mon.ocean_view_rect(&self.ocean);
        let shift = Point::from((
            reveal_shift(rect.loc.x, rect.size.w, view.loc.x, view.size.w, margin),
            reveal_shift(rect.loc.y, rect.size.h, view.loc.y, view.size.h, margin),
        ));

        mon.camera.pan_by(shift);
    }

    pub fn focus_window_in_column(&mut self, index: u8) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_window_in_column(index);
    }

    pub fn focus_down(&mut self) {
        self.focus_spatial(Direction::Down);
    }

    pub fn focus_up(&mut self) {
        self.focus_spatial(Direction::Up);
    }

    pub fn focus_down_or_left(&mut self) {
        if !self.focus_spatial(Direction::Down) {
            self.focus_spatial(Direction::Left);
        }
    }

    pub fn focus_down_or_right(&mut self) {
        if !self.focus_spatial(Direction::Down) {
            self.focus_spatial(Direction::Right);
        }
    }

    pub fn focus_up_or_left(&mut self) {
        if !self.focus_spatial(Direction::Up) {
            self.focus_spatial(Direction::Left);
        }
    }

    pub fn focus_up_or_right(&mut self) {
        if !self.focus_spatial(Direction::Up) {
            self.focus_spatial(Direction::Right);
        }
    }

    pub fn focus_window_or_workspace_down(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.focus_window_or_workspace_down(&mut self.ocean);
    }

    pub fn focus_window_or_workspace_up(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.focus_window_or_workspace_up(&mut self.ocean);
    }

    pub fn focus_window_top(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_window_top();
    }

    pub fn focus_window_bottom(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_window_bottom();
    }

    pub fn focus_window_down_or_top(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_window_down_or_top();
    }

    pub fn focus_window_up_or_bottom(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.focus_window_up_or_bottom();
    }

    pub fn move_to_workspace_up(&mut self, focus: bool) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        let activate = if focus {
            ActivateWindow::Smart
        } else {
            ActivateWindow::No
        };
        monitor.move_to_workspace_up(&mut self.ocean, activate);
    }

    pub fn move_to_workspace_down(&mut self, focus: bool) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        let activate = if focus {
            ActivateWindow::Smart
        } else {
            ActivateWindow::No
        };
        monitor.move_to_workspace_down(&mut self.ocean, activate);
    }

    pub fn move_to_workspace(
        &mut self,
        window: Option<&W::Id>,
        idx: usize,
        activate: ActivateWindow,
    ) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let monitor = if let Some(window) = window {
            match &mut self.monitor_set {
                MonitorSet::Normal { monitors, .. } => monitors
                    .iter_mut()
                    .find(|mon| mon.has_window(&self.ocean, window))
                    .unwrap(),
                MonitorSet::NoOutputs { .. } => {
                    return;
                }
            }
        } else {
            let Some(monitor) = self.monitor_set.active_monitor_mut() else {
                return;
            };
            monitor
        };
        monitor.move_to_workspace(&mut self.ocean, window, idx, activate);
    }

    pub fn move_column_to_workspace_up(&mut self, activate: bool) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_column_to_workspace_up(&mut self.ocean, activate);
    }

    pub fn move_column_to_workspace_down(&mut self, activate: bool) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_column_to_workspace_down(&mut self.ocean, activate);
    }

    pub fn move_column_to_workspace(&mut self, idx: usize, activate: bool) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_column_to_workspace(&mut self.ocean, idx, activate);
    }

    /// The monitor's active island takes this monitor's output, size and options.
    ///
    /// Islands are shared, so an island adopts the camera that moves onto it; other cameras
    /// render it as it is.
    fn adopt_active_island(&mut self, output: &Output) {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return;
        };
        let Some(&id) = mon.island_ids.get(mon.active_workspace_idx) else {
            return;
        };

        let mon_output = mon.output().clone();
        let options = mon.options.clone();

        if let Some(ws) = self.ocean.workspace_mut(id) {
            // First claim only: an island keeps the size of the camera that created it, so a
            // second camera of a different size shows it as it is instead of resizing it.
            if ws.current_output().is_none() {
                ws.set_output(Some(mon_output));
                // set_output() early-returns when the output is unchanged, so the size and
                // scale are applied explicitly.
                ws.update_output_size();
                ws.update_config(options);
            }
        }
    }

    pub fn switch_workspace_up(&mut self) {
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        let Some(monitor) = self.monitor_set.monitor_for_output_mut(&output) else {
            return;
        };
        monitor.switch_workspace_up();
        self.adopt_active_island(&output);
    }

    pub fn switch_workspace_down(&mut self) {
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        let Some(monitor) = self.monitor_set.monitor_for_output_mut(&output) else {
            return;
        };
        monitor.switch_workspace_down();
        self.adopt_active_island(&output);
    }

    pub fn switch_workspace(&mut self, idx: usize) {
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        let Some(monitor) = self.monitor_set.monitor_for_output_mut(&output) else {
            return;
        };
        monitor.switch_workspace(idx);
        self.adopt_active_island(&output);
    }

    pub fn switch_workspace_auto_back_and_forth(&mut self, idx: usize) {
        let Some(output) = self.active_output().cloned() else {
            return;
        };
        let Some(monitor) = self.monitor_set.monitor_for_output_mut(&output) else {
            return;
        };
        monitor.switch_workspace_auto_back_and_forth(idx);
        self.adopt_active_island(&output);
    }

    pub fn switch_workspace_previous(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.switch_workspace_previous();
    }

    pub fn consume_into_column(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.consume_into_column();
    }

    pub fn expel_from_column(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.expel_from_column();
    }

    pub fn swap_window_in_direction(&mut self, direction: ScrollDirection) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.swap_window_in_direction(direction);
    }

    pub fn toggle_column_tabbed_display(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.toggle_column_tabbed_display();
    }

    pub fn set_column_display(&mut self, display: ColumnDisplay) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.set_column_display(display);
    }

    pub fn center_column(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.center_column();
    }

    pub fn center_window(&mut self, id: Option<&W::Id>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if id.is_none() || id == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(id) = id {
            Some(self.workspaces_mut().find(|ws| ws.has_window(id)).unwrap())
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.center_window(id);
    }

    pub fn center_visible_columns(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.center_visible_columns();
    }

    pub fn focus(&self) -> Option<&W> {
        self.focus_with_output().map(|(win, _out)| win)
    }

    pub fn focus_with_output(&self) -> Option<(&W, &Output)> {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            return Some((move_.tile.window(), &move_.output));
        }

        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return None;
        };

        let mon = &monitors[*active_monitor_idx];

        // A focused free window takes keyboard focus over the monitor's island: free windows
        // have no output of their own, so they report the active monitor's.
        if let Some(win) = self.ocean.free().active_window() {
            return Some((win, &mon.output));
        }

        mon.active_window(&self.ocean).map(|win| (win, &mon.output))
    }

    /// Whether the focused window is a free window (no island window draws a focus ring then).
    pub fn focus_is_free_window(&self) -> bool {
        self.ocean.free().active_window_id().is_some()
    }

    pub fn interactive_moved_window_under(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&W, HitType)> {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.output == *output {
                if self.overview_progress.is_some() {
                    let zoom = self.overview_zoom();
                    let tile_pos = move_.tile_render_location(zoom);
                    let pos_within_tile = (pos_within_output - tile_pos).downscale(zoom);
                    // During the overview animation, we cannot do input hits because we cannot
                    // really represent scaled windows properly.
                    let (win, hit) =
                        HitType::hit_tile(&move_.tile, Point::from((0., 0.)), pos_within_tile)?;
                    Some((win, hit.to_activate()))
                } else {
                    let tile_pos = move_.tile_render_location(1.);
                    HitType::hit_tile(&move_.tile, tile_pos, pos_within_output)
                }
            } else {
                None
            }
        } else {
            None
        }
    }

    /// Returns the window under the cursor and the hit type.
    pub fn window_under(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&W, HitType)> {
        let mon = self.monitor_for_output(output)?;

        // Free windows paint on top of islands; the monitor hits both.
        mon.window_under(&self.ocean, pos_within_output)
    }

    pub fn resize_edges_under(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<ResizeEdge> {
        let mon = self.monitor_for_output(output)?;

        // Free windows are drawn on top, so their edges are checked first.
        if let Some(edges) = mon
            .free_window_under(&self.ocean, pos_within_output)
            .and_then(|_| {
                let pos_in_ocean = mon.output_to_ocean(&self.ocean, pos_within_output);
                self.ocean.free().resize_edges_under(pos_in_ocean)
            })
        {
            return Some(edges);
        }

        mon.resize_edges_under(&self.ocean, pos_within_output)
    }

    pub fn workspace_under(
        &self,
        extended_bounds: bool,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<&Workspace<W>> {
        if self
            .interactive_moved_window_under(output, pos_within_output)
            .is_some()
        {
            return None;
        }

        let mon = self.monitor_for_output(output)?;
        if extended_bounds {
            mon.workspace_under(&self.ocean, pos_within_output).map(|(ws, _)| ws)
        } else {
            mon.workspace_under_narrow(&self.ocean, pos_within_output)
        }
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(&self.options, progress)
    }

    #[cfg(test)]
    fn verify_invariants(&self) {
        use std::collections::HashSet;

        use approx::assert_abs_diff_eq;

        let zoom = self.overview_zoom();

        let mut move_win_id = None;
        if let Some(state) = &self.interactive_move {
            match state {
                InteractiveMoveState::Starting {
                    window_id,
                    pointer_delta: _,
                    pointer_ratio_within_window: _,
                } => {
                    assert!(
                        self.has_window(window_id),
                        "interactive move must be on an existing window"
                    );
                    move_win_id = Some(window_id.clone());
                }
                InteractiveMoveState::Moving(move_) => {
                    assert_eq!(self.clock, move_.tile.clock);
                    assert!(move_.tile.window().pending_sizing_mode().is_normal());

                    move_.tile.verify_invariants();

                    let scale = move_.output.current_scale().fractional_scale();
                    let options = Options::clone(&self.options)
                        .with_merged_layout(move_.output_config.as_ref())
                        .with_merged_layout(move_.workspace_config.as_ref().map(|(_, c)| c))
                        .adjusted_for_scale(scale);
                    assert_eq!(
                        &*move_.tile.options, &options,
                        "interactive moved tile options must be \
                         base options adjusted for output scale"
                    );

                    let tile_pos = move_.tile_render_location(zoom);
                    let rounded_pos = tile_pos.to_physical_precise_round(scale).to_logical(scale);

                    // Tile position must be rounded to physical pixels.
                    assert_abs_diff_eq!(tile_pos.x, rounded_pos.x, epsilon = 1e-5);
                    assert_abs_diff_eq!(tile_pos.y, rounded_pos.y, epsilon = 1e-5);

                    if let Some(alpha) = &move_.tile.alpha_animation {
                        if move_.is_floating {
                            assert_eq!(
                                alpha.anim.to(),
                                1.,
                                "interactively moved floating tile can animate alpha only to 1"
                            );

                            assert!(
                                !alpha.hold_after_done,
                                "interactively moved floating tile \
                                 cannot have held alpha animation"
                            );
                        } else {
                            assert_ne!(
                                alpha.anim.to(),
                                1.,
                                "interactively moved scrolling tile must animate alpha to not 1"
                            );

                            assert!(
                                alpha.hold_after_done,
                                "interactively moved scrolling tile \
                                 must have held alpha animation"
                            );
                        }
                    }
                }
            }
        }

        let mut seen_workspace_id = HashSet::new();
        let mut seen_workspace_name = Vec::<String>::new();

        let (monitors, &primary_idx, &active_monitor_idx) = match &self.monitor_set {
            MonitorSet::Normal {
                monitors,
                primary_idx,
                active_monitor_idx,
            } => (monitors, primary_idx, active_monitor_idx),
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    // With no outputs, islands are still shared ocean objects: an empty one is
                    // allowed (the ocean does not need a camera to exist).
                    let workspace = self
                        .ocean
                        .workspace(id)
                        .expect("island missing from ocean");

                    assert_eq!(self.clock, workspace.clock);

                    assert_eq!(
                        workspace.base_options, self.options,
                        "workspace base options must be synchronized with layout"
                    );

                    assert!(
                        seen_workspace_id.insert(workspace.id()),
                        "workspace id must be unique"
                    );

                    if let Some(name) = &workspace.name {
                        assert!(
                            !seen_workspace_name
                                .iter()
                                .any(|n| n.eq_ignore_ascii_case(name)),
                            "workspace name must be unique"
                        );
                        seen_workspace_name.push(name.clone());
                    }

                    workspace.verify_invariants(move_win_id.as_ref());
                }

                return;
            }
        };

        assert!(primary_idx < monitors.len());
        assert!(active_monitor_idx < monitors.len());

        let mut saw_view_offset_gesture = false;

        for (idx, monitor) in monitors.iter().enumerate() {
            assert_eq!(self.clock, monitor.clock);
            assert_eq!(
                monitor.base_options, self.options,
                "monitor base options must be synchronized with layout"
            );

            assert_eq!(self.overview_open, monitor.overview_open);
            assert_eq!(
                self.overview_progress.as_ref().map(|p| p.value()),
                monitor.overview_progress_value()
            );

            monitor.verify_invariants(&self.ocean);

            // Islands are shared ocean objects, so there is no per-monitor distribution to
            // check here any more.

            for &id in monitor.island_ids.iter() {
                // Islands are shared, so each one is checked once even though it appears in
                // every monitor's view order.
                if !seen_workspace_id.insert(id) {
                    continue;
                }

                let workspace = self
                    .ocean
                    .workspace(id)
                    .expect("island missing from ocean");

                if let Some(name) = &workspace.name {
                    assert!(
                        !seen_workspace_name
                            .iter()
                            .any(|n| n.eq_ignore_ascii_case(name)),
                        "workspace name must be unique"
                    );
                    seen_workspace_name.push(name.clone());
                }

                workspace.verify_invariants(move_win_id.as_ref());

                let has_view_offset_gesture = workspace.scrolling().view_offset().is_gesture();
                if self.dnd.is_some() || self.interactive_move.is_some() {
                    // We'd like to check that all workspaces have the gesture here, furthermore we
                    // want to check that they have the gesture only if the interactive move
                    // targets the scrolling layout. However, we cannot do that because we start
                    // and stop the gesture lazily. Otherwise the gesture code would pollute a lot
                    // of places like adding new workspaces, implicitly moving windows between
                    // floating and tiling on fullscreen, etc.
                    //
                    // assert!(
                    //     has_view_offset_gesture,
                    //     "during an interactive move in the scrolling layout, \
                    //      all workspaces should be in a view offset gesture"
                    // );
                } else if saw_view_offset_gesture {
                    assert!(
                        !has_view_offset_gesture,
                        "only one workspace can have an ongoing view offset gesture"
                    );
                }
                saw_view_offset_gesture = has_view_offset_gesture;
            }
        }
    }

    pub fn advance_animations(&mut self) {
        let _span = tracy_client::span!("Layout::advance_animations");

        let mut dnd_scroll = None;
        let mut is_dnd = false;
        if let Some(dnd) = &self.dnd {
            dnd_scroll = Some((dnd.output.clone(), dnd.pointer_pos_within_output, true));
            is_dnd = true;
        }

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            move_.tile.advance_animations();

            if dnd_scroll.is_none() {
                dnd_scroll = Some((
                    move_.output.clone(),
                    move_.pointer_pos_within_output,
                    !move_.is_floating,
                ));
            }
        }

        let is_overview_open = self.overview_open;

        // Scroll the view if needed.
        if let Some((output, pos_within_output, is_scrolling)) = dnd_scroll {
            if let Some(mon) = self.monitor_set.monitor_for_output_mut(&output) {
                let mut scrolled = false;

                let zoom = mon.overview_zoom();
                scrolled |= mon.dnd_scroll_gesture_scroll(pos_within_output, 1. / zoom);

                if is_scrolling {
                    if let Some((ws_id, geo)) = mon
                        .workspace_under(&self.ocean, pos_within_output)
                        .map(|(ws, geo)| (ws.id(), geo))
                    {
                        let idx = mon.idx_of_ws(ws_id).unwrap();
                        let ws = self
                            .ocean
                            .workspace_mut(mon.island_ids[idx])
                            .expect("island missing from ocean");
                        // As far as the DnD scroll gesture is concerned, the workspace spans across
                        // the whole monitor horizontally.
                        let ws_pos = Point::from((0., geo.loc.y));
                        scrolled |=
                            ws.dnd_scroll_gesture_scroll(pos_within_output - ws_pos, 1. / zoom);
                    }
                }

                if scrolled {
                    // Don't trigger DnD hold while scrolling.
                    if let Some(dnd) = &mut self.dnd {
                        dnd.hold = None;
                    }
                } else if is_dnd {
                    let target = mon
                        .window_under(&self.ocean, pos_within_output)
                        .map(|(win, _)| DndHoldTarget::Window(win.id().clone()))
                        .or_else(|| {
                            mon.workspace_under_narrow(&self.ocean, pos_within_output)
                                .map(|ws| DndHoldTarget::Workspace(ws.id()))
                        });

                    let dnd = self.dnd.as_mut().unwrap();
                    if let Some(target) = target {
                        let now = self.clock.now_unadjusted();
                        let start_time = if let Some(hold) = &mut dnd.hold {
                            if hold.target != target {
                                hold.start_time = now;
                            }
                            hold.target = target;
                            hold.start_time
                        } else {
                            let hold = dnd.hold.insert(DndHold {
                                start_time: now,
                                target,
                            });
                            hold.start_time
                        };

                        // Delay copied from gnome-shell.
                        let delay = Duration::from_millis(750);
                        if delay <= now.saturating_sub(start_time) {
                            let hold = dnd.hold.take().unwrap();

                            // Synchronize workspace switch to overview close to get a monotonic
                            // animation.
                            let config = is_overview_open
                                .then_some(self.options.animations.overview_open_close.0);

                            let mon = self.monitor_set.monitor_for_output_mut(&output).unwrap();

                            let ws_idx = match hold.target {
                                DndHoldTarget::Window(id) => mon
                                    .island_ids
                                    .iter()
                                    .position(|&ws_id| {
                                        self.ocean
                                            .workspace_mut(ws_id)
                                            .expect("island missing from ocean")
                                            .activate_window(&id)
                                    })
                                    .unwrap(),
                                DndHoldTarget::Workspace(id) => mon.idx_of_ws(id).unwrap(),
                            };

                            mon.dnd_scroll_gesture_end();
                            mon.activate_workspace_with_anim_config(ws_idx, config);

                            self.focus_output(&output);

                            if is_overview_open {
                                self.close_overview();
                            }
                        }
                    } else {
                        // No target, reset the hold timer.
                        dnd.hold = None;
                    }
                }
            }
        }

        if let Some(OverviewProgress::Animation(anim)) = &mut self.overview_progress {
            if anim.is_done() {
                if self.overview_open {
                    self.overview_progress = Some(OverviewProgress::Open);
                } else {
                    self.overview_progress = None;
                }
            }
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    mon.set_overview_progress(self.overview_progress.as_ref());
                    mon.advance_animations(&mut self.ocean);
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    if let Some(ws) = self.ocean.workspace_mut(id) {
                        ws.advance_animations();
                    }
                }
            }
        }

        self.ocean.free_mut().advance_animations();
    }

    pub fn are_animations_ongoing(&self, output: Option<&Output>) -> bool {
        // Keep advancing animations if we might need to scroll the view.
        if let Some(dnd) = &self.dnd {
            if output.is_none_or(|output| *output == dnd.output) {
                return true;
            }
        }

        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if output.is_none_or(|output| *output == move_.output) {
                if move_.tile.are_animations_ongoing() {
                    return true;
                }

                // Keep advancing animations if we might need to scroll the view.
                if !move_.is_floating || self.overview_open {
                    return true;
                }
            }
        }

        if self
            .overview_progress
            .as_ref()
            .is_some_and(|p| p.is_animation())
        {
            return true;
        }

        for mon in self.monitors() {
            if output.is_some_and(|output| mon.output != *output) {
                continue;
            }

            if mon.are_animations_ongoing(&self.ocean) {
                return true;
            }

            // Free windows are ocean-level, so a free window animating anywhere keeps frames
            // coming: its camera might be any output (and it can be dragged into view mid-move).
            if self.ocean.free().are_animations_ongoing() {
                return true;
            }
        }

        false
    }

    pub fn update_render_elements(&mut self, output: Option<&Output>) {
        let _span = tracy_client::span!("Layout::update_render_elements");

        self.update_render_elements_time = self.clock.now();

        let zoom = self.overview_zoom();
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if output.is_none_or(|output| move_.output == *output) {
                let pos_within_output = move_.tile_render_location(zoom);

                // We're not on any specific workspace so we can't compute a "workspace view" rect.
                // Let's instead compute a rect relative to the output.
                //
                // FIXME: we could make the colors match up better in the overview by figuring out
                // where a centered workspace would currently be, and computing the view rect
                // against that. Since most of the time the dragged window will be on a centered
                // workspace.
                let view_rect =
                    Rectangle::new(pos_within_output.upscale(-1.), output_size(&move_.output))
                        .downscale(zoom);

                move_.tile.update_render_elements(true, view_rect);
            }
        }

        self.update_insert_hint(output);

        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        else {
            if output.is_some() {
                error!("update_render_elements called with no monitors but Some output");
            }
            return;
        };

        for (idx, mon) in monitors.iter_mut().enumerate() {
            if output.is_none_or(|output| mon.output == *output) {
                let is_active = self.is_active
                    && idx == *active_monitor_idx
                    && !matches!(self.interactive_move, Some(InteractiveMoveState::Moving(_)));
                mon.set_overview_progress(self.overview_progress.as_ref());
                mon.update_render_elements(&mut self.ocean, is_active);
            }
        }

        // Free windows are ocean-level: they take their view config from the active monitor,
        // and are visible through every camera whose view they intersect.
        let free_config = self.active_monitor_ref().map(|mon| {
            (
                mon.view_size(),
                mon.scale(),
                mon.transform(),
                mon.clock.clone(),
                mon.options.clone(),
            )
        });

        let is_active = self.is_active
            && !matches!(self.interactive_move, Some(InteractiveMoveState::Moving(_)));

        if let Some((view_size, scale, transform, clock, options)) = free_config {
            self.ocean
                .free_mut()
                .update_config(view_size, scale, transform, clock, options);
        }

        let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
            return;
        };
        for mon in monitors {
            if output.is_some_and(|output| mon.output != *output) {
                continue;
            }

            let view_rect = mon.ocean_view_rect(&self.ocean);
            self.ocean.free_mut().update_render_elements(is_active, view_rect);
        }
    }

    pub fn update_shaders(&mut self) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            move_.tile.update_shaders();
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    mon.update_shaders(&mut self.ocean);
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    if let Some(ws) = self.ocean.workspace_mut(id) {
                        ws.update_shaders();
                    }
                }
            }
        }

        self.ocean.free_mut().update_shaders();
    }

    fn update_insert_hint(&mut self, output: Option<&Output>) {
        let _span = tracy_client::span!("Layout::update_insert_hint");

        for mon in self.monitor_set.monitors_mut() {
            mon.insert_hint = None;
        }

        if !matches!(self.interactive_move, Some(InteractiveMoveState::Moving(_))) {
            return;
        }
        let Some(InteractiveMoveState::Moving(move_)) = self.interactive_move.take() else {
            unreachable!()
        };
        if output.is_some_and(|out| &move_.output != out) {
            self.interactive_move = Some(InteractiveMoveState::Moving(move_));
            return;
        }

        let _span = tracy_client::span!("Layout::update_insert_hint::update");

        if let Some(mon) = self.monitor_set.monitor_for_output_mut(&move_.output) {
            let zoom = mon.overview_zoom();
            let (insert_ws, geo) = mon.insert_position(&self.ocean, move_.pointer_pos_within_output);
            match insert_ws {
                InsertWorkspace::Existing(ws_id) => {
                    let idx = mon.idx_of_ws(ws_id).unwrap();
                    let ws = self
                        .ocean
                        .workspace_mut(mon.island_ids[idx])
                        .expect("island missing from ocean");
                    let pos_within_workspace =
                        (move_.pointer_pos_within_output - geo.loc).downscale(zoom);
                    let position = if move_.is_floating {
                        InsertPosition::Floating
                    } else {
                        ws.scrolling_insert_position(pos_within_workspace)
                    };

                    let border_width = move_.tile.effective_border_width().unwrap_or(0.);
                    let corner_radius = move_
                        .tile
                        .window()
                        .geometry_corner_radius()
                        .expanded_by(border_width as f32);
                    mon.insert_hint = Some(InsertHint {
                        workspace: insert_ws,
                        position,
                        corner_radius,
                    });
                }
                InsertWorkspace::NewIsland => {
                    let position = if move_.is_floating {
                        InsertPosition::Floating
                    } else {
                        InsertPosition::NewColumn(0)
                    };
                    mon.insert_hint = Some(InsertHint {
                        workspace: insert_ws,
                        position,
                        corner_radius: CornerRadius::default(),
                    });
                }
            }
        }

        self.interactive_move = Some(InteractiveMoveState::Moving(move_));
    }

    pub fn ensure_named_workspace(&mut self, ws_config: &WorkspaceConfig) {
        if self.find_workspace_by_name(&ws_config.name.0).is_some() {
            return;
        }

        let clock = self.clock.clone();
        let options = self.options.clone();

        match &mut self.monitor_set {
            MonitorSet::Normal {
                monitors,
                primary_idx,
                active_monitor_idx,
            } => {
                // Islands are shared: a named workspace becomes an island placed to the right of
                // the active one, and every monitor gets a view of it.
                let mon = &mut monitors[*active_monitor_idx];

                let ws = Workspace::new_with_config(
                    mon.output.clone(),
                    Some(ws_config.clone()),
                    clock,
                    options,
                );

                let offset = mon.island_placement_offset();
                let anchor = mon.island_ids.get(mon.active_workspace_idx).copied();
                let origin = anchor
                    .and_then(|id| self.ocean.island(id))
                    .map(|island| island.origin + offset)
                    .unwrap_or_default();

                let mut island = Island::new(ws);
                island.origin = origin;
                let id = self.ocean.insert(island);

                self.sync_view_orders();
                let _ = id;
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                let ws =
                    Workspace::new_with_config_no_outputs(Some(ws_config.clone()), clock, options);
                island_ids.insert(0, self.ocean.insert(Island::new(ws)));
            }
        }
    }

    pub fn update_config(&mut self, config: &Config) {
        // Update workspace-specific config for all named workspaces.
        for ws in self.workspaces_mut() {
            let Some(name) = ws.name() else { continue };
            if let Some(config) = config.workspaces.iter().find(|w| &w.name.0 == name) {
                ws.update_layout_config(config.layout.clone().map(|x| x.0));
            }
        }

        self.update_options(Options::from_config(config));
    }

    fn update_options(&mut self, options: Options) {
        let options = Rc::new(options);

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            let view_size = output_size(&move_.output);
            let scale = move_.output.current_scale().fractional_scale();
            let options = Options::clone(&options)
                .with_merged_layout(move_.output_config.as_ref())
                .with_merged_layout(move_.workspace_config.as_ref().map(|(_, c)| c))
                .adjusted_for_scale(scale);
            move_.tile.update_config(view_size, scale, Rc::new(options));
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    mon.update_config(&mut self.ocean, options.clone());
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    if let Some(ws) = self.ocean.workspace_mut(id) {
                        ws.update_config(options.clone());
                    }
                }
            }
        }

        self.options = options;
    }

    pub fn toggle_width(&mut self, forwards: bool) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.toggle_width(forwards);
    }

    pub fn toggle_window_width(&mut self, window: Option<&W::Id>, forwards: bool) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.toggle_window_width(window, forwards);
    }

    pub fn toggle_window_height(&mut self, window: Option<&W::Id>, forwards: bool) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.toggle_window_height(window, forwards);
    }

    pub fn toggle_full_width(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.toggle_full_width();
    }

    pub fn set_column_width(&mut self, change: SizeChange) {
        // Free windows are in no column, so this sizes the focused free window instead.
        if let Some(id) = self.free_move_target(None) {
            self.ocean.free_mut().set_window_width(Some(&id), change, true);
            return;
        }

        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.set_column_width(change);
    }

    pub fn set_window_width(&mut self, window: Option<&W::Id>, change: SizeChange) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        // Free windows are sized directly: they are in no column.
        if let Some(id) = self.free_move_target(window) {
            self.ocean.free_mut().set_window_width(Some(&id), change, true);
            return;
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.set_window_width(window, change);
    }

    pub fn set_window_height(&mut self, window: Option<&W::Id>, change: SizeChange) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        // Free windows are sized directly: they are in no column.
        if let Some(id) = self.free_move_target(window) {
            self.ocean.free_mut().set_window_height(Some(&id), change, true);
            return;
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.set_window_height(window, change);
    }

    pub fn reset_window_height(&mut self, window: Option<&W::Id>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        let workspace = if let Some(window) = window {
            Some(
                self.workspaces_mut()
                    .find(|ws| ws.has_window(window))
                    .unwrap(),
            )
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.reset_window_height(window);
    }

    pub fn expand_column_to_available_width(&mut self) {
        let Some(workspace) = self.active_workspace_mut() else {
            return;
        };
        workspace.expand_column_to_available_width();
    }

    pub fn toggle_window_floating(&mut self, window: Option<&W::Id>) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                move_.is_floating = !move_.is_floating;

                // When going to floating, restore the floating window size.
                if move_.is_floating {
                    let floating_size = move_.tile.floating_window_size;
                    let win = move_.tile.window_mut();
                    let mut size =
                        floating_size.unwrap_or_else(|| win.expected_size().unwrap_or_default());

                    // Apply min/max size window rules. If requesting a concrete size, apply
                    // completely; if requesting (0, 0), apply only when min/max results in a fixed
                    // size.
                    let min_size = win.min_size();
                    let max_size = win.max_size();
                    size.w = ensure_min_max_size_maybe_zero(size.w, min_size.w, max_size.w);
                    size.h = ensure_min_max_size_maybe_zero(size.h, min_size.h, max_size.h);

                    win.request_size_once(size, true);

                    // Animate the tile back to opaque.
                    move_.tile.animate_alpha(
                        INTERACTIVE_MOVE_ALPHA,
                        1.,
                        self.options.animations.window_movement.0,
                    );

                    // Unlock the view on the workspaces.
                    for ws in self.workspaces_mut() {
                        ws.dnd_scroll_gesture_end();
                    }
                } else {
                    // Animate the tile back to semitransparent.
                    move_.tile.animate_alpha(
                        1.,
                        INTERACTIVE_MOVE_ALPHA,
                        self.options.animations.window_movement.0,
                    );
                    move_.tile.hold_alpha_animation_after_done();
                }

                return;
            }
        }

        // Floating means free: the window leaves its island for the ocean, or returns.
        self.toggle_window_free(window);
    }

    pub fn set_window_floating(&mut self, window: Option<&W::Id>, floating: bool) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                if move_.is_floating != floating {
                    self.toggle_window_floating(window);
                }
                return;
            }
        }

        let Some(id) = window.cloned().or_else(|| self.focus().map(|win| win.id().clone())) else {
            return;
        };

        if self.is_window_free(&id) != floating {
            self.toggle_window_free(Some(&id));
        }
    }

    /// Focus the active free window, if there is one.
    pub fn focus_floating(&mut self) {
        if let Some(id) = self.ocean.free().active_window_id().cloned() {
            self.activate_window(&id);
        }
    }

    /// Focus the active island's active window (leaving the free space).
    pub fn focus_tiling(&mut self) {
        let Some(mon) = self.active_monitor_ref() else {
            return;
        };

        let win = mon.active_window(&self.ocean).map(|win| win.id().clone());
        if let Some(id) = win {
            self.activate_window(&id);
        }
    }

    /// Focus the other side: free windows if an island window is focused, and back.
    pub fn switch_focus_floating_tiling(&mut self) {
        if self.focus_is_free_window() {
            self.focus_tiling();
        } else {
            self.focus_floating();
        }
    }

    pub fn move_floating_window(
        &mut self,
        id: Option<&W::Id>,
        x: PositionChange,
        y: PositionChange,
        animate: bool,
    ) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if id.is_none() || id == Some(move_.tile.window().id()) {
                return;
            }
        }

        // Free windows are the ocean's floating windows: move them in ocean coordinates.
        // Fixed amounts are ocean logical pixels; proportions are relative to the view, like
        // niri's floating positions are relative to the working area.
        if let Some(id) = self.free_move_target(id) {
            let Some(mon) = self.active_monitor_ref() else {
                return;
            };
            let view = mon.view_size();
            let view_origin = mon.camera_home_ocean(&self.ocean) + mon.camera.pan;

            let Some(current) = self.ocean.free().position(&id) else {
                return;
            };

            let resolve = |change: PositionChange, len: f64, origin: f64, current: f64| match change {
                PositionChange::SetFixed(v) => v,
                PositionChange::SetProportion(fraction) => origin + fraction * len,
                PositionChange::AdjustFixed(v) => current + v,
                PositionChange::AdjustProportion(fraction) => current + fraction * len,
            };

            let pos = Point::from((
                resolve(x, view.w, view_origin.x, current.x),
                resolve(y, view.h, view_origin.y, current.y),
            ));

            self.ocean.free_mut().move_to(&id, pos, animate);
            return;
        }

        let workspace = if let Some(id) = id {
            Some(self.workspaces_mut().find(|ws| ws.has_window(id)).unwrap())
        } else {
            self.active_workspace_mut()
        };

        let Some(workspace) = workspace else {
            return;
        };
        workspace.move_floating_window(id, x, y, animate);
    }

    /// Resolves the free window that a move applies to, if any.
    fn free_move_target(&self, id: Option<&W::Id>) -> Option<W::Id> {
        match id {
            Some(id) => self.ocean.free().has_window(id).then(|| id.clone()),
            None => self.ocean.free().active_window_id().cloned(),
        }
    }

    pub fn focus_output(&mut self, output: &Output) {
        if let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        {
            for (idx, mon) in monitors.iter().enumerate() {
                if &mon.output == output {
                    *active_monitor_idx = idx;
                    return;
                }
            }
        }
    }

    pub fn move_to_output(
        &mut self,
        window: Option<&W::Id>,
        output: &Output,
        target_ws_idx: Option<usize>,
        activate: ActivateWindow,
    ) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        if let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        {
            let new_idx = monitors
                .iter()
                .position(|mon| &mon.output == output)
                .unwrap();

            let (mon_idx, ws_idx) = if let Some(window) = window {
                monitors
                    .iter()
                    .enumerate()
                    .find_map(|(mon_idx, mon)| {
                        mon.island_ids
                            .iter()
                            .position(|&id| {
                                self.ocean
                                    .workspace(id)
                                    .expect("island missing from ocean")
                                    .has_window(window)
                            })
                            .map(|ws_idx| (mon_idx, ws_idx))
                    })
                    .unwrap()
            } else {
                let mon_idx = *active_monitor_idx;
                let mon = &monitors[mon_idx];
                (mon_idx, mon.active_workspace_idx)
            };

            let workspace_idx = target_ws_idx.unwrap_or(monitors[new_idx].active_workspace_idx);
            if mon_idx == new_idx && ws_idx == workspace_idx {
                return;
            }

            let mon = &monitors[new_idx];
            if mon.island_ids.len() <= workspace_idx {
                return;
            }

            let ws_id = mon.island_ids[workspace_idx];

            let mon = &mut monitors[mon_idx];
            let activate = activate.map_smart(|| {
                window.is_none_or(|win| {
                    mon_idx == *active_monitor_idx
                        && mon.active_window(&self.ocean).map(|win| win.id()) == Some(win)
                })
            });
            let activate = if activate {
                ActivateWindow::Yes
            } else {
                ActivateWindow::No
            };

            let ws = self
                .ocean
                .workspace_mut(mon.island_ids[ws_idx])
                .expect("island missing from ocean");
            let Some(window) = window.or_else(|| ws.active_window().map(|win| win.id())) else {
                return;
            };
            let window = window.clone();

            let transaction = Transaction::new();
            let mut removed = ws.remove_tile(&window, transaction);

            removed.tile.stop_move_animations();

            let mon = &mut monitors[new_idx];
            mon.add_tile(
                &mut self.ocean,
                removed.tile,
                MonitorAddWindowTarget::Workspace {
                    id: ws_id,
                    column_idx: None,
                },
                activate,
                true,
                removed.width,
                removed.is_full_width,
                removed.is_floating,
                None,
            );
            if activate.map_smart(|| false) {
                *active_monitor_idx = new_idx;
            }

            let mon = &mut monitors[mon_idx];
            if mon.workspace_switch.is_none() {
                monitors[mon_idx].clean_up_workspaces(&mut self.ocean);
            }
        }
    }

    pub fn move_column_to_output(
        &mut self,
        output: &Output,
        target_ws_idx: Option<usize>,
        activate: bool,
    ) {
        if let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        {
            let new_idx = monitors
                .iter()
                .position(|mon| &mon.output == output)
                .unwrap();

            let current = &monitors[*active_monitor_idx];
            let ws_id = current.island_ids[current.active_workspace_idx];

            let fl_is_active = self
                .ocean
                .workspace(ws_id)
                .expect("island missing from ocean")
                .floating_is_active();

            if fl_is_active {
                self.move_to_output(None, output, None, ActivateWindow::Smart);
                return;
            }

            let Some(column) = self
                .ocean
                .workspace_mut(ws_id)
                .expect("island missing from ocean")
                .remove_active_column()
            else {
                return;
            };

            let workspace_idx = target_ws_idx
                .unwrap_or(monitors[new_idx].active_workspace_idx)
                .min(monitors[new_idx].island_ids.len() - 1);
            self.add_column_by_idx(new_idx, workspace_idx, column, activate);
        }
    }

    pub fn move_workspace_to_output(&mut self, output: &Output) -> bool {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &self.monitor_set
        else {
            return false;
        };

        let idx = monitors[*active_monitor_idx].active_workspace_idx;
        self.move_workspace_to_output_by_id(idx, None, output)
    }

    // FIXME: accept workspace by id
    pub fn move_workspace_to_output_by_id(
        &mut self,
        old_idx: usize,
        old_output: Option<Output>,
        new_output: &Output,
    ) -> bool {
        let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        else {
            return false;
        };

        let current_idx = if let Some(old_output) = old_output {
            monitors
                .iter()
                .position(|mon| mon.output == old_output)
                .unwrap()
        } else {
            *active_monitor_idx
        };
        let target_idx = monitors
            .iter()
            .position(|mon| mon.output == *new_output)
            .unwrap();

        let current = &mut monitors[current_idx];

        if current.island_ids.len() <= old_idx {
            return false;
        }

        // Do not do anything if the output is already correct
        if current_idx == target_idx {
            // Just update the original output since this is an explicit movement action.
            let ws_id = current.island_ids[old_idx];
            if let Some(ws) = self.ocean.workspace_mut(ws_id) {
                ws.original_outputs = vec![OutputId::new(&current.output)];
            }

            return false;
        }

        // Only switch active monitor if the workspace to be moved is the currently focused one on
        // the current monitor.
        let activate =
            current_idx == *active_monitor_idx && old_idx == current.active_workspace_idx;

        let mut ws = current.remove_workspace_by_idx(&mut self.ocean, old_idx);
        ws.original_outputs = vec![OutputId::new(new_output)];

        let target = &mut monitors[target_idx];
        target.insert_workspace(&mut self.ocean, ws, target.active_workspace_idx + 1, activate);

        if activate {
            *active_monitor_idx = target_idx;
        }

        activate
    }

    pub fn set_fullscreen(&mut self, id: &W::Id, is_fullscreen: bool) {
        // Check if this is a request to unset the windowed fullscreen state.
        if !is_fullscreen {
            let mut handled = false;
            self.with_windows_mut(|window, _| {
                if window.id() == id && window.is_pending_windowed_fullscreen() {
                    window.request_windowed_fullscreen(false);
                    handled = true;
                }
            });
            if handled {
                return;
            }
        }

        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == id {
                return;
            }
        }

        // Free windows fullscreen by covering the view, remembering where they were.
        if self.ocean.free().has_window(id) {
            if let Some(origin) = self.free_view_origin() {
                self.ocean
                    .free_mut()
                    .set_window_fullscreen(id, is_fullscreen, origin, true, None);
            }
            return;
        }

        for ws in self.workspaces_mut() {
            if ws.has_window(id) {
                ws.set_fullscreen(id, is_fullscreen);
                return;
            }
        }
    }

    /// Ocean position of the active camera's view top-left, for placing fullscreen free windows.
    fn free_view_origin(&self) -> Option<Point<f64, Logical>> {
        let mon = self.active_monitor_ref()?;
        Some(mon.camera_home_ocean(&self.ocean) + mon.camera.pan)
    }

    pub fn toggle_fullscreen(&mut self, id: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == id {
                return;
            }
        }

        if self.ocean.free().has_window(id) {
            let is_fullscreen = self
                .ocean
                .free()
                .tile(id)
                .is_some_and(|tile| tile.window().pending_sizing_mode().is_fullscreen());
            self.set_fullscreen(id, !is_fullscreen);
            return;
        }

        for ws in self.workspaces_mut() {
            if ws.has_window(id) {
                ws.toggle_fullscreen(id);
                return;
            }
        }
    }

    pub fn toggle_windowed_fullscreen(&mut self, id: &W::Id) {
        let (_, window) = self.windows().find(|(_, win)| win.id() == id).unwrap();
        if window.pending_sizing_mode().is_fullscreen() {
            // Remove the real fullscreen.
            for ws in self.workspaces_mut() {
                if ws.has_window(id) {
                    ws.set_fullscreen(id, false);
                    break;
                }
            }
        }

        // Resolve the target value up front rather than toggling inside the walk: islands are
        // shared, so the same window is visited once per monitor that views its island, and a
        // toggle would flip it back. `request_windowed_fullscreen` is a no-op when unchanged.
        let value = !self
            .windows()
            .find(|(_, win)| win.id() == id)
            .map(|(_, win)| win.is_pending_windowed_fullscreen())
            .unwrap_or(false);

        self.with_windows_mut(|window, _| {
            if window.id() == id {
                window.request_windowed_fullscreen(value);
            }
        });
    }

    pub fn set_maximized(&mut self, id: &W::Id, maximize: bool) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == id {
                return;
            }
        }

        // Free windows maximize by filling the view, remembering where they were.
        if self.ocean.free().has_window(id) {
            if let Some(origin) = self.free_view_origin() {
                self.ocean
                    .free_mut()
                    .set_window_maximized(id, maximize, origin, true, None);
            }
            return;
        }

        for ws in self.workspaces_mut() {
            if ws.has_window(id) {
                ws.set_maximized(id, maximize);
                return;
            }
        }
    }

    pub fn toggle_maximized(&mut self, id: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == id {
                return;
            }
        }

        for ws in self.workspaces_mut() {
            if ws.has_window(id) {
                ws.toggle_maximized(id);
                return;
            }
        }
    }

    pub fn workspace_switch_gesture_begin(&mut self, output: &Output, is_touchpad: bool) {
        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => unreachable!(),
        };

        for monitor in monitors {
            // Cancel the gesture on other outputs.
            if &monitor.output != output {
                monitor.workspace_switch_gesture_end(None);
                continue;
            }

            monitor.workspace_switch_gesture_begin(is_touchpad);
        }
    }

    pub fn workspace_switch_gesture_update(
        &mut self,
        delta_y: f64,
        timestamp: Duration,
        is_touchpad: bool,
    ) -> Option<Option<Output>> {
        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => return None,
        };

        for monitor in monitors {
            if let Some(refresh) =
                monitor.workspace_switch_gesture_update(delta_y, timestamp, is_touchpad)
            {
                if refresh {
                    return Some(Some(monitor.output.clone()));
                } else {
                    return Some(None);
                }
            }
        }

        None
    }

    pub fn workspace_switch_gesture_end(&mut self, is_touchpad: Option<bool>) -> Option<Output> {
        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => return None,
        };

        for monitor in monitors {
            if monitor.workspace_switch_gesture_end(is_touchpad) {
                return Some(monitor.output.clone());
            }
        }

        None
    }

    pub fn view_offset_gesture_begin(
        &mut self,
        output: &Output,
        workspace_idx: Option<usize>,
        is_touchpad: bool,
    ) {
        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => unreachable!(),
        };

        for monitor in monitors {
            for (idx, &id) in monitor.island_ids.iter().enumerate() {
                let ws = self
                    .ocean
                    .workspace_mut(id)
                    .expect("island missing from ocean");
                // Cancel the gesture on other workspaces.
                if &monitor.output != output
                    || idx != workspace_idx.unwrap_or(monitor.active_workspace_idx)
                {
                    ws.view_offset_gesture_end(None);
                    continue;
                }

                ws.view_offset_gesture_begin(is_touchpad);
            }
        }
    }

    pub fn view_offset_gesture_update(
        &mut self,
        delta_x: f64,
        timestamp: Duration,
        is_touchpad: bool,
    ) -> Option<Option<Output>> {
        let zoom = self.overview_zoom();
        let delta_x = delta_x / zoom;

        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => return None,
        };

        for monitor in monitors {
            for &id in monitor.island_ids.iter() {
                let ws = self
                    .ocean
                    .workspace_mut(id)
                    .expect("island missing from ocean");
                if let Some(refresh) =
                    ws.view_offset_gesture_update(delta_x, timestamp, is_touchpad)
                {
                    if refresh {
                        return Some(Some(monitor.output.clone()));
                    } else {
                        return Some(None);
                    }
                }
            }
        }

        None
    }

    pub fn view_offset_gesture_end(&mut self, is_touchpad: Option<bool>) -> Option<Output> {
        let monitors = match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => monitors,
            MonitorSet::NoOutputs { .. } => return None,
        };

        for monitor in monitors {
            for &id in monitor.island_ids.iter() {
                let ws = self
                    .ocean
                    .workspace_mut(id)
                    .expect("island missing from ocean");
                if ws.view_offset_gesture_end(is_touchpad) {
                    return Some(monitor.output.clone());
                }
            }
        }

        None
    }

    pub fn overview_gesture_begin(&mut self) {
        self.overview_open = true;

        let value = self.overview_progress.take().map_or(0., |p| p.value());
        let gesture = OverviewGesture {
            tracker: SwipeTracker::new(),
            start: value,
            value,
        };
        self.overview_progress = Some(OverviewProgress::Gesture(gesture));

        self.set_monitors_overview_state();
    }

    pub fn overview_gesture_update(&mut self, delta_y: f64, timestamp: Duration) -> Option<bool> {
        let Some(OverviewProgress::Gesture(gesture)) = &mut self.overview_progress else {
            return None;
        };

        gesture.tracker.push(delta_y, timestamp);

        let total_height = OVERVIEW_GESTURE_MOVEMENT;
        let pos = gesture.tracker.pos() / total_height;
        let new_value = gesture.start + pos;
        let new_value = OVERVIEW_GESTURE_RUBBER_BAND.clamp(0., 1., new_value);

        if gesture.value == new_value {
            return Some(false);
        }

        gesture.value = new_value;
        self.set_monitors_overview_state();

        Some(true)
    }

    pub fn overview_gesture_end(&mut self) -> bool {
        let Some(OverviewProgress::Gesture(gesture)) = &mut self.overview_progress else {
            return false;
        };

        // Take into account any idle time between the last event and now.
        let now = self.clock.now_unadjusted();
        gesture.tracker.push(0., now);

        let total_height = OVERVIEW_GESTURE_MOVEMENT;

        let mut velocity = gesture.tracker.velocity() / total_height;
        let current_pos = gesture.tracker.pos() / total_height;
        let pos = gesture.tracker.projected_end_pos() / total_height;

        let new_value = gesture.start + pos;
        let new_value = new_value.clamp(0., 1.).round();

        velocity *=
            OVERVIEW_GESTURE_RUBBER_BAND.clamp_derivative(0., 1., gesture.start + current_pos);

        self.overview_open = new_value == 1.;
        self.overview_progress = Some(OverviewProgress::Animation(Animation::new(
            self.clock.clone(),
            gesture.value,
            new_value,
            velocity,
            self.options.animations.overview_open_close.0,
        )));

        self.set_monitors_overview_state();

        true
    }

    pub fn interactive_move_begin(
        &mut self,
        window_id: W::Id,
        output: &Output,
        start_pos_within_output: Point<f64, Logical>,
    ) -> bool {
        if self.interactive_move.is_some() {
            return false;
        }

        // Free windows are dragged in ocean coordinates instead of being inserted anywhere.
        if self.ocean.free().has_window(&window_id) {
            if self.monitor_for_output(output).is_none() {
                return false;
            }

            // Dragging a fullscreen or maximized window takes it out of that state and restores
            // the size it had before, like niri's floating layer did on the way out.
            let mode = self
                .windows()
                .find(|(_, win)| win.id() == &window_id)
                .map(|(_, win)| win.pending_sizing_mode());
            match mode {
                Some(mode) if mode.is_fullscreen() => self.set_fullscreen(&window_id, false),
                Some(mode) if mode.is_maximized() => self.set_maximized(&window_id, false),
                _ => (),
            }

            let Some(mon) = self.monitor_for_output(output) else {
                return false;
            };
            let pointer_ocean = mon.output_to_ocean(&self.ocean, start_pos_within_output);
            let Some(pos) = self.ocean.free().position(&window_id) else {
                return false;
            };

            self.free_drag = Some(FreeWindowDrag {
                window: window_id,
                output: output.clone(),
                grab_offset: pointer_ocean - pos,
                pointer_ocean,
                _phantom: std::marker::PhantomData,
            });
            return true;
        }

        let Some((mon, (ws, ws_geo))) = self.monitors().find_map(|mon| {
            mon.workspaces_with_render_geo(&self.ocean)
                .find(|(ws, _)| ws.has_window(&window_id))
                .map(|rv| (mon, rv))
        }) else {
            return false;
        };

        if mon.output() != output {
            return false;
        }

        let zoom = mon.overview_zoom();

        let is_floating = ws.is_floating(&window_id);
        let (tile, tile_offset, _visible) = ws
            .tiles_with_render_positions()
            .find(|(tile, _, _)| tile.window().id() == &window_id)
            .unwrap();
        let window_offset = tile.window_loc();

        let tile_pos = ws_geo.loc + tile_offset.upscale(zoom);

        let pointer_offset_within_window =
            start_pos_within_output - tile_pos - window_offset.upscale(zoom);
        let window_size = tile.window_size().upscale(zoom);
        let pointer_ratio_within_window = (
            f64::clamp(pointer_offset_within_window.x / window_size.w, 0., 1.),
            f64::clamp(pointer_offset_within_window.y / window_size.h, 0., 1.),
        );

        self.interactive_move = Some(InteractiveMoveState::Starting {
            window_id,
            pointer_delta: Point::from((0., 0.)),
            pointer_ratio_within_window,
        });

        for mon in self.monitor_set.monitors_mut() {
            mon.dnd_scroll_gesture_begin();
        }

        // Lock the view for scrolling interactive move.
        if !is_floating {
            for ws in self.workspaces_mut() {
                ws.dnd_scroll_gesture_begin();
            }
        }

        true
    }

    pub fn interactive_move_update(
        &mut self,
        window: &W::Id,
        delta: Point<f64, Logical>,
        output: Output,
        pointer_pos_within_output: Point<f64, Logical>,
    ) -> bool {
        if let Some(drag) = &self.free_drag {
            if &drag.window != window {
                return false;
            }
            let grab_offset = drag.grab_offset;

            if let Some(drag) = &mut self.free_drag {
                drag.output = output.clone();
            }

            // Edge-panning changes the camera transform. Apply it before converting the pointer
            // to ocean coordinates, otherwise the window jumps back or snaps to a stale island.
            self.pan_camera_for_drag(&output, pointer_pos_within_output, delta);

            // Free drags use the absolute pointer position: the window stays pinned to the
            // cursor, and snapping pulls it into alignment with nearby edges.
            let pointer_ocean = match self.monitor_for_output(&output) {
                Some(mon) => mon.output_to_ocean(&self.ocean, pointer_pos_within_output),
                None => return false,
            };

            if let Some(drag) = &mut self.free_drag {
                drag.pointer_ocean = pointer_ocean;
            }
            let pos = pointer_ocean - grab_offset;

            let (snapped, guides) = self.snap_free_position_with_guides(window, pos);
            self.free_snap = Some(guides);
            self.ocean.free_mut().move_to(window, snapped, false);

            return true;
        }

        let Some(state) = self.interactive_move.take() else {
            return false;
        };

        match state {
            InteractiveMoveState::Starting {
                window_id,
                mut pointer_delta,
                pointer_ratio_within_window,
            } => {
                if window_id != *window {
                    self.interactive_move = Some(InteractiveMoveState::Starting {
                        window_id,
                        pointer_delta,
                        pointer_ratio_within_window,
                    });
                    return false;
                }

                let zoom = self.overview_zoom();
                let delta = delta.downscale(zoom);

                pointer_delta += delta;

                let (cx, cy) = (pointer_delta.x, pointer_delta.y);
                let sq_dist = cx * cx + cy * cy;

                let factor = RubberBand {
                    stiffness: 1.0,
                    limit: 0.5,
                }
                .band(sq_dist / INTERACTIVE_MOVE_START_THRESHOLD);

                let (is_floating, tile, workspace_config) = self
                    .workspaces_mut()
                    .find(|ws| ws.has_window(&window_id))
                    .map(|ws| {
                        let workspace_config = ws.layout_config().cloned().map(|c| (ws.id(), c));
                        (
                            ws.is_floating(&window_id),
                            ws.tiles_mut()
                                .find(|tile| *tile.window().id() == window_id)
                                .unwrap(),
                            workspace_config,
                        )
                    })
                    .unwrap();
                tile.interactive_move_offset = pointer_delta.upscale(factor);

                // Put it back to be able to easily return.
                self.interactive_move = Some(InteractiveMoveState::Starting {
                    window_id: window_id.clone(),
                    pointer_delta,
                    pointer_ratio_within_window,
                });

                if !is_floating && sq_dist < INTERACTIVE_MOVE_START_THRESHOLD {
                    return true;
                }

                let output_config = self
                    .monitors()
                    .find(|mon| mon.output() == &output)
                    .and_then(|mon| mon.layout_config().cloned());

                // If the pointer is currently on the window's own output, then we can animate the
                // window movement from its current (rubberbanded and possibly moved away) position
                // to the pointer. Otherwise, we just teleport it as the layout code is not aware
                // of monitor positions.
                //
                // FIXME: when and if the layout code knows about monitor positions, this will be
                // potentially animatable.
                let mut tile_pos = None;
                if let Some((mon, (ws, ws_geo))) = self.monitors().find_map(|mon| {
                    mon.workspaces_with_render_geo(&self.ocean)
                        .find(|(ws, _)| ws.has_window(window))
                        .map(|rv| (mon, rv))
                }) {
                    if mon.output() == &output {
                        let (_, tile_offset, _) = ws
                            .tiles_with_render_positions()
                            .find(|(tile, _, _)| tile.window().id() == window)
                            .unwrap();

                        let zoom = mon.overview_zoom();
                        tile_pos = Some((ws_geo.loc + tile_offset.upscale(zoom), zoom));
                    }
                }

                // Clear it before calling remove_window() to avoid running interactive_move_end()
                // in the middle of interactive_move_update() and the confusion that causes.
                self.interactive_move = None;

                // Unset fullscreen before removing the tile. This will restore its size properly,
                // and move it to floating if needed, so we don't have to deal with that here.
                let ws = self
                    .workspaces_mut()
                    .find(|ws| ws.has_window(&window_id))
                    .unwrap();
                ws.set_fullscreen(window, false);
                ws.set_maximized(window, false);

                let RemovedTile {
                    mut tile,
                    width,
                    is_full_width,
                    is_floating,
                } = self.remove_window(window, Transaction::new()).unwrap();

                tile.stop_move_animations();
                tile.interactive_move_offset = Point::from((0., 0.));
                tile.window().output_enter(&output);
                tile.window().set_preferred_scale_transform(
                    output.current_scale(),
                    output.current_transform(),
                );

                let view_size = output_size(&output);
                let scale = output.current_scale().fractional_scale();
                let options = Options::clone(&self.options)
                    .with_merged_layout(output_config.as_ref())
                    .with_merged_layout(workspace_config.as_ref().map(|(_, c)| c))
                    .adjusted_for_scale(scale);
                tile.update_config(view_size, scale, Rc::new(options));

                if is_floating {
                    // Unlock the view in case we locked it moving a fullscreen window that is
                    // going to unfullscreen to floating.
                    for ws in self.workspaces_mut() {
                        ws.dnd_scroll_gesture_end();
                    }
                } else {
                    // Animate to semitransparent.
                    tile.animate_alpha(
                        1.,
                        INTERACTIVE_MOVE_ALPHA,
                        self.options.animations.window_movement.0,
                    );
                    tile.hold_alpha_animation_after_done();
                }

                let drag_output = output.clone();

                let mut data = InteractiveMoveData {
                    tile,
                    output,
                    pointer_pos_within_output,
                    width,
                    is_full_width,
                    is_floating,
                    pointer_ratio_within_window,
                    output_config,
                    workspace_config,
                };

                if let Some((tile_pos, zoom)) = tile_pos {
                    let new_tile_pos = data.tile_render_location(zoom);
                    data.tile
                        .animate_move_from((tile_pos - new_tile_pos).downscale(zoom));
                }

                self.interactive_move = Some(InteractiveMoveState::Moving(data));

                // Pushing against the view's edge pulls the camera along, so a window can be
                // dragged onto open ocean.
                self.pan_camera_for_drag(&drag_output, pointer_pos_within_output, delta);
            }
            InteractiveMoveState::Moving(mut move_) => {
                if window != move_.tile.window().id() {
                    self.interactive_move = Some(InteractiveMoveState::Moving(move_));
                    return false;
                }

                let mut ws_id = None;
                if let Some(mon) = self.monitor_for_output(&output) {
                    let (insert_ws, _) = mon.insert_position(&self.ocean, move_.pointer_pos_within_output);
                    if let InsertWorkspace::Existing(id) = insert_ws {
                        ws_id = Some(id);
                    }
                }

                // If moved over a different workspace, reset the config override.
                let mut update_config = false;
                if let Some((id, _)) = &move_.workspace_config {
                    if Some(*id) != ws_id {
                        move_.workspace_config = None;
                        update_config = true;
                    }
                }

                if output != move_.output {
                    move_.tile.window().output_leave(&move_.output);
                    move_.tile.window().output_enter(&output);
                    move_.tile.window().set_preferred_scale_transform(
                        output.current_scale(),
                        output.current_transform(),
                    );
                    move_.output = output.clone();
                    self.focus_output(&output);

                    move_.output_config = self
                        .monitor_for_output(&output)
                        .and_then(|mon| mon.layout_config().cloned());

                    update_config = true;
                }

                if update_config {
                    let view_size = output_size(&output);
                    let scale = output.current_scale().fractional_scale();
                    let options = Options::clone(&self.options)
                        .with_merged_layout(move_.output_config.as_ref())
                        .with_merged_layout(move_.workspace_config.as_ref().map(|(_, c)| c))
                        .adjusted_for_scale(scale);
                    move_.tile.update_config(view_size, scale, Rc::new(options));
                }

                move_.pointer_pos_within_output = pointer_pos_within_output;

                let drag_output = move_.output.clone();
                self.interactive_move = Some(InteractiveMoveState::Moving(move_));

                // Pushing against the view's edge pulls the camera along, so a window can be
                // dragged onto open ocean.
                self.pan_camera_for_drag(&drag_output, pointer_pos_within_output, delta);
            }
        }

        true
    }

    pub fn interactive_move_end(&mut self, window: &W::Id) {
        if let Some(drag) = &self.free_drag {
            if &drag.window == window {
                self.free_drag = None;
                self.free_snap = None;

                // Dropped over an island, the window joins that island's strip; anywhere
                // else it stays free where it was dropped (snapping already aligned it).
                self.attach_dropped_free_window(window);
                return;
            }
        }

        let Some(move_) = &self.interactive_move else {
            return;
        };

        let move_ = match move_ {
            InteractiveMoveState::Starting { window_id, .. } => {
                if window_id != window {
                    return;
                }

                let Some(InteractiveMoveState::Starting { window_id, .. }) =
                    self.interactive_move.take()
                else {
                    unreachable!()
                };

                for mon in self.monitor_set.monitors_mut() {
                    mon.dnd_scroll_gesture_end();
                }

                for ws in self.workspaces_mut() {
                    if let Some(tile) = ws.tiles_mut().find(|tile| *tile.window().id() == window_id)
                    {
                        let offset = tile.interactive_move_offset;
                        tile.interactive_move_offset = Point::from((0., 0.));
                        tile.animate_move_from(offset);
                    }

                    // Unlock the view on the workspaces, but if the moved window was active,
                    // preserve that.
                    let moved_tile_was_active =
                        ws.active_window().is_some_and(|win| *win.id() == window_id);

                    ws.dnd_scroll_gesture_end();

                    if moved_tile_was_active {
                        ws.activate_window(&window_id);
                    }
                }

                return;
            }
            InteractiveMoveState::Moving(move_) => move_,
        };

        if window != move_.tile.window().id() {
            return;
        }

        let Some(InteractiveMoveState::Moving(mut move_)) = self.interactive_move.take() else {
            unreachable!()
        };

        for mon in self.monitor_set.monitors_mut() {
            mon.dnd_scroll_gesture_end();
        }

        // Unlock the view on the workspaces.
        if !move_.is_floating {
            for ws in self.workspaces_mut() {
                ws.dnd_scroll_gesture_end();
            }

            // Also animate the tile back to opaque.
            move_.tile.animate_alpha(
                INTERACTIVE_MOVE_ALPHA,
                1.,
                self.options.animations.window_movement.0,
            );
        }

        // Dragging in the overview shouldn't switch the workspace and so on.
        let allow_to_activate_workspace = !self.overview_open;

        // Dropped on open ocean, the window leaves its strip and becomes a free window, right
        // where it was dropped. (The island it came from is view-sized, so this needs a panned
        // or zoomed-out camera, a second monitor's column, or the keyboard toggle.)
        if let Some(mon) = self.monitor_for_output(&move_.output) {
            let pointer_ocean = mon.output_to_ocean(&self.ocean, move_.pointer_pos_within_output);

            if self.island_containing(pointer_ocean).is_none() {
                let zoom = mon.overview_zoom();
                let tile_output_loc = move_.tile_render_location(zoom);
                let free_pos = mon.output_to_ocean(&self.ocean, tile_output_loc);

                let mut tile = move_.tile;
                tile.stop_move_animations();
                tile.interactive_move_offset = Point::from((0., 0.));

                if !tile.is_moving_between_workspaces() {
                    tile.animate_alpha(
                        INTERACTIVE_MOVE_ALPHA,
                        1.,
                        self.options.animations.window_movement.0,
                    );
                }

                // Free windows take their sizing config from the active monitor.
                if let Some(mon) = self.active_monitor_ref() {
                    tile.update_config(
                        mon.view_size(),
                        mon.scale().fractional_scale(),
                        mon.options.clone(),
                    );
                }

                self.ocean.free_mut().add_tile(tile, free_pos, true);
                return;
            }
        }

        // Resolve the drop before touching the monitor set: a new island may need creating.
        let pointer_ocean = self
            .monitor_for_output(&move_.output)
            .map(|mon| mon.output_to_ocean(&self.ocean, move_.pointer_pos_within_output))
            .unwrap_or_default();

        let drop = self
            .monitor_for_output(&move_.output)
            .map(|mon| mon.insert_position(&self.ocean, move_.pointer_pos_within_output));

        // Dropped on open ocean: create the island now, centred on the pointer.
        let created_island = match drop.as_ref().map(|&(insert_ws, _)| insert_ws) {
            Some(InsertWorkspace::NewIsland) => {
                let size = self
                    .monitor_for_output(&move_.output)
                    .map(|mon| mon.view_size())
                    .unwrap_or_else(|| Size::from((1280., 720.)));
                let origin = pointer_ocean - size.to_point().downscale(2.);

                Some(self.add_island_at(origin, None))
            }
            _ => None,
        };

        match &mut self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => {
                let (mon, insert_ws, position, offset, zoom) =
                    if let Some(mon) = monitors.iter_mut().find(|mon| mon.output == move_.output) {
                        let zoom = mon.overview_zoom();

                        let (insert_ws, geo) = drop.unwrap_or_else(|| mon.insert_position(&self.ocean, move_.pointer_pos_within_output));
                        let (position, offset) = match insert_ws {
                            InsertWorkspace::Existing(ws_id) => {
                                let ws_idx = mon.idx_of_ws(ws_id).unwrap();

                                let position = {
                                    let pos_within_workspace =
                                        (move_.pointer_pos_within_output - geo.loc).downscale(zoom);
                                    let ws = self
                                        .ocean
                                        .workspace_mut(mon.island_ids[ws_idx])
                                        .expect("island missing from ocean");
                                    ws.scrolling_insert_position(pos_within_workspace)
                                };

                                (position, Some(geo.loc))
                            }
                            InsertWorkspace::NewIsland => {
                                let position = if move_.is_floating {
                                    InsertPosition::Floating
                                } else {
                                    InsertPosition::NewColumn(0)
                                };

                                (position, None)
                            }
                        };

                        (mon, insert_ws, position, offset, zoom)
                    } else {
                        let mon = &mut monitors[*active_monitor_idx];
                        let zoom = mon.overview_zoom();
                        // No point in trying to use the pointer position on the wrong output.
                        let ws_id = mon.island_ids[0];
                        let ws = self
                            .ocean
                            .workspace(ws_id)
                            .expect("island missing from ocean");
                        let ws_geo = mon.workspaces_render_geo(&self.ocean).next().unwrap();

                        let position = ws.scrolling_insert_position(Point::from((0., 0.)));

                        let insert_ws = InsertWorkspace::Existing(ws_id);
                        (mon, insert_ws, position, Some(ws_geo.loc), zoom)
                    };

                let win_id = move_.tile.window().id().clone();
                let tile_render_loc = move_.tile_render_location(zoom);

                let ws_idx = match insert_ws {
                    InsertWorkspace::Existing(ws_id) => mon.idx_of_ws(ws_id).unwrap(),
                    InsertWorkspace::NewIsland => mon
                        .idx_of_ws(created_island.expect("new island must exist"))
                        .expect("new island missing from view order"),
                };

                // Floating during a drag means "drop this on the ocean as a free window".
                if move_.is_floating {
                    let mut tile = move_.tile;
                    tile.stop_move_animations();
                    tile.interactive_move_offset = Point::from((0., 0.));
                    tile.animate_alpha(
                        INTERACTIVE_MOVE_ALPHA,
                        1.,
                        self.options.animations.window_movement.0,
                    );

                    let pos = pointer_ocean - tile.tile_size().to_point().downscale(2.);
                    self.ocean.free_mut().add_tile(tile, pos, true);
                    return;
                }

                match position {
                    InsertPosition::NewColumn(column_idx) => {
                        let ws_id = mon.island_ids[ws_idx];
                        mon.add_tile(
                            &mut self.ocean,
                            move_.tile,
                            MonitorAddWindowTarget::Workspace {
                                id: ws_id,
                                column_idx: Some(column_idx),
                            },
                            ActivateWindow::Yes,
                            allow_to_activate_workspace,
                            move_.width,
                            move_.is_full_width,
                            false,
                            None,
                        );
                    }
                    InsertPosition::InColumn(column_idx, tile_idx) => {
                        mon.add_tile_to_column(
                            &mut self.ocean,
                            ws_idx,
                            column_idx,
                            Some(tile_idx),
                            move_.tile,
                            true,
                            allow_to_activate_workspace,
                        );
                    }
                    InsertPosition::Floating => {
                        let mut tile = move_.tile;
                        tile.floating_pos = None;

                        match insert_ws {
                            InsertWorkspace::Existing(_) => {
                                if let Some(offset) = offset {
                                    let pos = (tile_render_loc - offset).downscale(zoom);
                                    let pos = self
                                        .ocean
                                        .workspace(mon.island_ids[ws_idx])
                                        .expect("island missing from ocean")
                                        .floating_logical_to_size_frac(pos);
                                    tile.floating_pos = Some(pos);
                                } else {
                                    error!(
                                        "offset unset for inserting a floating tile \
                                         to existing workspace"
                                    );
                                }
                            }
                            InsertWorkspace::NewIsland => {
                                // When putting a floating tile on a new workspace, we don't really
                                // have a good pre-existing position.
                            }
                        }

                        // Set the floating size so it takes into account any window resizing that
                        // took place during the move.
                        if let Some(size) = tile.window().expected_size() {
                            tile.floating_window_size = Some(size);
                        }

                        let ws_id = mon.island_ids[ws_idx];
                        mon.add_tile(
                            &mut self.ocean,
                            tile,
                            MonitorAddWindowTarget::Workspace {
                                id: ws_id,
                                column_idx: None,
                            },
                            ActivateWindow::Yes,
                            allow_to_activate_workspace,
                            move_.width,
                            move_.is_full_width,
                            true,
                            None,
                        );
                    }
                }

                // needed because empty_workspace_above_first could have modified the idx
                let (found_id, ws_geo) = mon
                    .workspace_geos_with_ids(&self.ocean, false)
                    .find(|(id, _)| {
                        self.ocean
                            .workspace(*id)
                            .expect("island missing from ocean")
                            .tiles_with_render_positions()
                            .any(|(tile, _, _)| tile.window().id() == &win_id)
                    })
                    .unwrap();
                let (tile, tile_offset) = self
                    .ocean
                    .workspace_mut(found_id)
                    .expect("island missing from ocean")
                    .tiles_with_render_positions_mut(false)
                    .find(|(tile, _)| tile.window().id() == &win_id)
                    .unwrap();
                let new_tile_render_loc = ws_geo.loc + tile_offset.upscale(zoom);

                tile.animate_move_from((tile_render_loc - new_tile_render_loc).downscale(zoom));

                // Interactive move into floating barely animates (it doesn't really move after
                // being dropped), so setting it as moving between workspaces would just cause it to
                // awkwardly sit unclipped for a moment before the animation runs out.
                if !matches!(position, InsertPosition::Floating) {
                    tile.set_anim_y_between_workspaces();
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                if island_ids.is_empty() {
                    let ws = Workspace::new_no_outputs(
                        self.clock.clone(),
                        self.options.clone(),
                    );
                    island_ids.push(self.ocean.insert(Island::new(ws)));
                }
                let ws = self
                    .ocean
                    .workspace_mut(island_ids[0])
                    .expect("island missing from ocean");

                // No point in trying to use the pointer position without outputs.
                ws.add_tile(
                    move_.tile,
                    WorkspaceAddWindowTarget::Auto,
                    ActivateWindow::Yes,
                    move_.width,
                    move_.is_full_width,
                    move_.is_floating,
                    None,
                );
            }
        }
    }

    pub fn interactive_move_is_moving_above_output(&self, output: &Output) -> bool {
        let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move else {
            return false;
        };

        move_.output == *output
    }

    pub fn dnd_update(&mut self, output: Output, pointer_pos_within_output: Point<f64, Logical>) {
        let begin_gesture = self.dnd.is_none();

        self.dnd = Some(DndData {
            output,
            pointer_pos_within_output,
            hold: None,
        });

        if begin_gesture {
            for mon in self.monitor_set.monitors_mut() {
                mon.dnd_scroll_gesture_begin();
            }

            for ws in self.workspaces_mut() {
                ws.dnd_scroll_gesture_begin();
            }
        }
    }

    pub fn dnd_end(&mut self) {
        if self.dnd.is_none() {
            return;
        }

        self.dnd = None;

        for mon in self.monitor_set.monitors_mut() {
            mon.dnd_scroll_gesture_end();
        }

        for ws in self.workspaces_mut() {
            ws.dnd_scroll_gesture_end();
        }
    }

    pub fn interactive_resize_begin(&mut self, window: W::Id, edges: ResizeEdge) -> bool {
        if self.ocean.free().has_window(&window) {
            return self.ocean.free_mut().interactive_resize_begin(window, edges);
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(&window) {
                            return ws.interactive_resize_begin(window, edges);
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(&window) {
                        return ws.interactive_resize_begin(window, edges);
                    }
                }
            }
        }

        false
    }

    pub fn interactive_resize_update(
        &mut self,
        window: &W::Id,
        delta: Point<f64, Logical>,
    ) -> bool {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return false;
            }
        }

        if self.ocean.free().has_window(window) {
            return self.ocean.free_mut().interactive_resize_update(window, delta);
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            return ws.interactive_resize_update(window, delta);
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        return ws.interactive_resize_update(window, delta);
                    }
                }
            }
        }

        false
    }

    pub fn interactive_resize_end(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        if self.ocean.free().has_window(window) {
            self.ocean.free_mut().interactive_resize_end(Some(window));
            return;
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            ws.interactive_resize_end(Some(window));
                            return;
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        ws.interactive_resize_end(Some(window));
                        return;
                    }
                }
            }
        }
    }

    pub fn move_workspace_down(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_workspace_down(&mut self.ocean);
    }

    pub fn move_workspace_up(&mut self) {
        let Some(monitor) = self.monitor_set.active_monitor_mut() else {
            return;
        };
        monitor.move_workspace_up(&mut self.ocean);
    }

    pub fn move_workspace_to_idx(
        &mut self,
        reference: Option<(Option<Output>, usize)>,
        new_idx: usize,
    ) {
        let (monitor, old_idx) = if let Some((output, old_idx)) = reference {
            let monitor = if let Some(output) = output {
                let Some(monitor) = self.monitor_set.monitor_for_output_mut(&output) else {
                    return;
                };
                monitor
            } else {
                // In case a numbered workspace reference is used, assume the active monitor
                let Some(monitor) = self.monitor_set.active_monitor_mut() else {
                    return;
                };
                monitor
            };

            (monitor, old_idx)
        } else {
            let Some(monitor) = self.monitor_set.active_monitor_mut() else {
                return;
            };
            let index = monitor.active_workspace_idx;
            (monitor, index)
        };

        monitor.move_workspace_to_idx(&mut self.ocean, old_idx, new_idx);
    }

    pub fn set_workspace_name(&mut self, name: String, reference: Option<WorkspaceReference>) {
        // ignore the request if the name is already used by another workspace
        if self.find_workspace_by_name(&name).is_some() {
            return;
        }

        let ws = if let Some(reference) = reference {
            self.find_workspace_by_ref(reference)
        } else {
            self.active_workspace_mut()
        };
        let Some(ws) = ws else {
            return;
        };

        ws.name.replace(name);

        let wsid = ws.id();

        // if `empty_workspace_above_first` is set and `ws` is the first
        // workspace on a monitor, another empty workspace needs to
        // be added before.
        // Conversely, if `ws` was the last workspace on a monitor, an
        // empty workspace needs to be added after.

        if let MonitorSet::Normal {
            monitors,
            active_monitor_idx,
            ..
        } = &mut self.monitor_set
        {
            let monitor = &mut monitors[*active_monitor_idx];
            if monitor.options.layout.empty_workspace_above_first
                && monitor
                    .island_ids
                    .first()
                    .is_some_and(|&first| first == wsid)
            {
                monitor.add_workspace_top(&mut self.ocean);
            }
            if monitor
                .island_ids
                .last()
                .is_some_and(|&last| last == wsid)
            {
                monitor.add_workspace_bottom(&mut self.ocean);
            }
        }
    }

    pub fn unset_workspace_name(&mut self, reference: Option<WorkspaceReference>) {
        let ws = if let Some(reference) = reference {
            self.find_workspace_by_ref(reference)
        } else {
            self.active_workspace_mut()
        };
        let Some(ws) = ws else {
            return;
        };
        let id = ws.id();

        self.unname_workspace_by_id(id);
    }

    pub fn set_monitors_overview_state(&mut self) {
        let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set else {
            return;
        };

        for mon in monitors {
            mon.overview_open = self.overview_open;
            mon.set_overview_progress(self.overview_progress.as_ref());
        }
    }

    pub fn toggle_overview(&mut self) {
        self.overview_open = !self.overview_open;

        let from = self.overview_progress.take().map_or(0., |p| p.value());
        let to = if self.overview_open { 1. } else { 0. };

        self.overview_progress = Some(OverviewProgress::Animation(Animation::new(
            self.clock.clone(),
            from,
            to,
            0.,
            self.options.animations.overview_open_close.0,
        )));

        self.set_monitors_overview_state();
    }

    pub fn open_overview(&mut self) -> bool {
        if self.overview_open {
            return false;
        }

        self.toggle_overview();
        true
    }

    pub fn close_overview(&mut self) -> bool {
        if !self.overview_open {
            return false;
        }

        self.toggle_overview();
        true
    }

    pub fn toggle_overview_to_workspace(&mut self, ws_idx: usize) {
        let config = self.options.animations.overview_open_close.0;
        if let Some(mon) = self.monitor_set.active_monitor_mut() {
            mon.activate_workspace_with_anim_config(ws_idx, Some(config));
        }
        self.toggle_overview();
    }

    pub fn start_open_animation_for_window(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        for ws in self.workspaces_mut() {
            if ws.start_open_animation(window) {
                return;
            }
        }
    }

    pub fn store_unmap_snapshot(
        &mut self,
        renderer: &mut GlesRenderer,
        xray: Option<&mut Xray>,
        xray_has_blocked_out_layers: bool,
        window: &W::Id,
    ) {
        let _span = tracy_client::span!("Layout::store_unmap_snapshot");

        let zoom = self.overview_zoom();

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if move_.tile.window().id() == window {
                let pos_within_output = move_.tile_render_location(zoom);

                // Computation matches update_render_elements().
                let view_rect =
                    Rectangle::new(pos_within_output.upscale(-1.), output_size(&move_.output))
                        .downscale(zoom);
                move_.tile.update_render_elements(false, view_rect);

                move_.tile.store_unmap_snapshot_if_empty(
                    renderer,
                    xray,
                    xray_has_blocked_out_layers,
                    XrayPos::new(pos_within_output, zoom),
                );
                return;
            }
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for (id, geo) in mon.workspace_geos_with_ids(&self.ocean, false).collect::<Vec<_>>() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            ws.store_unmap_snapshot_if_empty(
                                renderer,
                                xray,
                                xray_has_blocked_out_layers,
                                XrayPos::new(geo.loc, zoom),
                                window,
                            );
                            return;
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        ws.store_unmap_snapshot_if_empty(
                            renderer,
                            xray,
                            xray_has_blocked_out_layers,
                            XrayPos::default(),
                            window,
                        );
                        return;
                    }
                }
            }
        }
    }

    pub fn clear_unmap_snapshot(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if move_.tile.window().id() == window {
                let _ = move_.tile.take_unmap_snapshot();
                return;
            }
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            ws.clear_unmap_snapshot(window);
                            return;
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        ws.clear_unmap_snapshot(window);
                        return;
                    }
                }
            }
        }
    }

    pub fn start_close_animation_for_window(
        &mut self,
        renderer: &mut GlesRenderer,
        window: &W::Id,
        blocker: TransactionBlocker,
    ) {
        let _span = tracy_client::span!("Layout::start_close_animation_for_window");

        // Free windows animate at their ocean position, so the animation follows the camera.
        if self.ocean.free().has_window(window) {
            let mut free = self.ocean.free_mut();
            free.start_close_animation_for_window(renderer, window, blocker);
            return;
        }

        let zoom = self.overview_zoom();

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if move_.tile.window().id() == window {
                let Some(snapshot) = move_.tile.take_unmap_snapshot() else {
                    return;
                };
                let tile_pos = move_.tile_render_location(zoom);
                let tile_size = move_.tile.tile_size();

                let output = move_.output.clone();
                let pointer_pos_within_output = move_.pointer_pos_within_output;
                let Some(mon) = self.monitor_set.monitor_for_output_mut(&output) else {
                    return;
                };
                let Some((ws, ws_geo)) = mon.workspace_under(&self.ocean, pointer_pos_within_output) else {
                    return;
                };
                let idx = mon.idx_of_ws(ws.id()).unwrap();
                let ws = self
                    .ocean
                    .workspace_mut(mon.island_ids[idx])
                    .expect("island missing from ocean");

                let tile_pos = tile_pos - ws_geo.loc;
                ws.start_close_animation_for_tile(renderer, snapshot, tile_size, tile_pos, blocker);
                return;
            }
        }

        match &mut self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                for mon in monitors {
                    for &id in mon.island_ids.iter() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");
                        if ws.has_window(window) {
                            ws.start_close_animation_for_window(renderer, window, blocker);
                            return;
                        }
                    }
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    if ws.has_window(window) {
                        ws.start_close_animation_for_window(renderer, window, blocker);
                        return;
                    }
                }
            }
        }
    }

    pub fn render_interactive_move_for_output<R: EuropaRenderer>(
        &self,
        ctx: RenderCtx<R>,
        output: &Output,
        push: &mut dyn FnMut(RescaleRenderElement<TileRenderElement<R>>),
    ) {
        if self.update_render_elements_time != self.clock.now() {
            error!("clock moved between updating render elements and rendering");
        }

        let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move else {
            return;
        };

        if &move_.output != output {
            return;
        }

        let scale = Scale::from(move_.output.current_scale().fractional_scale());
        let camera_zoom = self
            .monitor_set
            .monitor_for_output(output)
            .map(|mon| mon.camera.zoom)
            .unwrap_or(1.);
        let zoom = self.overview_zoom() * camera_zoom;
        // The dragged tile is tracked in view coordinates; subtract the camera pan (scaled by
        // the camera zoom, like the layout it is being moved into) so it stays aligned with it.
        let pan = self
            .monitor_set
            .monitor_for_output(output)
            .map(|mon| mon.camera.pan.upscale(mon.camera.zoom))
            .unwrap_or_default();
        let pos_in_backdrop = move_.tile_render_location(zoom) - pan;
        let xray_pos = XrayPos::new(pos_in_backdrop, zoom);

        move_
            .tile
            .render(ctx, pos_in_backdrop, xray_pos, true, &mut |elem| {
                push(RescaleRenderElement::from_element(
                    elem,
                    pos_in_backdrop.to_physical_precise_round(scale),
                    zoom,
                ));
            });
    }

    pub fn refresh(&mut self, is_active: bool) {
        // Shared islands: view orders can hold ids the ocean dropped during cleanup.
        self.prune_dangling_islands();

        let _span = tracy_client::span!("Layout::refresh");

        self.is_active = is_active;

        let mut ongoing_scrolling_dnd = self.dnd.is_some().then_some(true);

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            let win = move_.tile.window_mut();

            win.set_active_in_column(true);
            win.set_floating(move_.is_floating);
            win.set_activated(true);

            win.set_interactive_resize(None);

            win.set_bounds(output_size(&move_.output).to_i32_round());

            win.send_pending_configure();
            win.refresh();

            ongoing_scrolling_dnd.get_or_insert(!move_.is_floating);
        } else if let Some(InteractiveMoveState::Starting { window_id, .. }) =
            &self.interactive_move
        {
            ongoing_scrolling_dnd.get_or_insert_with(|| {
                let (_, _, ws) = self
                    .workspaces()
                    .find(|(_, _, ws)| ws.has_window(window_id))
                    .unwrap();
                !ws.is_floating(window_id)
            });
        }

        let mut island_claims: HashMap<IslandId, (bool, bool)> = HashMap::new();

        match &mut self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => {
                for (idx, mon) in monitors.iter_mut().enumerate() {
                    let is_active = self.is_active
                        && idx == *active_monitor_idx
                        && !matches!(self.interactive_move, Some(InteractiveMoveState::Moving(_)));

                    if ongoing_scrolling_dnd.is_some() && self.overview_open {
                        // Begin the scroll on new monitors and when opening the overview.
                        mon.dnd_scroll_gesture_begin();
                    } else if !self.overview_open {
                        mon.dnd_scroll_gesture_end();
                    }

                    for (ws_idx, &id) in mon.island_ids.iter().enumerate() {
                        // Islands are shared, so each one is refreshed once, with the strongest
                        // claim from the cameras looking at it (a second refresh with weaker
                        // flags would toggle window activation back and forth).
                        // is_active is monitor-level (the monitor has focus); is_focused means this
                        // island is the one that camera is on.
                        let focused = is_active && ws_idx == mon.active_workspace_idx;
                        let entry = island_claims.entry(id).or_insert((false, false));
                        entry.0 |= is_active;
                        entry.1 |= focused;
                    }

                    // Gesture bookkeeping is per monitor, so it stays in this loop.
                    for (ws_idx, &id) in mon.island_ids.iter().enumerate() {
                        let ws = self
                            .ocean
                            .workspace_mut(id)
                            .expect("island missing from ocean");

                        if let Some(is_scrolling) = ongoing_scrolling_dnd {
                            // Lock or unlock the view for scrolling interactive move.
                            if is_scrolling {
                                ws.dnd_scroll_gesture_begin();
                            } else {
                                ws.dnd_scroll_gesture_end();
                            }
                        } else {
                            // Cancel the view offset gesture after workspace switches, moves, etc.
                            if !self.overview_open && ws_idx != mon.active_workspace_idx {
                                ws.view_offset_gesture_end(None);
                            }
                        }
                    }
                }

                // Refresh every island once, with its cameras' combined claim.
                let ocean = &mut self.ocean;
                for island in ocean.iter_mut() {
                    let (is_active, is_focused) = island_claims
                        .get(&island.id())
                        .copied()
                        .unwrap_or((false, false));
                    island.workspace.refresh(is_active, is_focused);
                }
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                for &id in island_ids.iter() {
                    let ws = self
                        .ocean
                        .workspace_mut(id)
                        .expect("island missing from ocean");
                    ws.refresh(false, false);
                    ws.view_offset_gesture_end(None);
                }
            }
        }

        // Free windows are refreshed like floating windows of the active monitor; they are
        // focused when they hold the layout's focus.
        let free_is_active = self.is_active
            && !matches!(self.interactive_move, Some(InteractiveMoveState::Moving(_)));

        // A free window is 'focused' when the active monitor's camera actually shows it: free
        // windows belong to no monitor, so their focus follows the camera looking at them.
        let free_view = self
            .active_monitor_ref()
            .map(|mon| mon.ocean_view_rect(&self.ocean));
        let free_is_focused = free_view.is_some_and(|view| {
            self.ocean
                .free()
                .tiles_with_positions()
                .any(|(tile, pos)| {
                    Rectangle::new(pos, tile.tile_size()).intersection(view).is_some()
                })
        });

        // Free windows are active exactly while the focused camera shows them: they belong to no
        // monitor, so 'deactivate-unfocused-windows' has nothing to refine here. While one is
        // being dragged, leave its size alone: the pointer decides where it lands.
        let allow_size_sync = self.free_drag.is_none();
        self.ocean.free_mut().refresh(
            free_is_active && free_is_focused,
            free_is_focused,
            allow_size_sync,
        );
    }

    pub fn workspaces(
        &self,
    ) -> impl Iterator<Item = (Option<&Monitor<W>>, usize, &Workspace<W>)> + '_ {
        let ocean = &self.ocean;
        let (iter_normal, iter_no_outputs) = match &self.monitor_set {
            MonitorSet::Normal { monitors, .. } => {
                let it = monitors.iter().flat_map(move |mon| {
                    mon.island_ids
                        .iter()
                        .enumerate()
                        .map(move |(idx, &id)| {
                            (
                                Some(mon),
                                idx,
                                ocean.workspace(id).expect("island missing from ocean"),
                            )
                        })
                });

                (Some(it), None)
            }
            MonitorSet::NoOutputs { island_ids, .. } => {
                let it = island_ids
                    .iter()
                    .enumerate()
                    .map(move |(idx, &id)| {
                        (
                            None,
                            idx,
                            ocean.workspace(id).expect("island missing from ocean"),
                        )
                    });

                (None, Some(it))
            }
        };

        let iter_normal = iter_normal.into_iter().flatten();
        let iter_no_outputs = iter_no_outputs.into_iter().flatten();
        iter_normal.chain(iter_no_outputs)
    }

    pub fn workspaces_mut(&mut self) -> impl Iterator<Item = &mut Workspace<W>> + '_ {
        // Islands are in exactly one stack, so iterating ocean covers them all.
        self.ocean.iter_mut().map(|island| &mut island.workspace)
    }

    pub fn windows(&self) -> impl Iterator<Item = (Option<&Monitor<W>>, &W)> {
        let moving_window = self
            .interactive_move
            .as_ref()
            .and_then(|x| x.moving())
            .map(|move_| (self.monitor_for_output(&move_.output), move_.tile.window()))
            .into_iter();

        let rest = self
            .workspaces()
            .flat_map(|(mon, _, ws)| ws.windows().map(move |win| (mon, win)));

        // Free windows belong to no monitor and no island; they live on the ocean.
        let free = self.ocean.free().tiles().map(|tile| (None, tile.window()));

        moving_window.chain(rest).chain(free)
    }

    pub fn has_window(&self, window: &W::Id) -> bool {
        self.windows().any(|(_, win)| win.id() == window)
    }

    pub fn is_overview_open(&self) -> bool {
        self.overview_open
    }
}

impl<W: LayoutElement> Default for MonitorSet<W> {
    fn default() -> Self {
        Self::NoOutputs {
            island_ids: vec![],
            _phantom: std::marker::PhantomData,
        }
    }
}

fn compute_overview_zoom(options: &Options, overview_progress: Option<f64>) -> f64 {
    // Clamp to some sane values.
    let zoom = options.overview.zoom.clamp(0.0001, 0.75);

    if let Some(p) = overview_progress {
        (1. - p * (1. - zoom)).max(0.0001)
    } else {
        1.
    }
}
