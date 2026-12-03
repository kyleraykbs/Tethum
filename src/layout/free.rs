//! Free windows: windows placed directly on the ocean, outside any island.
//!
//! An island is a tiled strip anchored at an ocean origin (niri's scrolling layout wrapped
//! per monitor); a free window is a single window anchored at its own ocean position, with
//! nothing arranging it. Positions here are ocean-absolute logical coordinates, so unlike
//! niri's per-workspace floating layer there is no working area to clamp to: the ocean is
//! unbounded, and placement is the user's business (snap, don't block).

use std::cmp::max;
use std::rc::Rc;

use crate::animation::{Animation, Clock};

use europa_config::PresetSize;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Size};

use europa_config::utils::MergeWith as _;
use smithay::utils::Transform;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;

use super::closing_window::ClosingWindow;
use super::tile::Tile;
use super::workspace::InteractiveResize;
use crate::utils::{
    ensure_min_max_size, ensure_min_max_size_maybe_zero, send_scale_transform, ResizeEdge,
};
use crate::window::ResolvedWindowRules;
use europa_ipc::SizeChange;
use europa_config::RelativeTo;
use super::{ConfigureIntent, HitType, InteractiveResizeData, LayoutElement, Options};

/// Windows placed at ocean coordinates, outside any island's tiling strip.
#[derive(Debug)]
pub struct FreeSpace<W: LayoutElement> {
    /// Free windows with their ocean-absolute top-left position.
    tiles: Vec<(Tile<W>, Point<f64, Logical>)>,
    /// The active free window, if any. Raising moves it to the front (index 0).
    active_window_id: Option<W::Id>,
    /// Ongoing interactive resize, if any.
    interactive_resize: Option<InteractiveResize<W>>,
    /// Windows playing their close animation, in ocean coordinates.
    closing_windows: Vec<(ClosingWindow, Point<f64, Logical>)>,
    /// Size to restore when a fullscreen/maximized free window comes back, and where it was
    /// relative to the spot it went fullscreen/maximized at. Relative, so that a fullscreen
    /// window that was moved since comes back next to where it is now, not where it once was.
    fullscreen_restore: Vec<(W::Id, (Size<i32, Logical>, Point<f64, Logical>))>,
    /// Layout options.
    options: Rc<Options>,
    /// View size of the monitor this space was most recently configured from.
    ///
    /// Free windows have no owning monitor, so view-dependent properties (tile sizing
    /// bounds, animation config) follow whichever monitor asked last — in practice the
    /// focused one.
    view_size: Size<f64, Logical>,
    /// Scale of the monitor this space was most recently configured from.
    scale: smithay::output::Scale,
    /// Transform of that monitor, for the initial configure.
    transform: Transform,
    /// Clock driving animations.
    clock: Clock,
}

impl<W: LayoutElement> Default for FreeSpace<W> {
    fn default() -> Self {
        Self::new(Rc::new(Options::default()))
    }
}

impl<W: LayoutElement> FreeSpace<W> {
    pub fn new(options: Rc<Options>) -> Self {
        Self {
            tiles: Vec::new(),
            active_window_id: None,
            interactive_resize: None,
            closing_windows: Vec::new(),
            fullscreen_restore: Vec::new(),
            options,
            view_size: Size::from((0., 0.)),
            scale: smithay::output::Scale::Integer(1),
            transform: Transform::Normal,
            clock: Clock::default(),
        }
    }

    pub fn update_config(
        &mut self,
        view_size: Size<f64, Logical>,
        scale: smithay::output::Scale,
        transform: Transform,
        clock: Clock,
        options: Rc<Options>,
    ) {
        for (tile, _) in &mut self.tiles {
            tile.update_config(view_size, scale.fractional_scale(), options.clone());
        }

        self.view_size = view_size;
        self.scale = scale;
        self.transform = transform;
        self.clock = clock;
        self.options = options;
    }

    pub fn update_shaders(&mut self) {
        for (tile, _) in &mut self.tiles {
            tile.update_shaders();
        }
    }

    pub fn advance_animations(&mut self) {
        for (tile, _) in &mut self.tiles {
            tile.advance_animations();
        }

        for (closing, _) in &mut self.closing_windows {
            closing.advance_animations();
        }
        self.closing_windows
            .retain(|(closing, _)| closing.are_animations_ongoing());
    }

    pub fn are_animations_ongoing(&self) -> bool {
        self.tiles.iter().any(|(tile, _)| tile.are_animations_ongoing())
            || !self.closing_windows.is_empty()
    }

    pub fn are_transitions_ongoing(&self) -> bool {
        self.tiles
            .iter()
            .any(|(tile, _)| tile.are_transitions_ongoing())
    }

    /// Updates render elements, using the given rectangle as the visible area, in *ocean*
    /// coordinates (free window positions are ocean-absolute).
    pub fn update_render_elements(&mut self, is_active: bool, ocean_view_rect: Rectangle<f64, Logical>) {
        let active = self.active_window_id.clone();
        for (tile, pos) in &mut self.tiles {
            let id = tile.window().id();
            let is_active = is_active && Some(id) == active.as_ref();

            let mut tile_view_rect = ocean_view_rect;
            tile_view_rect.loc -= *pos + tile.render_offset();
            tile.update_render_elements(is_active, tile_view_rect);
        }
    }

    pub fn tiles(&self) -> impl Iterator<Item = &Tile<W>> + '_ {
        self.tiles.iter().map(|(tile, _)| tile)
    }

    pub fn tiles_mut(&mut self) -> impl Iterator<Item = &mut Tile<W>> + '_ {
        self.tiles.iter_mut().map(|(tile, _)| tile)
    }

    /// Free windows with their ocean-absolute (non-animated) positions, back-to-front.
    pub fn tiles_with_positions(&self) -> impl Iterator<Item = (&Tile<W>, Point<f64, Logical>)> + '_ {
        self.tiles.iter().map(|(tile, pos)| (tile, *pos))
    }

    pub fn tiles_with_positions_mut(
        &mut self,
    ) -> impl Iterator<Item = (&mut Tile<W>, Point<f64, Logical>)> + '_ {
        self.tiles.iter_mut().map(|(tile, pos)| (tile, *pos))
    }

    /// Free windows with animated render positions, back-to-front.
    pub fn tiles_with_render_positions(
        &self,
    ) -> impl Iterator<Item = (&Tile<W>, Point<f64, Logical>)> + '_ {
        self.tiles
            .iter()
            .map(|(tile, pos)| (tile, *pos + tile.render_offset()))
    }

    pub fn tiles_with_ipc_layouts(&self) -> impl Iterator<Item = (&Tile<W>, europa_ipc::WindowLayout)> + '_ {
        self.tiles.iter().map(|(tile, pos)| {
            // Do not include the animated render offset here to avoid IPC spam.
            let layout = europa_ipc::WindowLayout {
                tile_pos_in_workspace_view: Some((*pos).into()),
                ..tile.ipc_layout_template()
            };
            (tile, layout)
        })
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn has_window(&self, id: &W::Id) -> bool {
        self.idx_of(id).is_some()
    }

    pub fn window(&self, id: &W::Id) -> Option<&W> {
        self.tiles.iter().find_map(|(tile, _)| {
            let window = tile.window();
            (window.id() == id).then_some(window)
        })
    }

    pub fn window_mut(&mut self, id: &W::Id) -> Option<&mut W> {
        self.tile_mut(id).map(|tile| tile.window_mut())
    }

    pub fn tile_mut(&mut self, id: &W::Id) -> Option<&mut Tile<W>> {
        self.tiles
            .iter_mut()
            .find_map(|(tile, _)| (tile.window().id() == id).then_some(tile))
    }

    pub fn window_mut_old(&mut self, id: &W::Id) -> Option<&mut W> {
        self.tiles.iter_mut().find_map(|(tile, _)| {
            let window = tile.window_mut();
            (window.id() == id).then_some(window)
        })
    }

    pub fn tile(&self, id: &W::Id) -> Option<&Tile<W>> {
        self.tiles
            .iter()
            .find_map(|(tile, _)| (tile.window().id() == id).then_some(tile))
    }

    /// Finds a free window by one of its surfaces.
    pub fn find_wl_surface(&self, wl_surface: &WlSurface) -> Option<&W> {
        self.tiles.iter().find_map(|(tile, _)| {
            let window = tile.window();
            window.is_wl_surface(wl_surface).then_some(window)
        })
    }

    pub fn find_wl_surface_mut(&mut self, wl_surface: &WlSurface) -> Option<&mut W> {
        self.tiles.iter_mut().find_map(|(tile, _)| {
            let window = tile.window_mut();
            window.is_wl_surface(wl_surface).then_some(window)
        })
    }

    /// Ocean-absolute position of a free window's top-left.
    pub fn position(&self, id: &W::Id) -> Option<Point<f64, Logical>> {        self.tiles
            .iter()
            .find_map(|(tile, pos)| (tile.window().id() == id).then_some(*pos))
    }

    /// Ocean-absolute rectangle a free window occupies, using its animated render offset.
    pub fn render_rectangle(&self, id: &W::Id) -> Option<Rectangle<f64, Logical>> {
        self.tiles.iter().find_map(|(tile, pos)| {
            (tile.window().id() == id).then(|| {
                Rectangle::new(*pos + tile.render_offset(), tile.tile_size())
            })
        })
    }

    pub fn active_window_id(&self) -> Option<&W::Id> {
        self.active_window_id.as_ref()
    }

    pub fn active_window(&self) -> Option<&W> {
        let id = self.active_window_id.as_ref()?;
        self.window(id)
    }

    pub fn add_tile(&mut self, tile: Tile<W>, pos: Point<f64, Logical>, activate: bool) {
        if activate {
            self.active_window_id = Some(tile.window().id().clone());
        }

        // Newly added windows start on top.
        self.tiles.insert(0, (tile, pos));
    }

    /// Removes a free window, returning its tile.
    pub fn remove_tile(&mut self, id: &W::Id) -> Option<Tile<W>> {
        let idx = self.idx_of(id)?;
        let (tile, _) = self.tiles.remove(idx);

        // End any interactive resize of this window here. The resize grab's own
        // `interactive_resize_end` is routed through `Layout` and gated on the window still being
        // present, so a window that goes away mid-resize (an app exiting, a dialog dismissing
        // itself) would otherwise leave the free space wedged in a resizing state and refuse to
        // begin every later resize.
        self.interactive_resize_end(Some(id));

        if self.active_window_id.as_ref() == Some(id) {
            self.active_window_id = self.tiles.first().map(|(tile, _)| tile.window().id().clone());
        }

        Some(tile)
    }

    /// Moves a free window to an ocean-absolute position, animating when far enough.
    pub fn move_to(&mut self, id: &W::Id, pos: Point<f64, Logical>, animate: bool) {
        // Moves up to this logical pixel distance are not animated.
        const ANIMATION_THRESHOLD_SQ: f64 = 10. * 10.;

        let Some((tile, old_pos)) = self
            .tiles
            .iter_mut()
            .find(|(tile, _)| tile.window().id() == id)
        else {
            return;
        };

        let from = *old_pos;
        *old_pos = pos;

        let diff = from - pos;
        if animate && diff.x * diff.x + diff.y * diff.y > ANIMATION_THRESHOLD_SQ {
            tile.animate_move_from(from - pos);
        }
    }

    /// Puts a free window at an ocean position as it is, with no animation and without touching
    /// one that is running. For moves made frame by frame, like the tie physics.
    pub fn set_position(&mut self, id: &W::Id, pos: Point<f64, Logical>) {
        if let Some((_, old_pos)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id)
        {
            *old_pos = pos;
        }
    }

    /// The window being interactively resized, if any.
    pub fn resizing_window(&self) -> Option<&W::Id> {
        self.interactive_resize.as_ref().map(|resize| &resize.window)
    }

    pub fn move_by(&mut self, id: &W::Id, delta: Point<f64, Logical>, animate: bool) {
        let Some(pos) = self.position(id) else {
            return;
        };
        self.move_to(id, pos + delta, animate);
    }

    /// Activates a free window, raising it to the front.
    pub fn activate_window(&mut self, id: &W::Id) -> bool {
        let Some(idx) = self.idx_of(id) else {
            return false;
        };

        if idx != 0 {
            let tile = self.tiles.remove(idx);
            self.tiles.insert(0, tile);
        }

        self.active_window_id = Some(id.clone());
        true
    }

    pub fn activate_window_without_raising(&mut self, id: &W::Id) -> bool {
        if !self.has_window(id) {
            return false;
        }

        self.active_window_id = Some(id.clone());
        true
    }

    /// Deactivates the active window if it is the given one.
    pub fn deactivate_window_if(&mut self, id: &W::Id) {
        if self.active_window_id.as_ref() == Some(id) {
            self.active_window_id = None;
        }
    }

    /// Topmost free window under an ocean-absolute point.
    pub fn window_under(&self, pos_in_ocean: Point<f64, Logical>) -> Option<(&W, HitType)> {
        self.tiles
            .iter()
            .find_map(|(tile, tile_pos)| HitType::hit_tile(tile, *tile_pos, pos_in_ocean))
    }

    /// Free windows, front-to-back (index 0 is topmost).
    pub fn tiles_front_to_back(&self) -> impl Iterator<Item = &Tile<W>> + '_ {
        self.tiles.iter().map(|(tile, _)| tile)
    }

    pub fn verify_invariants(&self) {
        #[cfg(test)]
        {
            assert!(
                self.active_window_id
                    .as_ref()
                    .is_none_or(|id| self.has_window(id)),
                "active window must be present"
            );
        }
    }

    /// Refreshes window state, mirroring what a workspace does for its windows.
    ///
    /// Free windows are floating as far as their clients are concerned, and bounded by the
    /// view of the monitor whose camera last showed them.
    pub fn refresh(&mut self, is_active: bool, is_focused: bool, allow_size_sync: bool) {
        let active = self.active_window_id.clone();
        let view_size = self.view_size;

        for (tile, _) in &mut self.tiles {
            let win = tile.window_mut();

            win.set_active_in_column(true);
            win.set_floating(true);

            let mut is_active = is_active && Some(win.id()) == active.as_ref();
            if self.options.deactivate_unfocused_windows {
                is_active &= is_focused;
            }
            win.set_activated(is_active);

            let resize_data = self
                .interactive_resize
                .as_ref()
                .filter(|resize| &resize.window == win.id())
                .map(|resize| resize.data);
            win.set_interactive_resize(resize_data);

            let border_config = self.options.layout.border.merged_with(&win.rules().border);
            let bounds = compute_free_toplevel_bounds(border_config, view_size);
            win.set_bounds(bounds);

            // Free windows keep their own size. Only nudge while nothing else has a size
            // request in flight (and never while the window is being dragged, where the pointer
            // decides where it goes and any configure is noise): the nudge clears any stale tile size from when the window was
            // in an island and leaves the window sizing itself, after which this stops firing.
            if allow_size_sync && win.size_request_idle() {
                if let Some(size) = win.expected_size() {
                    win.request_size_once(size, false);
                }
            }

            // If transactions are disabled, also disable combined throttling, for more
            // intuitive behavior.
            let intent = if self.options.disable_resize_throttling {
                ConfigureIntent::CanSend
            } else {
                win.configure_intent()
            };

            if matches!(
                intent,
                ConfigureIntent::CanSend | ConfigureIntent::ShouldSend
            ) {
                win.send_pending_configure();
            }

            win.refresh();
        }
    }

    pub fn descendants_added(&mut self, id: &W::Id) -> bool {
        let Some(idx) = self.idx_of(id) else {
            return false;
        };

        // Raise the window and its children to the top.
        let tile = self.tiles.remove(idx);
        self.tiles.insert(0, tile);
        true
    }

    /// Clears focus from the free space, e.g. when an island window is focused.
    pub fn clear_active_window(&mut self) {
        self.active_window_id = None;
    }

    /// Side-band resize edges for the double-click gestures.
    pub fn resize_gesture_edges_under(
        &self,
        pos_in_ocean: Point<f64, Logical>,
    ) -> Option<ResizeEdge> {
        for (tile, tile_pos) in self.tiles_with_render_positions() {
            let pos_within_tile = pos_in_ocean - tile_pos;
            if tile.hit(pos_within_tile).is_none() {
                continue;
            }

            let size = tile.tile_size().to_f64();
            let mut edges = ResizeEdge::empty();
            if pos_within_tile.x < size.w / 3. {
                edges |= ResizeEdge::LEFT;
            } else if 2. * size.w / 3. < pos_within_tile.x {
                edges |= ResizeEdge::RIGHT;
            }
            if pos_within_tile.y < size.h / 3. {
                edges |= ResizeEdge::TOP;
            } else if 2. * size.h / 3. < pos_within_tile.y {
                edges |= ResizeEdge::BOTTOM;
            }

            return Some(edges);
        }

        None
    }

    /// Resize edges under an ocean-absolute point, for the topmost free window.
    ///
    /// The active corner is the corner nearest the pointer. A press in the middle still returns a
    /// corner so Mod+right-click never falls through to the client as a plain right-click.
    pub fn resize_edges_under(&self, pos_in_ocean: Point<f64, Logical>) -> Option<ResizeEdge> {
        for (tile, tile_pos) in self.tiles_with_render_positions() {
            let pos_within_tile = pos_in_ocean - tile_pos;
            if tile.hit(pos_within_tile).is_none() {
                continue;
            }

            let size = tile.tile_size().to_f64();

            // Resize from the corner nearest the pointer. A side press therefore chooses the
            // nearer vertical and horizontal half instead of resizing only one axis.
            let mut edges = ResizeEdge::empty();
            edges |= if pos_within_tile.x < size.w / 2. {
                ResizeEdge::LEFT
            } else {
                ResizeEdge::RIGHT
            };
            edges |= if pos_within_tile.y < size.h / 2. {
                ResizeEdge::TOP
            } else {
                ResizeEdge::BOTTOM
            };

            return Some(edges);
        }

        None
    }

    fn snap_resize_geometry(
        pos: Point<f64, Logical>,
        size: Size<f64, Logical>,
        edges: ResizeEdge,
        xs: &[f64],
        ys: &[f64],
    ) -> (Point<f64, Logical>, Size<f64, Logical>, super::FreeSnap) {
        let (x, width, guide_x) = if edges.intersects(ResizeEdge::LEFT_RIGHT) {
            super::snap_resize_axis(xs, pos.x, size.w, edges.contains(ResizeEdge::LEFT))
        } else {
            (pos.x, size.w, None)
        };
        let (y, height, guide_y) = if edges.intersects(ResizeEdge::TOP_BOTTOM) {
            super::snap_resize_axis(ys, pos.y, size.h, edges.contains(ResizeEdge::TOP))
        } else {
            (pos.y, size.h, None)
        };

        (
            Point::from((x, y)),
            Size::from((width, height)),
            super::FreeSnap {
                x: guide_x,
                y: guide_y,
            },
        )
    }

    pub fn interactive_resize_begin(&mut self, window: W::Id, edges: ResizeEdge) -> bool {
        if self.interactive_resize.is_some() {
            return false;
        }

        let Some((tile, position)) = self
            .tiles
            .iter_mut()
            .find(|(tile, _)| tile.window().id() == &window)
        else {
            return false;
        };

        let original_window_size = tile.window_size();
        let original_tile_size = tile.tile_size();
        let original_window_position = Some(*position);
        self.interactive_resize = Some(InteractiveResize {
            window,
            original_window_size,
            original_tile_size,
            original_window_position,
            data: InteractiveResizeData { edges },
        });

        true
    }

    pub fn interactive_resize_update(
        &mut self,
        window: &W::Id,
        delta: Point<f64, Logical>,
        xs: &[f64],
        ys: &[f64],
    ) -> (bool, super::FreeSnap) {
        let no_snap = super::FreeSnap { x: None, y: None };
        let Some(resize) = &self.interactive_resize else {
            return (false, no_snap);
        };
        if window != &resize.window {
            return (false, no_snap);
        }

        let original_window_size = resize.original_window_size;
        let original_tile_size = resize.original_tile_size;
        let original_pos = resize.original_window_position.unwrap_or_default();
        let edges = resize.data.edges;
        let Some(tile) = self.tile(window) else {
            return (false, no_snap);
        };
        let min_size = tile.window().min_size();
        let max_size = tile.window().max_size();

        let border_w = original_tile_size.w - original_window_size.w;
        let border_h = original_tile_size.h - original_window_size.h;
        let mut tile_size = original_tile_size;
        if edges.intersects(ResizeEdge::LEFT_RIGHT) {
            tile_size.w += if edges.contains(ResizeEdge::LEFT) {
                -delta.x
            } else {
                delta.x
            };
        }
        if edges.intersects(ResizeEdge::TOP_BOTTOM) {
            tile_size.h += if edges.contains(ResizeEdge::TOP) {
                -delta.y
            } else {
                delta.y
            };
        }

        let client_w = ensure_min_max_size(
            (tile_size.w - border_w).round().clamp(1., 100_000.) as i32,
            min_size.w,
            max_size.w,
        );
        let client_h = ensure_min_max_size(
            (tile_size.h - border_h).round().clamp(1., 100_000.) as i32,
            min_size.h,
            max_size.h,
        );
        tile_size = Size::from((
            f64::from(client_w) + border_w,
            f64::from(client_h) + border_h,
        ));

        let fixed_right = original_pos.x + original_tile_size.w;
        let fixed_bottom = original_pos.y + original_tile_size.h;
        let pos = Point::from((
            if edges.contains(ResizeEdge::LEFT) {
                fixed_right - tile_size.w
            } else {
                original_pos.x
            },
            if edges.contains(ResizeEdge::TOP) {
                fixed_bottom - tile_size.h
            } else {
                original_pos.y
            },
        ));

        let (mut pos, mut tile_size, mut snap) =
            Self::snap_resize_geometry(pos, tile_size, edges, xs, ys);
        let client_w = ensure_min_max_size(
            (tile_size.w - border_w).round().clamp(1., 100_000.) as i32,
            min_size.w,
            max_size.w,
        );
        let client_h = ensure_min_max_size(
            (tile_size.h - border_h).round().clamp(1., 100_000.) as i32,
            min_size.h,
            max_size.h,
        );
        tile_size = Size::from((
            f64::from(client_w) + border_w,
            f64::from(client_h) + border_h,
        ));
        pos.x = if edges.contains(ResizeEdge::LEFT) {
            fixed_right - tile_size.w
        } else {
            original_pos.x
        };
        pos.y = if edges.contains(ResizeEdge::TOP) {
            fixed_bottom - tile_size.h
        } else {
            original_pos.y
        };

        // Size limits can move the active edge off a snap target; don't draw a guide that no
        // longer corresponds to the resized edge.
        if let Some(guide) = snap.x {
            let active = if edges.contains(ResizeEdge::LEFT) {
                pos.x
            } else {
                pos.x + tile_size.w
            };
            if (active - guide).abs() > 0.5 {
                snap.x = None;
            }
        }
        if let Some(guide) = snap.y {
            let active = if edges.contains(ResizeEdge::TOP) {
                pos.y
            } else {
                pos.y + tile_size.h
            };
            if (active - guide).abs() > 0.5 {
                snap.y = None;
            }
        }

        if let Some(tile) = self.tile_mut(window) {
            tile.window_mut()
                .request_size_once(Size::from((client_w, client_h)), false);
        }
        self.move_to(window, pos, false);
        (true, snap)
    }

    pub fn interactive_resize_end(&mut self, window: Option<&W::Id>) {
        let Some(resize) = &self.interactive_resize else {
            return;
        };

        if let Some(window) = window {
            if window != &resize.window {
                return;
            }
        }

        self.interactive_resize = None;
    }

    fn idx_of(&self, id: &W::Id) -> Option<usize> {
        self.tiles
            .iter()
            .position(|(tile, _)| tile.window().id() == id)
    }
}

// {{{ Free-window rule support (ported from the deleted floating layer)
//
// A window that opens free gets its size and position from its window rules, resolved against
// the view of the monitor it opens on — the same reference frame niri used for floating
// windows, since free windows have no working area of their own.

impl<W: LayoutElement> FreeSpace<W> {
    /// Sends the initial configure for a window that opens free.
    pub fn configure_new_window(
        &self,
        window: &smithay::desktop::Window,
        width: Option<PresetSize>,
        height: Option<PresetSize>,
        rules: &ResolvedWindowRules,
    ) {
        window.with_surfaces(|surface, data| {
            send_scale_transform(surface, data, self.scale, self.transform);
        });

        let toplevel = window.toplevel().expect("no x11 support");
        let (min_size, max_size) = with_states(toplevel.wl_surface(), |state| {
            let mut guard = state.cached_state.get::<SurfaceCachedState>();
            let current = guard.current();
            (current.min_size, current.max_size)
        });

        toplevel.with_pending_state(|state| {
            if state.states.contains(xdg_toplevel::State::Fullscreen) {
                state.size = Some(self.view_size.to_i32_round());
            } else if state.states.contains(xdg_toplevel::State::Maximized) {
                state.size = Some(self.view_size.to_i32_round());
            } else {
                state.size = Some(self.new_window_size(width, height, rules, (min_size, max_size)));
            }

            state.bounds = Some(self.new_window_toplevel_bounds(rules));
        });
    }

    /// Size a window opening free should take, from its rules (0 means "the window picks").
    pub fn new_window_size(
        &self,
        width: Option<PresetSize>,
        height: Option<PresetSize>,
        rules: &ResolvedWindowRules,
        min_max: (Size<i32, Logical>, Size<i32, Logical>),
    ) -> Size<i32, Logical> {
        free_window_size(self.view_size, &self.options, width, height, rules, min_max)
    }

    /// Toplevel bounds for a window opening free.
    pub fn new_window_toplevel_bounds(&self, rules: &ResolvedWindowRules) -> Size<i32, Logical> {
        free_toplevel_bounds(self.view_size, &self.options, rules)
    }
}

/// Size a window opening free should take, from its rules (0 means "the window picks").
pub(super) fn free_window_size(
    view_size: Size<f64, Logical>,
    options: &Options,
    width: Option<PresetSize>,
    height: Option<PresetSize>,
    rules: &ResolvedWindowRules,
    (min_size, max_size): (Size<i32, Logical>, Size<i32, Logical>),
) -> Size<i32, Logical> {
    let border = options.layout.border.merged_with(&rules.border);

        let resolve = |size: Option<PresetSize>, view: f64| {
            let Some(size) = size else {
                return 0;
            };

            let size = match size {
                PresetSize::Proportion(proportion) => {
                    let mut size = view * proportion;
                    if !border.off {
                        size -= border.width * 2.;
                    }
                    size
                }
                PresetSize::Fixed(size) => f64::from(size),
            };

            max(1, size.floor() as i32)
        };

        let mut size = Size::from((
            resolve(width, view_size.w),
            resolve(height, view_size.h),
        ));

        // A fixed size rule is honoured on open; otherwise the window picks its own size.
        let (min_size, max_size) = rules.apply_min_max_size(min_size, max_size);
        size.w = ensure_min_max_size_maybe_zero(size.w, min_size.w, max_size.w);
        if min_size.h == max_size.h {
            size.h = ensure_min_max_size(size.h, min_size.h, max_size.h);
        } else if size.h > 0 {
            size.h = max(size.h, min_size.h);
        }

        size
}

/// Toplevel bounds for a window opening free.
pub(super) fn free_toplevel_bounds(
    view_size: Size<f64, Logical>,
    options: &Options,
    rules: &ResolvedWindowRules,
) -> Size<i32, Logical> {
    let border_config = options.layout.border.merged_with(&rules.border);

    let mut border = 0.;
    if !border_config.off {
        border = border_config.width * 2.;
    }

    Size::from((
        f64::max(view_size.w - border, 1.),
        f64::max(view_size.h - border, 1.),
    ))
    .to_i32_floor()
}

impl<W: LayoutElement> FreeSpace<W> {
    /// Ocean position for a window opening free: its rule position, or centred in the view.
    ///
    /// The position is returned relative to the view's top-left; the caller adds the camera's
    /// home to turn it into ocean coordinates.
    pub fn new_window_position(
        &self,
        rules: &ResolvedWindowRules,
        size: Size<f64, Logical>,
        cursor: Option<Point<f64, Logical>>,
    ) -> Point<f64, Logical> {
        let Some(pos) = rules.default_floating_position else {
            // With no rule, a window opens centred on the cursor: launcher-spawned windows appear
            // where the user is looking, not in the middle of the view. `cursor` is in the same
            // view coordinates as the returned position (see `Monitor::output_to_view`), and is
            // only set when the cursor is on the output the window opens on.
            //
            // A cursor that has not moved yet sits at the view's origin, which would put every
            // window in the top-left corner before the user touches the mouse. Treat that as "no
            // cursor" and fall back to the middle of the view.
            let cursor = cursor.filter(|cursor| *cursor != Point::from((0., 0.)));
            return match cursor {
                Some(cursor) => cursor - size.to_point().downscale(2.),
                None => (self.view_size.to_point() - size.to_point()).downscale(2.),
            };
        };

        let area = Rectangle::from_size(self.view_size);

        let mut point = Point::from((pos.x.0, pos.y.0));
        if matches!(
            pos.relative_to,
            RelativeTo::TopRight | RelativeTo::BottomRight | RelativeTo::Right
        ) {
            point.x = area.size.w - size.w - point.x;
        }
        if matches!(
            pos.relative_to,
            RelativeTo::BottomLeft | RelativeTo::BottomRight | RelativeTo::Bottom
        ) {
            point.y = area.size.h - size.h - point.y;
        }
        if matches!(pos.relative_to, RelativeTo::Top | RelativeTo::Bottom) {
            point.x += area.size.w / 2.0 - size.w / 2.0;
        }
        if matches!(pos.relative_to, RelativeTo::Left | RelativeTo::Right) {
            point.y += area.size.h / 2.0 - size.h / 2.0;
        }

        point
    }

    /// Sets a free window's width, for the `set-window-width` action.
    pub fn set_window_width(&mut self, id: Option<&W::Id>, change: SizeChange, animate: bool) {
        let Some(id) = id.or(self.active_window_id.as_ref()) else {
            return;
        };

        let view = self.view_size.w;
        let Some((tile, _)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id) else {
            return;
        };

        tile.floating_preset_width_idx = None;

        let win = tile.window();
        let current_window = win.expected_size().unwrap_or_else(|| win.size()).w;

        const MAX_PX: f64 = 100_000.;
        let win_width = match change {
            SizeChange::SetFixed(width) => f64::from(width),
            SizeChange::SetProportion(prop) => view * (prop / 100.).clamp(0., 10000.),
            SizeChange::AdjustFixed(delta) => f64::from(current_window.saturating_add(delta)),
            SizeChange::AdjustProportion(delta) => {
                f64::from(current_window) + view * delta / 100.
            }
        };
        let win_width = win_width.round().clamp(1., MAX_PX) as i32;

        let win = tile.window_mut();
        let min_size = win.min_size();
        let max_size = win.max_size();
        let win_width = ensure_min_max_size(win_width, min_size.w, max_size.w);

        // Keep the other axis at the window's current size.
        let win_height = win.expected_size().unwrap_or_else(|| win.size()).h;
        let win_height = ensure_min_max_size(win_height, min_size.h, max_size.h);

        win.request_size_once(Size::from((win_width, win_height)), animate);
    }

    /// Sets a free window's height, for the `set-window-height` action.
    pub fn set_window_height(&mut self, id: Option<&W::Id>, change: SizeChange, animate: bool) {
        let Some(id) = id.or(self.active_window_id.as_ref()) else {
            return;
        };

        let view = self.view_size.h;
        let Some((tile, _)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id) else {
            return;
        };

        tile.floating_preset_height_idx = None;

        let win = tile.window();
        let current_window = win.expected_size().unwrap_or_else(|| win.size()).h;

        const MAX_PX: f64 = 100_000.;
        let win_height = match change {
            SizeChange::SetFixed(height) => f64::from(height),
            SizeChange::SetProportion(prop) => view * (prop / 100.).clamp(0., 10000.),
            SizeChange::AdjustFixed(delta) => f64::from(current_window.saturating_add(delta)),
            SizeChange::AdjustProportion(delta) => {
                f64::from(current_window) + view * delta / 100.
            }
        };
        let win_height = win_height.round().clamp(1., MAX_PX) as i32;

        let win = tile.window_mut();
        let min_size = win.min_size();
        let max_size = win.max_size();
        let win_height = ensure_min_max_size(win_height, min_size.h, max_size.h);

        let win_width = win.expected_size().unwrap_or_else(|| win.size()).w;
        let win_width = ensure_min_max_size(win_width, min_size.w, max_size.w);

        win.request_size_once(Size::from((win_width, win_height)), animate);
    }
}
// }}}

/// Toplevel bounds for a free window: the view minus the border, with no gaps.
fn compute_free_toplevel_bounds(
    border_config: europa_config::Border,
    view_size: Size<f64, Logical>,
) -> Size<i32, Logical> {
    let mut border = 0.;
    if !border_config.off {
        border = border_config.width * 2.;
    }

    Size::from((
        f64::max(view_size.w - border, 1.),
        f64::max(view_size.h - border, 1.),
    ))
    .to_i32_floor()
}

// {{{ Close animation
impl<W: LayoutElement> FreeSpace<W> {
    /// Starts the close animation for a free window that is going away.
    ///
    /// The window's snapshot is rendered at its ocean position, so the animation follows the
    /// camera that shows it.
    pub fn start_close_animation_for_window(
        &mut self,
        renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
        id: &W::Id,
        blocker: crate::utils::transaction::TransactionBlocker,
    ) {
        let Some((tile, pos)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id)
        else {
            return;
        };

        let Some(snapshot) = tile.take_unmap_snapshot() else {
            return;
        };

        let tile_size = tile.tile_size();
        let pos = *pos;
        let anim = Animation::new(
            self.clock.clone(),
            0.,
            1.,
            0.,
            self.options.animations.window_close.anim,
        );

        let blocker = if self.options.disable_transactions {
            crate::utils::transaction::TransactionBlocker::completed()
        } else {
            blocker
        };

        let scale = smithay::utils::Scale::from(self.scale.fractional_scale());
        match ClosingWindow::new(renderer, snapshot, scale, tile_size, pos, blocker, anim) {
            Ok(closing) => self.closing_windows.push((closing, pos)),
            Err(err) => warn!("error creating a closing window animation: {err:?}"),
        }
    }
}
// }}}

impl<W: LayoutElement> FreeSpace<W> {
    /// Windows playing their close animation, with their ocean positions.
    pub fn closing_windows(&self) -> impl Iterator<Item = (&ClosingWindow, &Point<f64, Logical>)> {
        self.closing_windows.iter().map(|(closing, pos)| (closing, pos))
    }
}

// {{{ Fullscreen and maximize
impl<W: LayoutElement> FreeSpace<W> {
    /// Fullscreens or unfullscreens a free window.
    ///
    /// Fullscreen covers the view (the camera's home), like niri's fullscreen covers the
    /// monitor; the window's position and size are remembered so unfullscreening puts it back.
    pub fn set_window_fullscreen(
        &mut self,
        id: &W::Id,
        value: bool,
        view_origin: Point<f64, Logical>,
        animate: bool,
        transaction: Option<crate::utils::transaction::Transaction>,
    ) {
        let Some((tile, pos)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id)
        else {
            return;
        };

        if value == tile.window().pending_sizing_mode().is_fullscreen() {
            return;
        }

        if value {
            // Remember the tile's own geometry, not the client's last acked size.
            let restore = (tile.tile_size().to_i32_round(), *pos - view_origin);
            self.fullscreen_restore.push((id.clone(), restore));

            *pos = view_origin;
            tile.request_fullscreen(animate, transaction);
        } else {
            let restore = self
                .fullscreen_restore
                .iter()
                .position(|(id2, _)| id2 == id)
                .map(|idx| self.fullscreen_restore.remove(idx).1);

            if let Some((size, offset)) = restore {
                *pos += offset;
                tile.request_tile_size(size.to_f64(), animate, transaction);
            } else {
                // No remembered size: the window opened straight into fullscreen and
                // never had a free size of its own, so it picks its size (0 × 0).
                tile.window_mut().request_size_once(Size::from((0, 0)), animate);
            }
        }
    }

    /// Maximizes or unmaximizes a free window: it fills the view, and returns where it was.
    pub fn set_window_maximized(
        &mut self,
        id: &W::Id,
        value: bool,
        view_origin: Point<f64, Logical>,
        animate: bool,
        transaction: Option<crate::utils::transaction::Transaction>,
    ) {
        let view_size = self.view_size;
        let Some((tile, pos)) = self.tiles.iter_mut().find(|(tile, _)| tile.window().id() == id)
        else {
            return;
        };

        if value == tile.window().pending_sizing_mode().is_maximized() {
            return;
        }

        if value {
            // Free windows keep their own size, so remember the size the window has now rather
            // than a tile size: the tile size is what the layout would impose, which is not
            // what the window comes back to.
            let restore = (tile.window().size(), *pos - view_origin);
            self.fullscreen_restore.push((id.clone(), restore));

            *pos = view_origin;
            tile.request_maximized(view_size, animate, transaction);
        } else {
            let restore = self
                .fullscreen_restore
                .iter()
                .position(|(id2, _)| id2 == id)
                .map(|idx| self.fullscreen_restore.remove(idx).1);

            if let Some((size, offset)) = restore {
                *pos += offset;
                tile.request_tile_size(size.to_f64(), animate, transaction);
            } else {
                // No remembered size: the window opened straight into maximize and
                // never had a free size of its own, so it picks its size (0 × 0).
                tile.window_mut().request_size_once(Size::from((0, 0)), animate);
            }
        }
    }
}
// }}}
