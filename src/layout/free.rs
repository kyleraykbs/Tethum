//! Free windows: windows placed directly on the ocean, outside any island.
//!
//! An island is a tiled strip anchored at an ocean origin (niri's scrolling layout wrapped
//! per monitor); a free window is a single window anchored at its own ocean position, with
//! nothing arranging it. Positions here are ocean-absolute logical coordinates, so unlike
//! niri's per-workspace floating layer there is no working area to clamp to: the ocean is
//! unbounded, and placement is the user's business (snap, don't block).

use std::rc::Rc;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Size};

use europa_config::utils::MergeWith as _;
use super::floating::compute_toplevel_bounds;
use super::tile::Tile;
use super::workspace::InteractiveResize;
use crate::utils::{ensure_min_max_size, ResizeEdge};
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
    /// Layout options.
    options: Rc<Options>,
    /// View size of the monitor this space was most recently configured from.
    ///
    /// Free windows have no owning monitor, so view-dependent properties (tile sizing
    /// bounds, animation config) follow whichever monitor asked last — in practice the
    /// focused one.
    view_size: Size<f64, Logical>,
    /// Scale of the monitor this space was most recently configured from.
    scale: f64,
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
            options,
            view_size: Size::from((0., 0.)),
            scale: 1.,
        }
    }

    pub fn update_config(&mut self, view_size: Size<f64, Logical>, scale: f64, options: Rc<Options>) {
        for (tile, _) in &mut self.tiles {
            tile.update_config(view_size, scale, options.clone());
        }

        self.view_size = view_size;
        self.scale = scale;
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
    }

    pub fn are_animations_ongoing(&self) -> bool {
        self.tiles.iter().any(|(tile, _)| tile.are_animations_ongoing())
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
    pub fn refresh(&mut self, is_active: bool, is_focused: bool) {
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
            let bounds = compute_toplevel_bounds(border_config, view_size);
            win.set_bounds(bounds);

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

    /// Resize edges under an ocean-absolute point, for the topmost free window.
    ///
    /// Mirrors the island behaviour: the outer third of each side is a resize edge.
    pub fn resize_edges_under(&self, pos_in_ocean: Point<f64, Logical>) -> Option<ResizeEdge> {
        for (tile, tile_pos) in &self.tiles {
            let pos_within_tile = pos_in_ocean - *tile_pos;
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

    pub fn interactive_resize_begin(&mut self, window: W::Id, edges: ResizeEdge) -> bool {
        if self.interactive_resize.is_some() {
            return false;
        }

        let Some((tile, _)) = self
            .tiles
            .iter_mut()
            .find(|(tile, _)| tile.window().id() == &window)
        else {
            return false;
        };

        self.interactive_resize = Some(InteractiveResize {
            window,
            original_window_size: tile.window_size(),
            data: InteractiveResizeData { edges },
        });

        true
    }

    pub fn interactive_resize_update(
        &mut self,
        window: &W::Id,
        delta: Point<f64, Logical>,
    ) -> bool {
        let Some(resize) = &self.interactive_resize else {
            return false;
        };

        if window != &resize.window {
            return false;
        }

        let original_window_size = resize.original_window_size;
        let edges = resize.data.edges;

        let Some((tile, _)) = self
            .tiles
            .iter_mut()
            .find(|(tile, _)| tile.window().id() == window)
        else {
            return false;
        };

        // Free windows have no working area, so sizes are absolute: resize from the original
        // size by the pointer delta, clamped to what the window allows.
        const MAX_PX: i32 = 100_000;

        let win = tile.window_mut();
        let min_size = win.min_size();
        let max_size = win.max_size();

        let mut width = original_window_size.w.round() as i32;
        let mut height = original_window_size.h.round() as i32;

        if edges.intersects(ResizeEdge::LEFT_RIGHT) {
            let dx = if edges.contains(ResizeEdge::LEFT) {
                -delta.x
            } else {
                delta.x
            };
            width = (original_window_size.w + dx).round().clamp(1., f64::from(MAX_PX)) as i32;
        }

        if edges.intersects(ResizeEdge::TOP_BOTTOM) {
            let dy = if edges.contains(ResizeEdge::TOP) {
                -delta.y
            } else {
                delta.y
            };
            height = (original_window_size.h + dy).round().clamp(1., f64::from(MAX_PX)) as i32;
        }

        let width = ensure_min_max_size(width, min_size.w, max_size.w);
        let height = ensure_min_max_size(height, min_size.h, max_size.h);

        win.request_size_once(Size::from((width, height)), false);

        true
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
