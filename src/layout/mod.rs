//! Window layout logic.
//!
//! Tethum implements scrollable tiling with dynamic workspaces. The scrollable tiling is mostly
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
//! Where possible, tethum tries to follow these principles with regards to outputs:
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

use std::mem;
use std::rc::Rc;
use std::time::Duration;

use tethum_config::utils::MergeWith as _;
use tethum_config::{CenterFocusedColumn, Config, CornerRadius, LayoutPart, PresetSize, Workspace as WorkspaceConfig, WorkspaceReference};
use tethum_ipc::{ColumnDisplay, PositionChange, SizeChange, WindowLayout};
use scrolling::ColumnWidth;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::output::{self, Output};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Scale, Serial, Size, Transform};
use tile::{Tile, TileRenderElement};
use workspace::{Workspace, WorkspaceId};

pub use self::monitor::MonitorRenderElement;
use self::monitor::Monitor;
use self::ocean::{Ocean, MAX_ZOOM, MIN_ZOOM};

use crate::animation::{Animation, Clock};
use crate::input::swipe_tracker::SwipeTracker;
use crate::layout::scrolling::ScrollDirection;
use crate::tethum_render_elements;
use crate::render_helpers::background_effect::BackgroundEffectElement;
use crate::render_helpers::offscreen::OffscreenData;
use crate::render_helpers::renderer::TethumRenderer;
use crate::render_helpers::sharp_bilinear::SharpBilinearRenderElement;
use crate::render_helpers::snapshot::RenderSnapshot;
use crate::render_helpers::solid_color::{SolidColorBuffer, SolidColorRenderElement};
use crate::render_helpers::texture::TextureBuffer;
use crate::render_helpers::xray::{Xray, XrayPos};
use crate::render_helpers::{BakedBuffer, RenderCtx};
use crate::rubber_band::RubberBand;
use crate::utils::transaction::{Transaction, TransactionBlocker};
use crate::utils::{
    ensure_min_max_size_maybe_zero, output_size, round_logical_in_physical_max1, ResizeEdge,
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
pub mod ties;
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

/// Snaps only the actively dragged edge of a resize, keeping the opposite edge fixed.
pub(super) fn snap_resize_axis(
    edges: &[f64],
    start: f64,
    len: f64,
    resize_start: bool,
) -> (f64, f64, Option<f64>) {
    let moving = if resize_start { start } else { start + len };
    let Some((delta, guide)) = edges
        .iter()
        .map(|edge| (*edge - moving, *edge))
        .filter(|(delta, _)| delta.abs() <= SNAP_DISTANCE)
        .min_by(|(a, _), (b, _)| a.abs().total_cmp(&b.abs()))
    else {
        return (start, len, None);
    };

    if resize_start {
        (start + delta, len - delta, Some(guide))
    } else {
        (start, len + delta, Some(guide))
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

/// Pointer needs to move this far to pull a window from the layout.
#[allow(dead_code)] // Free-canvas cutover: island interactive-move is gone.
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

tethum_render_elements! {
    LayoutElementRenderElement<R> => {
        Wayland = WaylandSurfaceRenderElement<R>,
        SharpWayland = SharpBilinearRenderElement<R>,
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
    fn update_config(&mut self, blur_config: tethum_config::Blur) {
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
    fn render<R: TethumRenderer>(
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
    fn render_normal<R: TethumRenderer>(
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
    fn render_popups<R: TethumRenderer>(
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
    /// Connected cameras. Every monitor is a camera on the shared free ocean.
    monitor_set: MonitorSet<W>,
    /// The ocean: every window at an ocean-absolute position.
    ocean: Ocean<W>,
    /// Whether the layout should draw as active.
    ///
    /// This normally indicates that the layout has keyboard focus, but not always. E.g. when the
    /// screenshot UI is open, it keeps the layout drawing as active.
    is_active: bool,
    /// Ongoing interactive move.
    interactive_move: Option<InteractiveMoveState<W>>,
    /// Ongoing drag-and-drop operation.
    dnd: Option<DndData<W>>,
    /// Ongoing drag of a free window.
    free_drag: Option<FreeWindowDrag<W>>,
    /// Snap guides for the ongoing free drag, in ocean coordinates.
    free_snap: Option<FreeSnap>,
    /// Ties between free windows, and the physics arranging the tied ones.
    ties: ties::Ties<W::Id>,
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
    /// No outputs are connected.
    NoOutputs {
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
    pub layout: tethum_config::Layout,
    pub animations: tethum_config::Animations,
    pub gestures: tethum_config::Gestures,
    pub overview: tethum_config::Overview,
    pub blur: tethum_config::Blur,
    // Debug flags.
    pub disable_resize_throttling: bool,
    pub disable_transactions: bool,
    pub deactivate_unfocused_windows: bool,
}

#[allow(clippy::large_enum_variant)]
#[allow(dead_code)] // Free-canvas cutover: island moves are gone; free-drag moves windows.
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
    #[allow(dead_code)] // Free-canvas cutover: every window is free.
    pub(self) is_floating: bool,
    /// Pointer location within the visual window geometry as ratio from geometry size.
    ///
    /// This helps the pointer remain inside the window as it resizes.
    pub(self) pointer_ratio_within_window: (f64, f64),
    /// Config overrides for the output where the window is currently located.
    ///
    /// Cached here to be accessible while an output is removed.
    pub(self) output_config: Option<tethum_config::LayoutPart>,
    /// Config overrides for the workspace where the window is currently located.
    ///
    /// To avoid sudden window changes when starting an interactive move, it will remember the
    /// config overrides for the workspace where the move originated from. As soon as the window
    /// moves over some different workspace though, this override will reset.
    pub(self) workspace_config: Option<(WorkspaceId, tethum_config::LayoutPart)>,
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
    /// Set while the pointer is on a camera locked onto the dragged window: the pointer's view
    /// position and the window's ocean position when it got there.
    ///
    /// Such a camera follows the window mid-drag, so the pointer's ocean position moves with the
    /// window it is positioning. The drag is measured on screen from this anchor instead.
    locked_anchor: Option<(Point<f64, Logical>, Point<f64, Logical>)>,
    /// _Phantom data for the window type.
    _phantom: std::marker::PhantomData<W>,
}

#[allow(dead_code)] // Free-canvas cutover: DnD workspace scrolling is gone.
#[derive(Debug)]
struct DndData<W: LayoutElement> {
    /// Output where the pointer is currently located.
    output: Output,
    /// Current pointer position within output.
    pointer_pos_within_output: Point<f64, Logical>,
    /// Ongoing DnD hold to activate something.
    hold: Option<DndHold<W>>,
}

#[allow(dead_code)] // Free-canvas cutover: DnD workspace scrolling is gone.
#[derive(Debug)]
struct DndHold<W: LayoutElement> {
    /// Time when we started holding on the target.
    start_time: Duration,
    target: DndHoldTarget<W::Id>,
}

#[allow(dead_code)] // Free-canvas cutover: DnD workspace scrolling is gone.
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
    #[allow(dead_code)] // Free-canvas cutover: tiles never leave the ocean.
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

    fn with_merged_layout(mut self, part: Option<&tethum_config::LayoutPart>) -> Self {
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
                _phantom: std::marker::PhantomData,
            },
            ocean: Ocean::new(),
            is_active: true,
            interactive_move: None,
            free_drag: None,
            free_snap: None,
            ties: ties::Ties::default(),
            dnd: None,
            clock,
            update_render_elements_time: Duration::ZERO,
            overview_open: false,
            overview_progress: None,
            options: Rc::new(options),
        }
    }

    fn with_options_and_workspaces(clock: Clock, _config: &Config, options: Options) -> Self {
        // Free canvas: no islands or workspace stacks exist. Windows open at ocean positions.
        Self::with_options(clock, options)
    }

    pub fn add_output(&mut self, output: Output, layout_config: Option<LayoutPart>) {
        // Free canvas: a new monitor is a camera on the shared ocean. Nothing is created.
        self.monitor_set = match mem::take(&mut self.monitor_set) {
            MonitorSet::Normal {
                mut monitors,
                primary_idx,
                active_monitor_idx,
            } => {
                let mut monitor = Monitor::new(
                    output,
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
                let mut monitor = Monitor::new(
                    output,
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

        self.refresh_free_config();
    }

    /// Pushes the active camera's view config into the free ocean, so newly opened
    /// windows size against a real view even before the first render pass.
    fn refresh_free_config(&mut self) {
        let active = self.active_monitor_idx();
        self.refresh_free_config_for(active);
    }

    /// [`Self::refresh_free_config`], for a specific camera by monitor index.
    fn refresh_free_config_for(&mut self, mon_idx: Option<usize>) {
        let Some((view_size, scale, transform, clock, options)) = mon_idx
            .and_then(|idx| self.monitor_ref_by_idx(idx))
            .map(|mon| {
                (
                    mon.view_size(),
                    mon.scale(),
                    mon.transform(),
                    mon.clock.clone(),
                    mon.options.clone(),
                )
            })
        else {
            return;
        };

        self.ocean
            .free_mut()
            .update_config(view_size, scale, transform, clock, options);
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
                monitors.remove(idx);

                // Windows stay in the ocean: they outlive the cameras looking at them.
                if monitors.is_empty() {
                    // Removed the last monitor.
                    MonitorSet::NoOutputs {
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
    }

    /// Free canvas: no columns exist; kept for the session-restore caller shape.
    pub fn add_column_by_idx(
        &mut self,
        _monitor_idx: usize,
        _workspace_idx: usize,
        _column: scrolling::Column<W>,
        _activate: bool,
    ) {
    }

    /// Adds a new window to the layout.
    ///
    /// Free canvas: every window opens free at an ocean position derived from its
    /// rules, relative to the target camera's view.
    ///
    /// Returns an output that the window was added to, if there were any outputs.
    #[allow(clippy::too_many_arguments)]
    pub fn add_window(
        &mut self,
        window: W,
        target: AddWindowTarget<W>,
        width: Option<PresetSize>,
        _height: Option<PresetSize>,
        _is_full_width: bool,
        _is_floating: bool,
        activate: ActivateWindow,
        // Cursor position within the output the window opens on, if the cursor is on it. A window
        // with no position rule opens centred on it.
        cursor: Option<Point<f64, Logical>>,
    ) -> Option<&Output> {
        let _ = width;

        // Which camera's view anchors the open position.
        let mon_idx = match &self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => match target {
                AddWindowTarget::Auto => Some(*active_monitor_idx),
                AddWindowTarget::Output(output) => monitors
                    .iter()
                    .position(|mon| mon.output == *output),
                AddWindowTarget::Workspace(_) => Some(*active_monitor_idx),
                AddWindowTarget::NextTo(_) => Some(*active_monitor_idx),
            },
            MonitorSet::NoOutputs { .. } => None,
        };

        self.refresh_free_config_for(mon_idx);

        // Build the tile from the target camera's view (or defaults headless).
        let tile = match mon_idx {
            Some(idx) => {
                let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
                    unreachable!()
                };
                monitors[idx].make_tile(window, Transaction::new())
            }
            None => Tile::new(
                window,
                Size::from((0., 0.)),
                1.,
                self.clock.clone(),
                self.options.clone(),
            ),
        };

        let rules = tile.window().rules().clone();
        let size = tile.tile_size();

        // Ocean position: rule position (or centred) relative to the camera's view.
        let origin = match mon_idx {
            Some(idx) => {
                let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
                    unreachable!()
                };
                let mon = &monitors[idx];
                mon.camera_home_ocean(&self.ocean) + mon.camera.pan
            }
            None => Point::from((0., 0.)),
        };
        let cursor = cursor.map(|cursor| {
            let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
                unreachable!()
            };
            monitors[mon_idx.unwrap()].output_to_view(cursor)
        });
        let pos = self
            .ocean
            .free()
            .new_window_position(&rules, size, cursor);

        self.ocean
            .free_mut()
            .add_tile(tile, origin + pos, activate != ActivateWindow::No);

        match &mut self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => {
                if activate.map_smart(|| false) {
                    if let Some(idx) = mon_idx {
                        *active_monitor_idx = idx;
                    }
                }
                mon_idx.map(|idx| &monitors[idx].output)
            }
            MonitorSet::NoOutputs { .. } => None,
        }
    }

    pub fn remove_window(
        &mut self,
        window: &W::Id,
        _transaction: Transaction,
    ) -> Option<RemovedTile<W>> {
        // A lock dies with its window, on every camera that held one.
        for mon in self.monitor_set.monitors_mut() {
            if mon.follow.as_ref() == Some(window) {
                mon.follow = None;
            }
        }

        // So do its ties.
        self.ties.remove_window(window);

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

        // Free canvas: every window lives on the ocean.
        if self.ocean.free().has_window(window) {
            let tile = self
                .ocean
                .free_mut()
                .remove_tile(window)
                .expect("window vanished between passes");

            return Some(RemovedTile {
                tile,
                // Not in a column; kept for the callers' shape.
                width: ColumnWidth::Proportion(1.),
                is_full_width: false,
                is_floating: true,
            });
        }

        None
    }

    pub fn descendants_added(&mut self, id: &W::Id) -> bool {
        if self.ocean.free_mut().descendants_added(id) {
            return true;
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
        }
    }

    /// Free canvas: no workspaces exist.
    pub fn find_workspace_by_id(&self, _id: WorkspaceId) -> Option<(usize, &Workspace<W>)> {
        None
    }

    /// Free canvas: no workspaces exist.
    pub fn find_workspace_by_name(&self, _workspace_name: &str) -> Option<(usize, &Workspace<W>)> {
        None
    }

    /// Free canvas: no workspaces exist.
    pub fn find_workspace_by_ref(
        &mut self,
        _reference: WorkspaceReference,
    ) -> Option<&mut Workspace<W>> {
        None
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

    /// Free canvas: no workspaces exist to unname.
    pub fn unname_workspace_by_id(&mut self, _id: WorkspaceId) {}

    pub fn find_window_and_output(&self, wl_surface: &WlSurface) -> Option<(&W, Option<&Output>)> {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().is_wl_surface(wl_surface) {
                return Some((move_.tile.window(), Some(&move_.output)));
            }
        }

        if let Some(window) = self.ocean.free().find_wl_surface(wl_surface) {
            return Some((window, None));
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

        None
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

        // Free canvas: windows belong to no workspace, so fit the popup horizontally within the
        // window and give it the full height of the camera view that shows the window.
        if let Some((tile, pos)) = self
            .ocean
            .free()
            .tiles_with_positions()
            .find(|(tile, _)| tile.window().id() == window)
        {
            let size = tile.window_size();
            let Some(mon) = self.active_monitor_ref() else {
                return Rectangle::from_size(size);
            };
            // The rect lives in window-local units, so divide the output-space numbers by the
            // view zoom to cover the whole visible height at any zoom.
            let zoom = mon.view_zoom();
            let screen_loc = mon.free_window_output_geo(&self.ocean, pos, size).loc;

            let mut target = Rectangle::from_size(Size::from((size.w, mon.view_size().h / zoom)));
            target.loc.y -= screen_loc.y / zoom;
            target.loc.y -= tile.window_loc().y;
            return target;
        }

        // Unreachable in the free-canvas model (there are no workspaces), but never panic when a
        // window cannot be placed: fall back to the active view.
        self.workspaces()
            .find_map(|(_, _, ws)| ws.popup_target_rect(window))
            .unwrap_or_else(|| {
                Rectangle::from_size(self.active_monitor_ref().map(|m| m.view_size()).unwrap_or_default())
            })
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

    pub fn scroll_amount_to_activate(&self, _window: &W::Id) -> f64 {
        0.
    }

    pub fn should_trigger_focus_follows_mouse_on(&self, window: &W::Id) -> bool {
        // Free canvas: no switches or animations exist to conflict with.
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return true;
            }
        }

        true
    }

    pub fn activate_window(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        // Free canvas: every window is free.
        self.ocean.free_mut().activate_window(window);
    }

    pub fn activate_window_without_raising(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        // Focus only: the window keeps its place in the stack. Hovering over a window that is
        // partly under another must not pull it on top.
        self.ocean.free_mut().activate_window_without_raising(window);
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
        None
    }

    pub fn active_workspace_mut(&mut self) -> Option<&mut Workspace<W>> {
        None
    }

    pub fn windows_for_output(&self, output: &Output) -> impl Iterator<Item = &W> + '_ {
        let moving_window = self
            .interactive_move
            .as_ref()
            .and_then(|x| x.moving())
            .filter(|move_| move_.output == *output)
            .map(|move_| move_.tile.window())
            .into_iter();

        // Free canvas: every window is visible to every camera through its view.
        let free_windows = self.ocean.free().tiles().map(|tile| tile.window());

        moving_window.chain(free_windows)
    }

    pub fn windows_for_output_mut(&mut self, output: &Output) -> impl Iterator<Item = &mut W> + '_ {
        let moving_window = self
            .interactive_move
            .as_mut()
            .and_then(|x| x.moving_mut())
            .filter(|move_| move_.output == *output)
            .map(|move_| move_.tile.window_mut())
            .into_iter();

        // Free canvas: every window is visible to every camera through its view.
        let free_windows = self.ocean.free_mut().tiles_mut().map(|tile| tile.window_mut());

        moving_window.chain(free_windows)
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

    }

    /// Free canvas: no view orders exist, so there is nothing to reconcile.
    pub fn prune_dangling_islands(&mut self) {}

    pub fn with_windows_mut(&mut self, mut f: impl FnMut(&mut W, Option<&Output>)) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            f(move_.tile.window_mut(), Some(&move_.output));
        }

        // Free windows belong to no output.
        for tile in self.ocean.free_mut().tiles_mut() {
            f(tile.window_mut(), None);
        }
    }

    fn active_monitor_idx(&self) -> Option<usize> {
        let MonitorSet::Normal {
            active_monitor_idx, ..
        } = &self.monitor_set
        else {
            return None;
        };
        Some(*active_monitor_idx)
    }

    fn monitor_ref_by_idx(&self, idx: usize) -> Option<&Monitor<W>> {
        let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
            return None;
        };
        monitors.get(idx)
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

    /// The ocean storage.
    pub fn ocean_mut(&mut self) -> &mut Ocean<W> {
        &mut self.ocean
    }

    pub fn ocean(&self) -> &Ocean<W> {
        &self.ocean
    }

    /// Free canvas: no view orders exist.
    pub fn sync_view_orders(&mut self) {}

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

        let (xs, ys) = self.snap_edges(Some(window));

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

    /// Edges of every free window, for snapping (excluding the dragged one).
    ///
    /// The windows tied to the dragged one are left out too: they come along with it, and
    /// snapping to something that follows you only holds you back.
    fn snap_edges(&self, exclude_window: Option<&W::Id>) -> (Vec<f64>, Vec<f64>) {
        let mut xs = Vec::new();
        let mut ys = Vec::new();

        let excluded = exclude_window.map(|window| self.ties.group_of(window));

        for (tile, other_pos) in self.ocean.free().tiles_with_positions() {
            if excluded.as_ref().is_some_and(|ids| ids.contains(tile.window().id())) {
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

        // A locked camera stays on its window: a drag pushing into its edge is not a pan, so it
        // does not break the lock. (Locked onto the dragged window itself, it follows the drag
        // anyway and never gets here.)
        if mon.follow.is_some() {
            return;
        }

        let pan = mon.drag_pan_delta(pointer_pos_within_output, pointer_delta);
        mon.camera.pan_by(pan);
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

    /// Every window is free on the ocean; this is always true.
    pub fn is_window_free(&self, window: &W::Id) -> bool {
        self.ocean.free().has_window(window)
    }

    /// Moves a free window by a delta, for tests and keyboard moves.
    #[cfg(test)]
    pub fn ocean_mut_free_move_by(&mut self, id: &W::Id, delta: Point<f64, Logical>) {
        self.ocean.free_mut().move_by(id, delta, true);
    }

    /// Every window is free; the toggle is a no-op returning whether the window exists.
    pub fn toggle_window_free(&mut self, window: Option<&W::Id>) -> bool {
        let Some(id) = window.cloned().or_else(|| self.focus().map(|win| win.id().clone()))
        else {
            return false;
        };

        self.ocean.free().has_window(&id)
    }

    /// Free canvas: a dropped free window stays free where it is.
    fn attach_dropped_free_window(&mut self, window: &W::Id) -> bool {
        let _ = window;
        false
    }

    /// Pans the camera of the monitor showing `output` by `delta`.
    ///
    /// Panning takes this camera back from a lock: its follow target is dropped first, so the
    /// camera stays where the user puts it. Locks on other cameras are untouched.
    ///
    /// Returns `false` if there's no such monitor.
    pub fn pan_camera(&mut self, output: &Output, delta: Point<f64, Logical>) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.follow = None;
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

    /// Moves the camera one zoom step.
    ///
    /// A step scales by a constant ratio (`1 + interval` in, its reciprocal out), so every step
    /// looks the same at any zoom level. Additive zoom steps would feel faster the further out
    /// the camera is, because the same absolute change is a bigger relative change there.
    pub fn step_zoom_camera(
        &mut self,
        output: &Output,
        interval: f64,
        direction: i32,
        anchor: Option<Point<f64, Logical>>,
    ) -> bool {
        if !interval.is_finite() || interval <= 0. || direction == 0 {
            return false;
        }
        let Some(current) = self.camera_zoom(output) else {
            return false;
        };

        let factor = if direction > 0 {
            1. + interval
        } else {
            1. / (1. + interval)
        };
        let target = (current * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (target - current).abs() < f64::EPSILON {
            return false;
        }
        self.zoom_camera(output, target / current, anchor)
    }

    /// Zooms the camera of the monitor showing `output` by `factor`.
    ///
    /// With `anchor` (an output-local point, usually the cursor), the ocean point under the
    /// anchor stays under it: the camera zooms about the pointer instead of the view center.
    ///
    /// A zoom is a camera event like a pan: it takes this camera back from a lock, so a locked
    /// camera keeps its zoom until the user zooms it.
    ///
    /// Returns `false` if there's no such monitor.
    pub fn zoom_camera(
        &mut self,
        output: &Output,
        factor: f64,
        anchor: Option<Point<f64, Logical>>,
    ) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.follow = None;

        let Some(anchor) = anchor else {
            mon.camera.zoom_by(factor);
            return true;
        };

        // Zooming keeps only the view center fixed; correct the pan by where the anchor's ocean
        // point moved, so that point lands back under the anchor.
        let before = mon.output_to_ocean(&self.ocean, anchor);
        mon.camera.zoom_by(factor);
        let after = mon.output_to_ocean(&self.ocean, anchor);
        mon.camera.pan += before - after;
        true
    }

    /// Resets the camera of the monitor showing `output` back home.
    pub fn reset_camera(&mut self, output: &Output) -> bool {
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };
        mon.follow = None;
        mon.camera = Default::default();
        true
    }
    /// Resets zoom to 1 and centers the ocean point currently under the cursor.
    pub fn reset_camera_at_cursor(
        &mut self,
        output: &Output,
        cursor: Point<f64, Logical>,
    ) -> bool {
        let Some((mon, ocean)) = self.monitor_and_ocean_mut(output) else {
            return false;
        };
        mon.follow = None;
        let ocean_point = mon.output_to_ocean(ocean, cursor);
        mon.camera = Default::default();
        // Center that ocean point: the cursor keeps looking at the same content, now in the
        // middle of the screen rather than under the pointer.
        mon.center_on_ocean(ocean, ocean_point);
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

    /// The window the camera of `output` is locked onto, if any.
    pub fn follow_target(&self, output: &Output) -> Option<&W::Id> {
        self.monitor_for_output(output)?.follow.as_ref()
    }

    /// Locks the camera of `output` onto the focused window, or releases it when it is locked.
    ///
    /// Locks are per camera: each monitor holds its own, several can follow the same window, and
    /// only a camera gesture on that monitor (pan, zoom, reset) or this toggle releases one. The
    /// caller selects the camera from the pointer output; windows are on one shared ocean and do
    /// not determine an owning monitor.
    ///
    /// Returns whether anything changed.
    pub fn toggle_follow_window(&mut self, output: &Output) -> bool {
        let focus = self.focus().map(|win| win.id().clone());
        let Some(mon) = self.monitor_set.monitor_for_output_mut(output) else {
            return false;
        };

        // A locked camera is released whatever has the keyboard focus now: the lock outlives
        // focus changes, so the second press must not depend on them.
        if mon.follow.take().is_some() {
            return true;
        }

        let Some(id) = focus else {
            return false;
        };

        mon.follow = Some(id);
        // Locking is the "back to a normal view" gesture, like the middle-click reset: zoom back
        // to 1 before centering.
        mon.camera.zoom = 1.;
        self.update_follow();
        true
    }

    /// Whether the camera of `output` hides the top layer, because it is locked onto a
    /// fullscreen window.
    ///
    /// The top layer (bars, and anything else a shell puts there) is neither drawn nor given
    /// pointer input on that output, and the window layer takes keyboard focus first. The moment
    /// the lock is released or the window leaves fullscreen, the top layer is back.
    pub fn render_above_top_layer(&self, output: &Output) -> bool {
        if self.overview_open {
            return false;
        }
        let Some(id) = self.follow_target(output) else {
            return false;
        };
        self.ocean.free().tile(id).is_some_and(|tile| {
            let win = tile.window();
            win.pending_sizing_mode().is_fullscreen() || win.is_pending_windowed_fullscreen()
        })
    }

    /// Ties two free windows together, or unties them if they are tied.
    ///
    /// Returns whether they are tied now, or `None` if they cannot be: the same window twice, or
    /// one that is not there.
    pub fn toggle_tie(&mut self, a: &W::Id, b: &W::Id) -> Option<bool> {
        let free = self.ocean.free();
        if a == b || !free.has_window(a) || !free.has_window(b) {
            return None;
        }
        Some(self.ties.toggle(a, b))
    }

    pub fn are_tied(&self, a: &W::Id, b: &W::Id) -> bool {
        self.ties.are_tied(a, b)
    }

    /// The free windows tied to `id`, directly or through others, `id` first. Just `id` for an
    /// untied window.
    pub fn tie_group(&self, id: &W::Id) -> Vec<W::Id> {
        self.ties.group_of(id)
    }

    /// Ocean rectangle of a free window at its resting position.
    pub fn free_window_rect(&self, id: &W::Id) -> Option<Rectangle<f64, Logical>> {
        free_window_ocean_rect(&self.ocean, id)
    }

    /// Centers a free window on an ocean point, first asking it for `size` (a tile size) if
    /// given. For windows that just opened: there is no move animation.
    pub fn place_free_window(
        &mut self,
        id: &W::Id,
        center: Point<f64, Logical>,
        size: Option<Size<f64, Logical>>,
    ) {
        let free = self.ocean.free_mut();
        let Some(tile) = free.tile_mut(id) else {
            return;
        };
        if let Some(size) = size {
            tile.request_tile_size(size, false, None);
        }
        let size = size.unwrap_or_else(|| tile.tile_size());
        free.set_position(id, center - size.to_point().downscale(2.));
    }

    /// Ocean point at the center of what the bar leaves of the active camera's view.
    pub fn active_view_center(&self) -> Option<Point<f64, Logical>> {
        let mon = self.active_monitor_ref()?;
        let area = mon.working_area();
        let center = area.loc + area.size.to_point().downscale(2.);
        Some(mon.output_to_ocean(&self.ocean, center))
    }

    /// Every tie as its two windows and the segment between their centers, in ocean coordinates,
    /// where the windows are drawn right now.
    pub fn tie_segments(
        &self,
    ) -> impl Iterator<Item = (&W, &W, Point<f64, Logical>, Point<f64, Logical>)> + '_ {
        let free = self.ocean.free();
        self.ties.pairs().iter().filter_map(move |(a, b)| {
            let from = self.window_center_in_ocean(a)?;
            let to = self.window_center_in_ocean(b)?;
            Some((free.window(a)?, free.window(b)?, from, to))
        })
    }

    /// Center of a free window in ocean coordinates, where it is drawn right now.
    pub fn window_center_in_ocean(&self, id: &W::Id) -> Option<Point<f64, Logical>> {
        let rect = self.ocean.free().render_rectangle(id)?;
        Some(rect.loc + rect.size.to_point().downscale(2.))
    }

    /// Looks at the tied windows and wakes their physics if something else moved, resized,
    /// picked up or let go of one. Returns whether the physics has work to do, in which case
    /// frames should be drawn.
    pub fn refresh_ties(&mut self) -> bool {
        let gap = self.options.layout.tie_gap;
        let (ocean, drag) = (&self.ocean, &self.free_drag);
        self.ties
            .observe(gap, |id| tied_window_state(ocean, drag.as_ref(), id))
    }

    /// Steps the tie physics up to now and moves the tied windows where it put them.
    fn advance_ties(&mut self) {
        if self.ties.is_empty() {
            return;
        }

        let now = self.clock.now();
        let gap = self.options.layout.tie_gap;
        let speed = self.options.layout.tie_speed;
        let (ocean, drag) = (&self.ocean, &self.free_drag);
        let moved = self
            .ties
            .advance(now, gap, speed, |id| tied_window_state(ocean, drag.as_ref(), id));

        let free = self.ocean.free_mut();
        for (id, pos) in moved {
            free.set_position(&id, pos);
        }
    }

    /// Re-centers every locked camera on the window it follows.
    ///
    /// Returns the outputs whose cameras moved.
    pub fn update_follow(&mut self) -> Vec<Output> {
        let mut moved = Vec::new();

        // The overview has its own camera treatment: re-centering fights it. Locks stay armed.
        if self.overview_open || self.overview_progress.is_some() {
            return moved;
        }

        let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set else {
            return moved;
        };
        let ocean = &self.ocean;

        for mon in monitors {
            let Some(id) = mon.follow.as_ref() else {
                continue;
            };

            let Some(rect) = free_window_ocean_rect(ocean, id) else {
                // The window went away without passing through remove_window().
                mon.follow = None;
                continue;
            };
            // A window that hides the top layer has the whole view to itself; any other is
            // placed in what the bar leaves free.
            let top_layer_hidden = ocean.free().tile(id).is_some_and(|tile| {
                let win = tile.window();
                win.pending_sizing_mode().is_fullscreen() || win.is_pending_windowed_fullscreen()
            });
            let origin = mon.follow_origin(rect.size.upscale(mon.view_zoom()), top_layer_hidden);
            if mon.put_ocean_point_at(ocean, rect.loc, origin) {
                moved.push(mon.output.clone());
            }
        }

        moved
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

    /// Free canvas: no workspaces exist.
    pub fn monitor_for_workspace(&self, _workspace_name: &str) -> Option<&Monitor<W>> {
        None
    }

    pub fn outputs(&self) -> impl Iterator<Item = &Output> + '_ {
        self.monitors().map(|mon| &mon.output)
    }

    pub fn move_left(&mut self) {
        self.move_free_window(Point::from((-1., 0.)));
    }

    pub fn move_right(&mut self) {
        self.move_free_window(Point::from((1., 0.)));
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

    /// Free canvas: no columns exist.
    pub fn move_column_to_first(&mut self) {}

    /// Free canvas: no columns exist.
    pub fn move_column_to_last(&mut self) {}

    pub fn move_column_left_or_to_output(&mut self, _output: &Output) -> bool {
        false
    }

    pub fn move_column_right_or_to_output(&mut self, _output: &Output) -> bool {
        false
    }

    /// Free canvas: no columns exist.
    pub fn move_column_to_index(&mut self, _index: usize) {}

    pub fn move_down(&mut self) {
        self.move_free_window(Point::from((0., 1.)));
    }

    pub fn move_up(&mut self) {
        self.move_free_window(Point::from((0., -1.)));
    }

    /// Free canvas: no workspaces exist to move between.
    pub fn move_down_or_to_workspace_down(&mut self) {}

    /// Free canvas: no workspaces exist to move between.
    pub fn move_up_or_to_workspace_up(&mut self) {}

    /// Free canvas: no columns exist to consume into or expel from.
    pub fn consume_or_expel_window_left(&mut self, _window: Option<&W::Id>) {}

    /// Free canvas: no columns exist to consume into or expel from.
    pub fn consume_or_expel_window_right(&mut self, _window: Option<&W::Id>) {}

    pub fn focus_left(&mut self) {
        self.focus_spatial(Direction::Left);
    }

    pub fn focus_right(&mut self) {
        self.focus_spatial(Direction::Right);
    }

    /// Free canvas: no columns exist.
    pub fn focus_column_first(&mut self) {}

    /// Free canvas: no columns exist.
    pub fn focus_column_last(&mut self) {}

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

    /// Free canvas: no columns exist.
    pub fn focus_column(&mut self, _index: usize) {}

    pub fn focus_window_up_or_output(&mut self, output: &Output) -> bool {
        if self.focus_spatial(Direction::Up) {
            return false;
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
        self.show_focused_window(&target);
        true
    }

    /// Ocean-absolute rectangles of every window in the layout.
    fn window_ocean_rects(&self) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        let mut out = Vec::new();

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
        self.show_focused_window(&id);
        true
    }

    /// Moves the active monitor's camera to show a window the keyboard just focused, the way
    /// `center-focused-column` says:
    ///
    /// - `"always"`: where a lock would hold it, centered in the padded working area
    ///   (`Monitor::follow_origin`);
    /// - `"never"`: just into view, moving the camera as little as possible
    ///   (`Monitor::reveal_origin`);
    /// - `"on-overflow"`: left alone if it is in view already, centered if it is not.
    ///
    /// All of them respect the layout padding and the bar, and keep the zoom.
    fn show_focused_window(&mut self, window: &W::Id) {
        let center = match self.options.layout.center_focused_column {
            CenterFocusedColumn::Always => Some(true),
            CenterFocusedColumn::Never => Some(false),
            CenterFocusedColumn::OnOverflow => None,
        };
        self.move_camera_to_window(window, center);
    }

    /// Focuses a window that was asked for from outside the keyboard's spatial moves (IPC
    /// `focus-window`, a launcher, a taskbar, an activation request) and moves the camera to it
    /// the way keyboard focus does (`show_focused_window`).
    pub fn activate_and_show_window(&mut self, window: &W::Id) {
        self.activate_window(window);
        self.show_focused_window(window);
    }

    /// Moves the active monitor's camera so a window sits where a lock would hold it. The zoom is
    /// kept.
    fn center_camera_on_window(&mut self, window: &W::Id) {
        self.move_camera_to_window(window, Some(true));
    }

    /// Moves the active monitor's camera to a window: centered (`Some(true)`), just into view
    /// (`Some(false)`), or centered only if it is not in view (`None`).
    ///
    /// This is a one-off camera move, and like any other it releases that camera's lock: the
    /// lock would pull the camera straight back otherwise.
    fn move_camera_to_window(&mut self, window: &W::Id, center: Option<bool>) {
        let Some(rect) = free_window_ocean_rect(&self.ocean, window) else {
            return;
        };

        let ocean = &self.ocean;
        let Some(mon) = self.monitor_set.active_monitor_mut() else {
            return;
        };

        mon.follow = None;

        let size = rect.size.upscale(mon.view_zoom());
        let current = mon.ocean_to_output(ocean, rect.loc);
        let revealed = mon.reveal_origin(size, current);
        let in_view =
            (revealed.x - current.x).abs() < 0.001 && (revealed.y - current.y).abs() < 0.001;

        let origin = match center {
            Some(true) => mon.follow_origin(size, false),
            Some(false) => revealed,
            None if in_view => return,
            None => mon.follow_origin(size, false),
        };
        mon.put_ocean_point_at(ocean, rect.loc, origin);
    }

    /// Free canvas: no columns exist.
    pub fn focus_window_in_column(&mut self, _index: u8) {}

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
        self.focus_spatial(Direction::Down);
    }

    pub fn focus_window_or_workspace_up(&mut self) {
        self.focus_spatial(Direction::Up);
    }

    pub fn focus_window_top(&mut self) {
        self.focus_extreme(Direction::Up);
    }

    pub fn focus_window_bottom(&mut self) {
        self.focus_extreme(Direction::Down);
    }

    pub fn focus_window_down_or_top(&mut self) {
        if !self.focus_spatial(Direction::Down) {
            self.focus_extreme(Direction::Up);
        }
    }

    pub fn focus_window_up_or_bottom(&mut self) {
        if !self.focus_spatial(Direction::Up) {
            self.focus_extreme(Direction::Down);
        }
    }

    /// Free canvas: no workspaces exist to move between.
    pub fn move_to_workspace_up(&mut self, _focus: bool) {}

    /// Free canvas: no workspaces exist to move between.
    pub fn move_to_workspace_down(&mut self, _focus: bool) {}

    /// Free canvas: no workspaces exist to move between.
    pub fn move_to_workspace(
        &mut self,
        _window: Option<&W::Id>,
        _idx: usize,
        _activate: ActivateWindow,
    ) {
    }

    /// Free canvas: no columns exist.
    pub fn move_column_to_workspace_up(&mut self, _activate: bool) {}

    /// Free canvas: no columns exist.
    pub fn move_column_to_workspace_down(&mut self, _activate: bool) {}

    /// Free canvas: no columns exist.
    pub fn move_column_to_workspace(&mut self, _idx: usize, _activate: bool) {}

    /// Free canvas: no workspaces exist to switch between.
    pub fn switch_workspace_up(&mut self) {}

    /// Free canvas: no workspaces exist to switch between.
    pub fn switch_workspace_down(&mut self) {}

    /// Free canvas: no workspaces exist to switch between.
    pub fn switch_workspace(&mut self, _idx: usize) {}

    /// Free canvas: no workspaces exist to switch between.
    pub fn switch_workspace_auto_back_and_forth(&mut self, _idx: usize) {}

    /// Free canvas: no workspaces exist to switch between.
    pub fn switch_workspace_previous(&mut self) {}
    /// Free canvas: no columns exist.
    pub fn consume_into_column(&mut self) {}

    /// Free canvas: no columns exist.
    pub fn expel_from_column(&mut self) {}

    /// Free canvas: no columns exist to swap within.
    pub fn swap_window_in_direction(&mut self, _direction: ScrollDirection) {}

    /// Free canvas: no columns exist.
    pub fn toggle_column_tabbed_display(&mut self) {}

    /// Free canvas: no columns exist.
    pub fn set_column_display(&mut self, _display: ColumnDisplay) {}

    /// Free canvas: no columns exist.
    pub fn center_column(&mut self) {}

    /// Free canvas: windows sit where they are; centering is a camera move.
    pub fn center_window(&mut self, id: Option<&W::Id>) {
        let id = id.cloned().or_else(|| self.focus().map(|win| win.id().clone()));
        if let Some(id) = id {
            self.center_camera_on_window(&id);
        }
    }

    /// Free canvas: no columns exist.
    pub fn center_visible_columns(&mut self) {}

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

        // Free canvas: the focused free window reports the active monitor's output.
        self.ocean
            .free()
            .active_window()
            .map(|win| (win, &mon.output))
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

    /// Resize edges for the double-click gestures, which keep the original side-band semantics.
    pub fn resize_gesture_edges_under(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<ResizeEdge> {
        let mon = self.monitor_for_output(output)?;

        if let Some(edges) = mon
            .free_window_under(&self.ocean, pos_within_output)
            .and_then(|_| {
                let pos_in_ocean = mon.output_to_ocean(&self.ocean, pos_within_output);
                self.ocean.free().resize_gesture_edges_under(pos_in_ocean)
            })
        {
            return Some(edges);
        }

        mon.resize_edges_under(&self.ocean, pos_within_output)
    }

    /// Free canvas: no workspaces exist under the pointer.
    pub fn workspace_under(
        &self,
        _extended_bounds: bool,
        _output: &Output,
        _pos_within_output: Point<f64, Logical>,
    ) -> Option<&Workspace<W>> {
        None
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(&self.options, progress)
    }

    #[cfg(test)]
    fn verify_invariants(&self) {
        // Free canvas: every window lives in the ocean; monitors are cameras over it.
        let mut seen = Vec::new();
        for tile in self.ocean.free().tiles() {
            let id = tile.window().id().clone();
            assert!(!seen.contains(&id), "window appears twice in the ocean");
            seen.push(id);
        }

        if let Some(move_) = &self.interactive_move {
            match move_ {
                InteractiveMoveState::Starting { window_id, .. } => {
                    assert!(self.has_window(window_id));
                }
                InteractiveMoveState::Moving(move_) => {
                    move_.tile.verify_invariants();
                }
            }
        }
    }

    pub fn advance_animations(&mut self) {
        let _span = tracy_client::span!("Layout::advance_animations");

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            move_.tile.advance_animations();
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

        if let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set {
            for mon in monitors {
                mon.set_overview_progress(self.overview_progress.as_ref());
            }
        }

        self.ocean.free_mut().advance_animations();

        self.advance_ties();
    }

    pub fn are_animations_ongoing(&self, output: Option<&Output>) -> bool {
        // Tied windows settling can be on any camera, like any free window.
        if self.ties.is_settling() {
            return true;
        }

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

        if let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set {
            for mon in monitors {
                mon.update_shaders(&mut self.ocean);
            }
        }

        self.ocean.free_mut().update_shaders();
    }

    /// Free canvas: no insert targets exist; drops stay where the pointer is.
    fn update_insert_hint(&mut self, _output: Option<&Output>) {}

    /// Free canvas: named workspaces do not exist; config names are ignored.
    pub fn ensure_named_workspace(&mut self, _ws_config: &WorkspaceConfig) {}

    pub fn update_config(&mut self, config: &Config) {
        self.update_options(Options::from_config(config));
    }

    /// Sends the initial configure for a window about to open, from its rules.
    ///
    /// Free canvas: every window opens free, sized against the target camera's view.
    pub fn configure_new_window(
        &mut self,
        window: &smithay::desktop::Window,
        width: Option<PresetSize>,
        height: Option<PresetSize>,
        _is_floating: bool,
        rules: &ResolvedWindowRules,
        output: Option<&Output>,
    ) {
        // Point the free ocean at the target camera first, so the size and bounds
        // resolve against the view the window will open on.
        let mon_idx = output.and_then(|output| {
            let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
                return None;
            };
            monitors.iter().position(|mon| mon.output == *output)
        });
        self.refresh_free_config_for(mon_idx.or_else(|| self.active_monitor_idx()));
        self.ocean.free().configure_new_window(window, width, height, rules);
    }

    /// Default width for a window about to open, from its rules.
    pub fn resolve_default_width(
        &self,
        default_width: Option<Option<PresetSize>>,
        _is_floating: bool,
    ) -> Option<PresetSize> {
        match default_width {
            Some(Some(width)) => Some(width),
            Some(None) => None,
            None => None,
        }
    }

    /// Default height for a window about to open, from its rules.
    pub fn resolve_default_height(
        &self,
        default_height: Option<Option<PresetSize>>,
        _is_floating: bool,
    ) -> Option<PresetSize> {
        match default_height {
            Some(Some(height)) => Some(height),
            Some(None) => None,
            None => None,
        }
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

        if let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set {
            for mon in monitors {
                mon.update_config(&mut self.ocean, options.clone());
            }
        }

        self.options = options;
    }

    /// Free canvas: no columns exist.
    pub fn toggle_width(&mut self, _forwards: bool) {}

    /// Free canvas: windows size directly; presets do not exist.
    pub fn toggle_window_width(&mut self, _window: Option<&W::Id>, _forwards: bool) {}

    /// Free canvas: windows size directly; presets do not exist.
    pub fn toggle_window_height(&mut self, _window: Option<&W::Id>, _forwards: bool) {}

    /// Free canvas: no columns exist.
    pub fn toggle_full_width(&mut self) {}

    pub fn set_column_width(&mut self, change: SizeChange) {
        // Free canvas: no columns exist, so this sizes the focused free window.
        if let Some(id) = self.free_move_target(None) {
            self.ocean.free_mut().set_window_width(Some(&id), change, true);
        }
    }

    pub fn set_window_width(&mut self, window: Option<&W::Id>, change: SizeChange) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        // Free canvas: every window is sized directly.
        if let Some(id) = self.free_move_target(window) {
            self.ocean.free_mut().set_window_width(Some(&id), change, true);
        }
    }

    pub fn set_window_height(&mut self, window: Option<&W::Id>, change: SizeChange) {
        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            if window.is_none() || window == Some(move_.tile.window().id()) {
                return;
            }
        }

        // Free canvas: every window is sized directly.
        if let Some(id) = self.free_move_target(window) {
            self.ocean.free_mut().set_window_height(Some(&id), change, true);
        }
    }

    /// Free canvas: windows keep the size they have; nothing to reset to.
    pub fn reset_window_height(&mut self, _window: Option<&W::Id>) {}

    /// Free canvas: no columns exist.
    pub fn expand_column_to_available_width(&mut self) {}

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

        // Free canvas: every window is already free. The toggle drops any
        // fullscreen/maximize state (asking for 0 × 0 so the window picks its size),
        // otherwise it keeps the window's size, clamped by the rule's min/max.
        let Some(id) = window.cloned().or_else(|| self.focus().map(|win| win.id().clone()))
        else {
            return;
        };
        if self.ocean.free().has_window(&id) {
            let win = self.ocean.free().tile(&id).unwrap().window();
            if !win.pending_sizing_mode().is_normal() {
                self.set_fullscreen(&id, false);
                self.set_maximized(&id, false);
                return;
            }
            if let Some(mut size) = win.expected_size() {
                let win = self.ocean.free().tile(&id).unwrap().window();
                let min_size = win.min_size();
                let max_size = win.max_size();
                size.w = ensure_min_max_size_maybe_zero(size.w, min_size.w, max_size.w);
                size.h = ensure_min_max_size_maybe_zero(size.h, min_size.h, max_size.h);
                // Nothing to do when the clamped size already matches: requesting
                // would leave a dangling size request that throttles later resizes.
                if size == win.size() {
                    return;
                }
                self.ocean.free_mut().tile_mut(&id).unwrap().window_mut().request_size_once(size, false);
            }
        }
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

    /// Free canvas: every window is free, so tiling focus is the free focus.
    pub fn focus_tiling(&mut self) {
        self.focus_floating();
    }

    /// Free canvas: every window is free, so there is no other side.
    pub fn switch_focus_floating_tiling(&mut self) {}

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

    /// Free canvas: windows belong to no output; focusing a camera is the move.
    pub fn move_to_output(
        &mut self,
        _window: Option<&W::Id>,
        output: &Output,
        _target_ws_idx: Option<usize>,
        _activate: ActivateWindow,
    ) {
        self.focus_output(output);
    }

    /// Free canvas: no columns exist.
    pub fn move_column_to_output(
        &mut self,
        _output: &Output,
        _target_ws_idx: Option<usize>,
        _activate: bool,
    ) {
    }

    /// Free canvas: no workspaces exist to move.
    pub fn move_workspace_to_output(&mut self, _output: &Output) -> bool {
        false
    }

    /// Free canvas: no workspaces exist to move.
    pub fn move_workspace_to_output_by_id(
        &mut self,
        _old_idx: usize,
        _old_output: Option<Output>,
        _new_output: &Output,
    ) -> bool {
        false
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
            if let Some(origin) = self.free_view_origin(id) {
                self.ocean
                    .free_mut()
                    .set_window_fullscreen(id, is_fullscreen, origin, true, None);
            }
            return;
        }

    }

    /// The camera a free window goes fullscreen or maximized on. A camera locked onto the window
    /// is the one it should cover (the active camera first, if several are); otherwise it is the
    /// active camera.
    fn free_view_monitor(&self, id: &W::Id) -> Option<&Monitor<W>> {
        let active = self.active_monitor_ref()?;
        if active.follow.as_ref() == Some(id) {
            return Some(active);
        }
        Some(
            self.monitors()
                .find(|mon| mon.follow.as_ref() == Some(id))
                .unwrap_or(active),
        )
    }

    /// Ocean position of that camera's view top-left, for placing a fullscreen free window.
    fn free_view_origin(&self, id: &W::Id) -> Option<Point<f64, Logical>> {
        let mon = self.free_view_monitor(id)?;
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

    }

    pub fn toggle_windowed_fullscreen(&mut self, id: &W::Id) {
        let (_, window) = self.windows().find(|(_, win)| win.id() == id).unwrap();
        if window.pending_sizing_mode().is_fullscreen() {
            // Remove the real fullscreen: free-only, so clear it on the free tile.
        if self.ocean.free().has_window(id) {
            self.set_fullscreen(id, false);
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

        // Free windows maximize by filling what the bar leaves of the view, remembering where
        // they were. Fullscreen is the one that covers the bar.
        if self.ocean.free().has_window(id) {
            // The window keeps the working area's size and is centered on the ocean point at the
            // working area's center: when the camera is zoomed out, the area's corner maps
            // to a point far up and left, so placing by the corner would throw the window there.
            let area = self.free_view_monitor(id).map(|mon| {
                let area = mon.working_area();
                let center = area.loc + area.size.to_point().downscale(2.);
                let center = mon.output_to_ocean(&self.ocean, center);
                Rectangle::new(center - area.size.to_point().downscale(2.), area.size)
            });
            if let Some(area) = area {
                self.ocean
                    .free_mut()
                    .set_window_maximized(id, maximize, area, true, None);
            }
            return;
        }

    }

    pub fn toggle_maximized(&mut self, id: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == id {
                return;
            }
        }

        if self.ocean.free().has_window(id) {
            let is_maximized = self
                .ocean
                .free()
                .tile(id)
                .is_some_and(|tile| tile.window().pending_sizing_mode().is_maximized());
            self.set_maximized(id, !is_maximized);
        }
    }

    /// Free canvas: no workspaces exist to switch between.
    pub fn workspace_switch_gesture_begin(&mut self, _output: &Output, _is_touchpad: bool) {
    }

    /// Free canvas: no workspaces exist to switch between.
    pub fn workspace_switch_gesture_update(
        &mut self,
        _delta_y: f64,
        _timestamp: Duration,
        _is_touchpad: bool,
    ) -> Option<Option<Output>> {
        None
    }

    /// Free canvas: no workspaces exist to switch between.
    pub fn workspace_switch_gesture_end(&mut self, _is_touchpad: Option<bool>) -> Option<Output> {
        None
    }

    /// Free canvas: no strip views exist to scroll.
    pub fn view_offset_gesture_begin(
        &mut self,
        _output: &Output,
        _workspace_idx: Option<usize>,
        _is_touchpad: bool,
    ) {
    }

    /// Free canvas: no strip views exist to scroll.
    pub fn view_offset_gesture_update(
        &mut self,
        _delta_x: f64,
        _timestamp: Duration,
        _is_touchpad: bool,
    ) -> Option<Option<Output>> {
        None
    }

    /// Free canvas: no strip views exist to scroll.
    pub fn view_offset_gesture_end(&mut self, _is_touchpad: Option<bool>) -> Option<Output> {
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

            // A fullscreen or maximized window stays that way through a drag: it is a view-sized
            // window on the ocean, and is carried as it is.

            let Some(mon) = self.monitor_for_output(output) else {
                return false;
            };
            let pointer_ocean = mon.output_to_ocean(&self.ocean, start_pos_within_output);
            let Some(pos) = self.ocean.free().position(&window_id) else {
                return false;
            };
            // Starting on a camera locked onto this window: anchor the drag here, so the very
            // first motion already counts.
            let locked_anchor = (mon.follow.as_ref() == Some(&window_id))
                .then(|| (mon.output_to_view(start_pos_within_output), pos));

            self.free_drag = Some(FreeWindowDrag {
                window: window_id,
                output: output.clone(),
                grab_offset: pointer_ocean - pos,
                pointer_ocean,
                locked_anchor,
                _phantom: std::marker::PhantomData,
            });
            return true;
        }

        // Free canvas: every window is free; anything else cannot be moved.
        false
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
            let changed_output = drag.output != output;

            if let Some(drag) = &mut self.free_drag {
                drag.output = output.clone();
            }

            // A camera locked onto the dragged window keeps following it, so the window stays
            // centered and the ocean slides underneath. The pointer's ocean position is useless
            // for placing the window then (it moves whenever the camera does), so the window
            // moves by however far the pointer went on screen since it got onto this camera.
            let locked = self
                .monitor_for_output(&output)
                .filter(|mon| mon.follow.as_ref() == Some(window))
                .map(|mon| {
                    (
                        mon.output_to_view(pointer_pos_within_output),
                        mon.output_to_ocean(&self.ocean, pointer_pos_within_output),
                    )
                });
            if let Some((pointer_view, pointer_ocean)) = locked {
                let Some(current) = self.ocean.free().position(window) else {
                    return false;
                };
                let Some(drag) = &mut self.free_drag else {
                    return false;
                };
                if changed_output {
                    drag.locked_anchor = None;
                }
                let (anchor_view, anchor_pos) =
                    *drag.locked_anchor.get_or_insert((pointer_view, current));
                drag.pointer_ocean = pointer_ocean;
                let pos = anchor_pos + (pointer_view - anchor_view);

                let (snapped, guides) = self.snap_free_position_with_guides(window, pos);
                self.free_snap = Some(guides);
                self.ocean.free_mut().move_to(window, snapped, false);
                return true;
            }
            if let Some(drag) = &mut self.free_drag {
                drag.locked_anchor = None;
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

        // Free canvas: only free drags move windows; island moves do not exist.
        self.interactive_move = None;
        false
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

        // Free canvas: island moves do not exist; only free drags move windows.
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

        let _ = begin_gesture;
    }

    pub fn dnd_end(&mut self) {
        if self.dnd.is_none() {
            return;
        }

        self.dnd = None;
    }

    pub fn interactive_resize_begin(&mut self, window: W::Id, edges: ResizeEdge) -> bool {
        if self.ocean.free().has_window(&window) {
            self.free_snap = None;
            return self.ocean.free_mut().interactive_resize_begin(window, edges);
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
            let (xs, ys) = self.snap_edges(Some(window));
            let (ongoing, snap) = self
                .ocean
                .free_mut()
                .interactive_resize_update(window, delta, &xs, &ys);
            self.free_snap = ongoing.then_some(snap);
            return ongoing;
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
            self.free_snap = None;
        }
    }

    /// Free canvas: no workspaces exist to move.
    pub fn move_workspace_down(&mut self) {}

    /// Free canvas: no workspaces exist to move.
    pub fn move_workspace_up(&mut self) {}

    /// Free canvas: no workspaces exist to move.
    pub fn move_workspace_to_idx(
        &mut self,
        _reference: Option<(Option<Output>, usize)>,
        _new_idx: usize,
    ) {
    }

    /// Free canvas: no workspaces exist to name.
    pub fn set_workspace_name(&mut self, _name: String, _reference: Option<WorkspaceReference>) {
    }

    /// Free canvas: no workspaces exist to unname.
    pub fn unset_workspace_name(&mut self, _reference: Option<WorkspaceReference>) {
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

    /// Free canvas: no workspaces exist; just toggles the overview.
    pub fn toggle_overview_to_workspace(&mut self, _ws_idx: usize) {
        self.toggle_overview();
    }

    pub fn start_open_animation_for_window(&mut self, window: &W::Id) {
        if let Some(InteractiveMoveState::Moving(move_)) = &self.interactive_move {
            if move_.tile.window().id() == window {
                return;
            }
        }

        if let Some(tile) = self.ocean.free_mut().tile_mut(window) {
            tile.start_open_animation();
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

        // Free canvas: every mapped window is free.
        if self.ocean.free().has_window(window) {
            if let Some(tile) = self.ocean.free_mut().tile_mut(window) {
                tile.store_unmap_snapshot_if_empty(
                    renderer,
                    xray,
                    xray_has_blocked_out_layers,
                    XrayPos::default(),
                );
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

        // Free canvas: every mapped window is free.
        if let Some(tile) = self.ocean.free_mut().tile_mut(window) {
            let _ = tile.take_unmap_snapshot();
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
            let free = self.ocean.free_mut();
            free.start_close_animation_for_window(renderer, window, blocker);
            return;
        }

        // Free canvas: island moves do not exist; only free drags close-animate.
    }

    pub fn render_interactive_move_for_output<R: TethumRenderer>(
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
        // The dragged tile is pinned to the pointer in output coordinates, and its ocean
        // position already carries the camera pan, so no pan correction belongs here.
        let pos_in_backdrop = move_.tile_render_location(zoom);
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
        let _span = tracy_client::span!("Layout::refresh");

        self.is_active = is_active;

        if let Some(InteractiveMoveState::Moving(move_)) = &mut self.interactive_move {
            let win = move_.tile.window_mut();

            win.set_active_in_column(true);
            win.set_floating(move_.is_floating);
            win.set_activated(true);

            win.set_interactive_resize(None);

            win.set_bounds(output_size(&move_.output).to_i32_round());

            win.send_pending_configure();
            win.refresh();
        }

        // Free canvas: no islands exist, so every window refreshes through the free ocean.
        // Free windows are active exactly while the focused camera shows them: they belong to
        // no monitor, so 'deactivate-unfocused-windows' has nothing to refine here.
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

        // While one is being dragged, leave its size alone: the pointer decides where it lands.
        let allow_size_sync = self.free_drag.is_none();
        self.ocean.free_mut().refresh(
            free_is_active && free_is_focused,
            free_is_focused,
            allow_size_sync,
        );
    }

    /// Free canvas: no workspaces exist. Kept for caller shape; yields nothing.
    pub fn workspaces(
        &self,
    ) -> impl Iterator<Item = (Option<&Monitor<W>>, usize, &Workspace<W>)> + '_ {
        std::iter::empty()
    }

    /// Free canvas: no workspaces exist. Kept for caller shape; yields nothing.
    pub fn workspaces_mut(&mut self) -> impl Iterator<Item = &mut Workspace<W>> + '_ {
        std::iter::empty()
    }

    pub fn windows(&self) -> impl Iterator<Item = (Option<&Monitor<W>>, &W)> {
        let moving_window = self
            .interactive_move
            .as_ref()
            .and_then(|x| x.moving())
            .map(|move_| (self.monitor_for_output(&move_.output), move_.tile.window()))
            .into_iter();

        // Free canvas: every window lives on the ocean.
        let free = self.ocean.free().tiles().map(|tile| (None, tile.window()));

        moving_window.chain(free)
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
            _phantom: std::marker::PhantomData,
        }
    }
}


/// Geometry of a tied window for the tie physics, and whether something holds it in place: a
/// drag, an interactive resize, or being maximized. `None` if the window is gone.
///
/// A fullscreen window is not held: the physics moves it like any other tied window.
fn tied_window_state<W: LayoutElement>(
    ocean: &Ocean<W>,
    drag: Option<&FreeWindowDrag<W>>,
    id: &W::Id,
) -> Option<(Rectangle<f64, Logical>, bool)> {
    let free = ocean.free();
    let rect = free_window_ocean_rect(ocean, id)?;

    let pinned = drag.is_some_and(|drag| drag.window == *id)
        || free.resizing_window() == Some(id)
        || free.tile(id)?.window().pending_sizing_mode().is_maximized();

    Some((rect, pinned))
}

/// Ocean rectangle of a free window at its resting position, ignoring move animations.
///
/// Following uses the resting geometry: during a drag the position is already live, and for an
/// animated move the destination is where the camera should end up, not the easing intermediate.
fn free_window_ocean_rect<W: LayoutElement>(
    ocean: &Ocean<W>,
    id: &W::Id,
) -> Option<Rectangle<f64, Logical>> {
    let pos = ocean.free().position(id)?;
    let size = ocean.free().tile(id)?.tile_size();
    Some(Rectangle::new(pos, size))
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
