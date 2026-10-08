//! The ocean: europa's infinite 2D plane that all windows live on.
//!
//! Windows group into **islands** (niri's column-strip tiling, anchored at an
//! origin) or float as free windows. Outputs are **cameras** viewing a
//! rectangle of the ocean; no window belongs to an output.

use smithay::utils::{Logical, Point};

use super::workspace::{Workspace, WorkspaceId};
use super::LayoutElement;

/// Islands are identified by their workspace's id (1:1).
pub type IslandId = WorkspaceId;

/// A group of windows tiled together with the niri column-strip algorithm.
///
/// The island wraps a [`Workspace`] (the strip machinery, unmodified) and
/// anchors it at an ocean-absolute `origin`. Coordinates inside `workspace`
/// remain island-local; ocean-absolute = `origin + island-local`.
///
/// Islands are identified by their workspace's id: the two are 1:1.
#[derive(Debug)]
pub struct Island<W: LayoutElement> {
    /// Ocean-absolute position of the island's local `(0, 0)`.
    pub origin: Point<f64, Logical>,
    /// The tiling strip itself.
    pub workspace: Workspace<W>,
}

impl<W: LayoutElement> Island<W> {
    pub fn new(workspace: Workspace<W>) -> Self {
        Self {
            origin: Point::from((0.0, 0.0)),
            workspace,
        }
    }

    pub fn id(&self) -> WorkspaceId {
        self.workspace.id()
    }
}

/// A camera viewing the ocean through an output.
///
/// `origin` is the ocean-absolute point shown at the output's top-left
/// corner; `zoom` is output pixels per ocean logical unit. P1 keeps every
/// camera at `(0, 0)` / `1.0`, which makes the transform the identity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub origin: Point<f64, Logical>,
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            origin: Point::from((0.0, 0.0)),
            zoom: 1.0,
        }
    }
}

impl Camera {
    /// Ocean-absolute position -> output-local position.
    pub fn ocean_to_output(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let rel = pos - self.origin;
        Point::from((rel.x * self.zoom, rel.y * self.zoom))
    }

    /// Output-local position -> ocean-absolute position.
    pub fn output_to_ocean(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        Point::from((
            pos.x / self.zoom + self.origin.x,
            pos.y / self.zoom + self.origin.y,
        ))
    }
}

/// Global storage for all islands.
///
/// Monitors hold only [`WorkspaceId`] stacks into this storage; the islands
/// themselves are camera-independent. Lookup is a linear scan, which is fine
/// at realistic island counts (tens, not thousands).
#[derive(Debug)]
pub struct Ocean<W: LayoutElement> {
    islands: Vec<Island<W>>,
}

impl<W: LayoutElement> Default for Ocean<W> {
    fn default() -> Self {
        Self {
            islands: Vec::new(),
        }
    }
}

impl<W: LayoutElement> Ocean<W> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores an island, returning its id.
    pub fn insert(&mut self, island: Island<W>) -> WorkspaceId {
        let id = island.id();
        self.islands.push(island);
        id
    }

    pub fn insert_all(&mut self, islands: impl IntoIterator<Item = Island<W>>) {
        self.islands.extend(islands);
    }

    pub fn island(&self, id: WorkspaceId) -> Option<&Island<W>> {
        self.islands.iter().find(|island| island.id() == id)
    }

    pub fn island_mut(&mut self, id: WorkspaceId) -> Option<&mut Island<W>> {
        self.islands.iter_mut().find(|island| island.id() == id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace<W>> {
        self.island(id).map(|island| &island.workspace)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace<W>> {
        self.island_mut(id).map(|island| &mut island.workspace)
    }

    /// Removes an island, returning it.
    pub fn remove(&mut self, id: WorkspaceId) -> Option<Island<W>> {
        let idx = self.islands.iter().position(|island| island.id() == id)?;
        Some(self.islands.remove(idx))
    }

    pub fn iter(&self) -> impl Iterator<Item = &Island<W>> {
        self.islands.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Island<W>> {
        self.islands.iter_mut()
    }

    pub fn is_empty(&self) -> bool {
        self.islands.is_empty()
    }

    pub fn len(&self) -> usize {
        self.islands.len()
    }
}
