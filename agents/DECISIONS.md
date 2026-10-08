# Decision Log

## [2026-10-07] Full rename niri -> europa
- Decision: complete sweep of identifiers, crates, binary, IPC socket, session/desktop files, config path (~/.config/europa), snapshots; upstream URLs preserved (niri-wm org, wiki, matrix, copr, niri-flake links)
- Why: user chose "Full rename" over partial options; get identity over with while tree is pristine
- Reversible: yes (git revert cbd96b9)

## [2026-10-07] Europa builds from its own source, not upstream inputs
- Decision: dropped niri-stable/niri-unstable/nixpkgs-stable inputs; packages = { europa (self), xwayland-satellite-stable, xwayland-satellite-unstable }; nixos-stable check removed
- Why: niri-flake packaged upstream niri from separate inputs; europa IS this repo. nixos-25.11 only ships libdisplay-info 0.2, europa needs 0.3 -> cannot build on stable nixpkgs at all (real constraint, not convenience)
- Reversible: yes

## [2026-10-07] Zoom rendering: nearest-neighbor, not smoothed
- Decision: when the ocean camera zoom is implemented, window textures sample with GL_NEAREST (sharp pixels); no bilinear/soft filtering
- Why: user explicitly rejected soft scaling ("pixels are pixels"); integer/nearest steps keep texels honest
- Reversible: yes (texture filter is a renderer knob)

## [2026-10-07] niri-flake merged inline, renamed europa-flake
- Decision: kdl.nix/settings.nix/docs modules/justfile/post-commit copied into repo root, namespaced as europa (programs.europa, overlays.europa, nixosModules.europa, homeModules.europa); cachix option kept but scoped to xwayland-satellite only
- Why: user asked to integrate niri-flake "directly into" the project, renamed to europa; cachix (niri.cachix.org) only caches upstream xwayland-satellite builds, europa builds from self
- Reversible: yes

## [2026-10-07] Ocean placement: snap, don't block
- Decision: free placement between islands; proximity snap into alignment (with gap) when dragging near another edge; overlap allowed if user insists
- Why: keeps ocean a canvas, avoids full 2D collision solver; intra-island niri tiling already guarantees internal order
- Reversible: yes

## [2026-10-07] Attach gesture: drag-to-join
- Decision: dragging a free window onto an island slots it into the column strip at that position; dragging out frees it; matching keybinds for keyboard-only
- Why: direct manipulation matches the ocean metaphor; keybind parity keeps niri workflow
- Reversible: yes

## [2026-10-07] New windows spawn into the focused island
- Decision: new windows default into the focused island's strip (niri behavior preserved); free placement is a gesture away
- Why: keeps tiling muscle memory; ocean-ness stays opt-in per window
- Reversible: yes

## [2026-10-07] Focus: spatial nearest across whole ocean
- Decision: directional focus = nearest window in that direction, computed globally over ocean coordinates (islands and free windows alike)
- Why: extends niri's focus model to 2D without island-hopping state machine
- Reversible: yes

## [2026-10-07] P1: Ocean owns islands, monitors hold island id stacks
- Decision: `Layout.ocean: Ocean<W>` is the single owner of islands (`Island { origin, workspace }`); `Monitor.island_ids: Vec<WorkspaceId>` is only a stack; `MonitorSet::NoOutputs { island_ids }` likewise. Island id == its workspace id (1:1). Camera struct exists on Monitor, identity in P1 (origin 0, zoom 1).
- Why: user chose the full ownership move (kills output<->window binding). Islands never move between monitors/no-outputs anymore, only ids do.
- Reversible: yes (large revert)

## [2026-10-07] P1: mut helpers moved to MonitorSet; mut iterators yield ids
- Decision: `monitors_mut`/`monitor_for_output_mut`/`active_monitor_mut` live on MonitorSet so callers borrow `monitor_set` and `ocean` disjointly. `workspaces_with_render_geo_mut` was replaced by `workspace_geos_with_ids` + per-call `ocean.workspace_mut(id)` (borrowck forbids returning refs derived from a captured &mut).
- Why: borrow-checker constraints of split-field ownership; keeps call sites explicit.
- Reversible: yes

## [2026-10-08] P2: camera pan is a viewport offset over niri's stack geometry
- Decision: `Camera { pan, zoom }` where pan is the offset from the home view (active island's stack slot). Applied in `Monitor::workspaces_render_geo()` (the one geometry function), so render, hit-testing, insert hints, xray and interactive-move all inherit it. Actions: `pan-camera-{left,right,up,down}` (10% of view per invocation), `reset-camera`.
- Why: niri's stack geometry already means "island position - view position", so the pan composes with existing scroll/switch machinery instead of replacing it; not re-plumbing scrolling.rs's view_offset/animations (that unification is a separate, larger change).
- Side decision: panning resets when the active island changes (niri-like per-workspace view semantics); the dragged tile's render position is pan-corrected.
- Reversible: yes

## [2026-10-08] P2b: per-monitor island columns; cameras can see each other's islands
- Decision: each monitor's island stack occupies a column on the ocean, spaced by `Monitor::column_width`
  (view width + the 10%-of-height island gap), in monitor order. A camera's home is its own column, so
  pan is a pure view offset; `Camera` keeps `{ pan, zoom }` unchanged from P2.
- Cross-camera visibility: `Layout::foreign_island_placements()` hands a viewer the other monitors' islands
  as home-relative positions; `Monitor::render_workspaces()` chains them after its own stack and culls to
  the view. Both cameras render the same island, each with its own zoom/scale.
- Own stack stays on the existing pixel-exact geometry path (`workspaces_render_geo`), so single-monitor
  rendering (and all snapshots) is bit-identical; foreign islands accept sub-pixel rounding differences.
- Known limits (deferred): hit-testing/insert hints stay per-monitor, so an island visible through another
  camera is drawn but not interactive (P4/P5: drag + spatial focus own input routing). Cross-monitor
  rendering mixes output scales as-is; scale-aware rendering is a later refinement. Columns follow monitor
  order, not the physical arrangement in the global space.
- Reversible: yes
