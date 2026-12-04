# Decision Log

## [2026-10-07] Full rename niri -> tethum
- Decision: complete sweep of identifiers, crates, binary, IPC socket, session/desktop files, config path (~/.config/tethum), snapshots; upstream URLs preserved (niri-wm org, wiki, matrix, copr, niri-flake links)
- Why: user chose "Full rename" over partial options; get identity over with while tree is pristine
- Reversible: yes (git revert cbd96b9)

## [2026-10-07] Tethum builds from its own source, not upstream inputs
- Decision: dropped niri-stable/niri-unstable/nixpkgs-stable inputs; packages = { tethum (self), xwayland-satellite-stable, xwayland-satellite-unstable }; nixos-stable check removed
- Why: niri-flake packaged upstream niri from separate inputs; tethum IS this repo. nixos-25.11 only ships libdisplay-info 0.2, tethum needs 0.3 -> cannot build on stable nixpkgs at all (real constraint, not convenience)
- Reversible: yes

## [2026-10-07] Zoom rendering: nearest-neighbor, not smoothed
- Decision: when the ocean camera zoom is implemented, window textures sample with GL_NEAREST (sharp pixels); no bilinear/soft filtering
- Why: user explicitly rejected soft scaling ("pixels are pixels"); integer/nearest steps keep texels honest
- Reversible: yes (texture filter is a renderer knob)

## [2026-10-07] niri-flake merged inline, renamed tethum-flake
- Decision: kdl.nix/settings.nix/docs modules/justfile/post-commit copied into repo root, namespaced as tethum (programs.tethum, overlays.tethum, nixosModules.tethum, homeModules.tethum); cachix option kept but scoped to xwayland-satellite only
- Why: user asked to integrate niri-flake "directly into" the project, renamed to tethum; cachix (niri.cachix.org) only caches upstream xwayland-satellite builds, tethum builds from self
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

## [2026-10-08] P3: free windows are an ocean-level space; snap, don't block
- Decision: free windows live in `Ocean.free: FreeSpace<W>` (new module `layout/free.rs`), a container of
  `Tile<W>` at **ocean-absolute** positions. It is a peer of an island, not a per-workspace floating layer
  (niri's `FloatingSpace` stays as-is for floating windows inside an island). No clamping: the ocean is infinite.
- Detach/attach: `toggle-window-free` moves the focused window between its island's strip and the ocean,
  keeping its on-screen position (island-local render position becomes the ocean position). Dragging a free
  window and releasing it over an island attaches it (column under the drop point); releasing elsewhere leaves
  it free. Dragging itself is a separate `free_drag` state in `Layout` rather than niri's interactive-move
  machinery: a free window has nowhere to be inserted, so it is moved in place instead of being removed.
- Rendering: every camera renders free windows whose rect it sees (`Monitor::render_free_windows`, output-local
  transform + cull), exactly like foreign islands. Focus: free windows have their own active window; a focused
  free window takes keyboard focus and island windows then draw no focus ring.
- Snap: while dragging, the window's edges snap to island edges and to other free windows' edges within
  `SNAP_DISTANCE` (16px). Snapping only nudges — overlap is never blocked. Keyboard moves
  (`move-floating-window`, `move-window-*`) move a free window by a tenth of the view, without snapping.
- Known limits (deferred): free windows cannot be resized yet (edge drags move them), no close animation for
  free windows, no window-rule driven free placement, hit-testing/drag only through the active monitor's camera
  (P5 owns cross-camera input), columns follow monitor order rather than the global-space arrangement.
- Reversible: yes

## [2026-10-08] P5: focus is spatial over the ocean; anything drawn is clickable
- Decision: directional focus is computed from ocean geometry, not from the island strip. Candidates are
  every window of every island plus every free window (`Layout::window_ocean_rects`); a candidate must lie
  beyond the focused window's edge in that direction, and the winner minimises `gap_along + 2 * gap_across`
  (`pick_spatial`). One rule covers columns, islands, free windows and monitors, since all of them are just
  rectangles on the ocean.
- Routed actions: focus-column-{left,right}, focus-window-{up,down} and their "or" variants go through
  `focus_spatial`; "or first/last" wraps to the global extreme (`focus_extreme`); the "or monitor/output"
  variants keep niri's output switch as the fallback when the ocean has nothing in that direction.
- Camera follows focus: after activating, if the window is outside the active camera's view and no island
  switch is animating, the camera pans by the minimal amount to bring it inside (32px margin). Free windows
  are revealed even mid-switch (they have no switch animation of their own).
- Cross-camera input: `Layout::window_under` hits in paint order — free windows, then other monitors' islands
  drawn by this camera (`foreign_window_under`, offsets converted back to output coordinates), then this
  monitor's own islands. Anything a camera draws is clickable; it focuses the window on its own monitor.
- Known limits (deferred): resize edges are still own-island only (free windows cannot be resized yet),
  no spatial focus *between outputs* by direction (the "or monitor" actions still use niri's output order).
- Reversible: yes

## [2026-10-08] P4: drag out to detach, drop on the pointer's column, free resize, guides
- Drag-out: dragging an island window and releasing it outside every island frees it in place
  (`interactive_move_end` checks the pointer's ocean position before inserting). The island is
  view-sized, so reaching ocean mid-drag needs a panned or zoomed-out camera, a second monitor's
  column, or the keyboard toggle.
- Drag edge-pan: pushing the pointer into the outer 32px band of the view while dragging pans the
  camera by 20px (screen-constant, i.e. divided by the view zoom) per motion event, so ocean is
  reachable with one monitor and no zoom. Starting a drag near the edge does not pan (it needs
  motion *towards* the edge), which keeps niri's interactive-move tests unchanged.
- Drop-attach uses the pointer position (not the window centre) to pick the column, falling back to
  the centre when the pointer is not over an island.
- Free windows resize from their edges (`FreeSpace::interactive_resize_*`, routed through
  `Layout::interactive_resize_*` and `resize_edges_under`): absolute sizes clamped to the window's
  min/max, both axes taken from the size at resize start (no working-area proportions).
- Snap guides: while a free drag is snapped, `FreeSnap` records the ocean coordinates it aligned to
  and each camera draws a 1px line there (SolidColor element, so guides pan and zoom with the ocean).
- Reversible: yes

## [2026-10-08] P6: camera zoom composes with the overview; nearest-neighbour sampling
- Decision: `Camera.zoom` (output pixels per ocean unit) is applied *on top of* niri's overview
  zoom, scaling about the view's centre: `loc = center + (base_loc - center) * zoom`, sizes × zoom,
  element rescale = overview × camera. At zoom 1 every transform is the identity, so single-monitor
  rendering and all snapshots are unchanged. Clamped to 0.1..16.
- `Monitor::ocean_to_output` / `output_to_ocean` are the one ocean↔output mapping (islands, free
  windows, foreign islands, hit-testing, insert hints, drag panning, guides); `ocean_view_rect` is
  the visible ocean band and is centred on the view centre at zoom (a bug the live check caught:
  it was anchored at the view's top-left).
- Sampling: when a camera is zoomed, the output's renderer samples window textures with
  `TextureFilter::Nearest` (both up- and downscale); at zoom 1 the filters stay Linear, so
  fractional-scale downscaling is untouched. Matches the recorded "pixels are pixels" decision.
- Action: `zoom-camera <factor>` (config) / `zoom-camera <factor>` (IPC, positional), binds
  `Mod+Alt+Equal` (1.25), `Mod+Alt+Minus` (0.8); `reset-camera` also resets the zoom.
- Known limits (deferred): cross-monitor rendering still mixes output scales, camera zoom is not
  reflected in IPC layouts, and the overview keeps its own zoom semantics.
- Reversible: yes

## [2026-10-08] P7: islands are shared ocean objects; monitors are cameras (model change)
- Decision (user): monitors are cameras on one shared space, and there is **one island by default**.
  `Island.origin` is now the truth for island placement; the per-monitor column/stack geometry, the
  foreign-island placement machinery and monitor-order columns are gone.
- `Monitor.island_ids` survives as the monitor's **view order** (which islands its camera can switch
  between); a new island joins every monitor's order. Camera home interpolates over the origins of the
  islands the fractional view-order index falls between, so island switches and touchpad gestures keep
  working unchanged. Switching resets pan and keeps zoom.
- Rendering and hit-testing cover **every island in view** through every camera (no own/foreign split);
  paint order is free windows, then islands in ocean order. Insert position comes from the pointer's ocean
  position: over an island it joins that island, on open ocean it creates a new one.
- Islands are created by `new-island`, by named workspaces in the config (laid out in a row) and by
  dropping a dragged window on open ocean (P8); automatic placements skip over existing islands so they
  never overlap. Islands can be dragged with Mod + pointer on their background, or with
  `move-island-{left,right,up,down}`; both snap to other islands' and free windows' edges.
- An island is configured by the first camera that claims it (output, size, scale, options); a camera of a
  different size shows it as it is. `Layout::refresh` refreshes each island once with the strongest claim
  from the cameras looking at it (otherwise a shared island's windows toggled activation per camera).
- Monitor add/remove no longer creates or redistributes islands; islands outlive the cameras.
- Known state: the layout test suite is green (117 tests). 10 compositor tests are red because they encode
  the pre-change model (per-monitor workspaces, floating-layer behaviour, workspace->output targeting):
  tests::floating::{resize_in_steps, resize_to_different_size, resize_to_different_then_same,
  unfocus_preserves_current_size, state_change_doesnt_break_use_window_size,
  unfullscreen_to_same_size_windowed_fullscreen_floating, unmaximize_to_same_size_windowed_fullscreen_floating},
  tests::fullscreen::{windowed_fullscreen, windowed_fullscreen_chain},
  tests::window_opening::target_output_and_workspaces. They are to be rewritten with P9 (floating -> free)
  and the remaining model updates.
- Reversible: yes (large revert)

## [2026-10-08] P8: dragging a window out makes an island; floating is what frees a window
- Decision (user): dragging a window out of an island always makes a **new island** there containing it;
  only *floating* a window makes it a truly free window. Dropping on an existing island still inserts.
- Implementation: `interactive_move_end` resolves the drop before touching the monitor set; on open ocean
  it creates an island centred on the pointer (`add_island_at`) and inserts the tile into it, otherwise it
  inserts into the island under the pointer. Drag-out-to-free (P4) is superseded by this.
- Reversible: yes

## [2026-10-08] Screencasts are cameras (spec, not yet implemented)
- Decision (user): **screencasts are cameras** on the ocean, like monitors. Each active cast gets its
  own camera (home + pan + zoom); the box titled **"screencast N"** *is* that camera's handle, and
  dragging its title pans the cast's camera — so the remote viewer's picture changes as you drag.
  The box stays anchored to the camera, not to the ocean.
- Scope: **every active cast** (output and window captures) gets a camera/box, **plus a standalone
  action** to create a cast-camera without a client requesting one (place a live view of a region on
  the ocean on purpose).
- Content: the box shows the **live captured content** (a mirror of the stream). It must be
  interactive: clicks go through to what the box shows, so you can act on the ocean content visible
  in it.
- Sequencing (user): finish P9's red tests first, then build this, then the rest of P10.
- Implementation sketch: casts live in `src/casts.rs` (`CastTarget` = output or window); a
  cast-camera needs a `Camera` (reuse `ocean::Camera`), a render path that renders the ocean through
  that camera instead of a monitor's (`Tethum::render` is already camera-based — a virtual camera
  needs a `Monitor`-shaped render target or a parameterised render), a title-bar element on the
  ocean that hit-tests as a drag handle, and pointer forwarding from the box into the cast camera's
  ocean coordinates.
- Reversible: yes

## [2026-10-13] Camera pan by drag (Mod+middle), wheel zoom (user request)
- Decision (user): Mod+middle-click-drag pans the camera; Mod+wheel zooms. Implemented as a built-in
  pointer grab (`input/camera_pan_grab.rs`) rather than a bind, since binds fire on click, not drag.
  The grab starts on Mod+Middle press *after* the bind lookup, so a config can still bind Mod+MouseMiddle.
- Math: per-frame motion is divided by the camera's zoom and negated before `pan_camera`, so the ocean
  tracks the pointer at any zoom (`view_to_output` maps `pos - pan` scaled by `zoom`).
- The user's binds live in the mycelion system flake (`config/tags/programs/desktopEnvironments/tethum.nix`
  + the `kyle` user module), not in the shipped default config.
- Reversible: yes

## [2026-10-13] mycelion integration: tethum as a tag
- Decision: tethum enters the user's system as `tags.tethum` (nixos module imports `tethum.nixosModules.tethum`
  + the overlay; home module enables `programs.tethum` with monitors from `mycelib.getCurrentSystem`),
  enabled in the `kyle` user. The nixos module sets `services.displayManager.sessionPackages`, which is what
  puts "tethum" in ly's session list. Input is `path:/home/kyle/projects/tethum` until the repo is pushed.
- Why: mirrors the existing `niri` tag exactly, so both compositors coexist as sessions.
- Reversible: yes

## [2026-10-16] Camera polish and live overlay boundary
- Decision: camera-only layout changes must force backend presentation. Redraw scheduling alone is insufficient because Winit/DRM damage trackers compare client render-element commits; a transparent compositor-owned element now increments its commit whenever a redraw is queued.
- Decision: camera drags retain the output captured at press time, and free-drag edge panning updates the camera before converting pointer coordinates to ocean coordinates. This prevents monitor-boundary jumps and stale snap/drop positions.
- Decision: visual coverage uses deterministic layout tests for camera pan/zoom, inverse transforms, independent monitor cameras, free dragging, snapping, and island attachment. The current GTK visual harness is static and has no pointer injection, so it cannot honestly claim live pointer coverage.
- Blocked design: monitor camera overlays and screencast camera boxes need an ocean render object, labels, capture composition, hit-testing, and pointer forwarding. A cosmetic rectangle would not satisfy the requested behavior; choose live compositor mini-views versus client-visible capture windows before implementation.
- Reversible: yes

## [2026-10-13] Free windows size themselves; islands are pruned globally
- Decision: a free window keeps its own size. `FreeSpace::refresh` hands sizing back to the window
  (`request_size_once(expected_size())`) whenever no size request of ours is outstanding and no
  interactive resize is in flight (`LayoutElement::size_request_idle`), so a state-change configure
  carries the window's real size rather than a stale tile size. `toggle_window_free` ports niri's
  floating-size rule: freeing restores the remembered size, or (0, 0) for a window that came out of
  fullscreen/maximize, or its current size otherwise, clamped by the rule's min/max; attaching
  remembers the free size, and only when one existed. `set_window_maximized` remembers the window's
  own size instead of `tile_size()`.
- Decision: islands are shared, so removing an empty one is global. `Monitor::clean_up_workspaces`
  and friends only remove it from their own view order, leaving dangling ids in every other
  monitor's list, which panicked in `with_windows_mut`. `Layout::prune_dangling_islands` reconciles
  view orders against the ocean (the source of truth) before they are walked, and repopulates a
  monitor that is left with no island.
- Test consequence: activation for free windows follows the camera, not the output, so the niri-era
  "focus another output" activation tricks became camera pans
  (`unfocus_free_window`/`refocus_free_window` in `tests/floating.rs`), and `toggle-window-floating`
  can no longer stand in for "unfullscreen into floating" (it re-attaches to an island).
- Why: without these the free-window model both forced sizes it had no business forcing and crashed
  on multi-monitor island cleanup.
- Reversible: yes

## [2026-10-18] Ocean-first free canvas: islands deleted
- Decision: the ocean holds ONLY free windows (`Ocean { free: FreeSpace }`); islands,
  workspaces, columns, strips, placements, view orders, insert hints, island drags, and the
  workspace/column/floating action surface are gone. `Monitor` is a camera (output + pan/zoom)
  plus overview/options. Every window opens free at a rule-derived ocean position anchored to
  the target camera's view; open-on-output selects the anchoring camera.
- Throttle semantics: a client is settled when its committed geometry matches the last sent
  size, not only when its ack names it (0 × 0 "you pick" opens left ack=0 × 0 stale forever).
  Implemented in `Mapped::configure_intent`; the geometry read stays outside the surface-state
  lock (nesting it deadlocks: `geometry()` re-locks the same surface state).
- Toggle (`toggle-window-floating/free`) drops fullscreen/maximize, otherwise re-requests the
  clamped expected size, skipping when already settled (a dangling same-size request throttles
  later resizes). Unfullscreen/unmaximize with no remembered free size asks 0 × 0.
- Strip modules (`scrolling.rs`, `workspace.rs`, `floating.rs`) still compile for their remaining
  external users (protocols, a11y, screenshots) but are unreachable from layout; orphaned items
  marked `allow(dead_code)` for later deletion, not silently kept.
- Suite: 102 lib + 19 config + ipc tests green; 225 file snapshots re-blessed to free-model sizes
  (bounds=view, 0 × 0 picks, 1 × 1 minimums); 1215 workspace-targeting snapshots deleted with the
  rewritten `target_output` test.
- Reversible: yes (large revert to ca559df)

## [2026-10-18] inhibit-shortcuts window rule + universal toggle-keyboard-shortcuts-inhibit
- Ported niri's rule-based shortcut inhibitor: `window-rule { inhibit-shortcuts true }` →
  `ResolvedWindowRules::compute` → `is_inhibiting_shortcuts`; the user's toggle-off lives in
  `rule_inhibit_disabled` and is cleared when the window regains focus (upstream 26.03 shape).
- Extended the toggle action with a compositor-side fallback: when the focused window has
  neither a protocol inhibitor nor the rule, the action toggles membership in
  `inhibit_shortcuts_toggled` — sticky for the window's lifetime. This makes the action (and
  `tethum msg action toggle-keyboard-shortcuts-inhibit`) work on any focused window instead of
  silently no-oping like upstream.
- Tests: `src/tests/binds.rs` `inhibiting_by_rule`, `inhibiting_by_toggle`; docs in the wiki
  (Window-Rules `inhibit-shortcuts`, Key-Bindings toggle section).
- Reversible: yes — drop the fallback branch to return to upstream semantics.

## [2026-10-18] Free-window commits repaint every camera that shows the window
- Decision: `Tethum::queue_redraw_for_window(window)` queues a redraw on every monitor whose
  `ocean_view_rect` overlaps the window's `render_rectangle` (plus the MRU output). The commit
  paths (mapped, unmapped, subtree, popup) fall back to it when `find_window_and_output` /
  `output_for_popup` return no output; `State::queue_redraw_for_popup` resolves a popup's root
  surface to its window first, and the unmapped path repaints all outputs since close animations
  live on the ocean.
- Why: in the ocean model every window is free, so `find_window_and_output` returns
  `(window, None)` and every output-guarded `queue_redraw` in the commit path was skipped:
  typing in a terminal did not repaint until something else redrew (camera pan/zoom use
  `queue_redraw_all`).
- Verified live nested (dev build, typing repaints immediately); no unit test — the redraw
  plumbing has no compositor-level harness in the suite.
- Reversible: yes

## [2026-10-18] Camera drag forwards motion to the inner pointer handle
- Decision: `CameraPanGrab::motion()` calls `handle.motion(data, None, event)`, and
  `relative_motion()` calls `handle.relative_motion(data, None, event)` while accumulating
  `relative_delta`, which `on_frame` prefers over the absolute delta — the same pattern niri's
  `MoveGrab`/`SpatialMovementGrab` use (`None` focus keeps motion from reaching clients).
- Why: the grab never forwarded to the handle, so the seat's pointer location stayed frozen at
  the press point: the cursor locked in place and `on_pointer_motion`'s
  `current_location() + delta` produced garbage absolute deltas, so the camera only jumped when
  the final delta landed.
- Reversible: yes

## [2026-10-18] One camera transform for render, input and layers; cursor-anchored zoom
- Decision: everything on the ocean goes through `Monitor::ocean_to_output` (zoom about the view
  center). `render_free_windows` relocates each window by `geo.loc - loc.upscale(zoom)` so the
  drawn rect equals the hit-tested one; the interactive move drops its extra `- pan * zoom`; snap
  guides use `ocean_to_output`; closing windows scale by `view_zoom` and land at `geo.loc`.
- `Monitor::output_to_ocean` is the exact inverse again: it undid the camera zoom about the
  center and then divided by `view_zoom`, double-applying the camera zoom whenever it was not 1.
- Zoom takes an anchor: `Layout::zoom_camera(output, factor, Some(cursor))` corrects the pan so
  the ocean point under the cursor stays put (test `zoom_camera_keeps_the_anchor_point_fixed`).
  Camera pan/zoom/reset resolve their output from the pointer (`State::camera_action_target`),
  falling back to the active output, so wheel zoom follows the monitor the cursor is on.
- Layer-shell order restored to niri's canonical front-to-back: Overlay, Top, windows, Bottom,
  Background. The fork pushed the top layer *below* the windows, so bars rendered under them.
  `render_above_top_layer` is deleted (the free canvas has no view-switch animations) and the
  keyboard-focus, pointer-contents and popup-grab order now match the render order.
- Verified live nested: zoom 0.5 with the cursor at (120, 40) puts the window border at (68, 25),
  matching the anchored prediction. Reversible: yes

## [2026-10-19] Zoom-aware input: client coordinates, resizes, sampling, niri-compat socket
- Client pointer coordinates: `Monitor::pointer_focus_location` picks the seat location so that
  `cursor - location` is the *unscaled* position within the window (clients must not see the
  camera zoom); `contents_under` uses it. New test
  `pointer_focus_location_keeps_client_coordinates_unzoomed`.
- `ResizeGrab::on_frame` divides the pointer delta by the monitor's `view_zoom` under the
  pointer, so a resize tracks the cursor at any zoom (sizes are view units).
- Texture sampling: magnifying (`camera.zoom > 1`) uses nearest-neighbour (kept blocky), while
  minifying keeps the linear filter so zooming out supersamples instead of aliasing. The
  unfiltered `zoom != 1` blanket from the camera-polish pass is gone.
- The session exports `NIRI_SOCKET` alongside `TETHUM_SOCKET` (same socket, same protocol). Niri
  aware tools detect a live `NIRI_SOCKET` and work: quickshell/DMS resolves the compositor as
  niri and its logout sends `{"Action":{"Quit":{"skip_confirmation":true}}}` — which is why
  "log out" did nothing before (DMS fell through to a Hyprland call).
- Reversible: yes

## [2026-10-19] Popup targets, launcher camera, client relative deltas
- `Layout::popup_target_rect` panics no more for free windows (`workspaces().find_map(..).unwrap()`
  was a cutover leftover: popups used to live in a workspace). Free windows get their own branch:
  fit horizontally within the window, full view height of the showing camera, expressed in
  window-local units (so it stays correct at any zoom), plus a non-panicking fallback.
- New windows with no parent/workspace/output target now anchor to the camera under the pointer
  (`AddWindowTarget::Output`), so launcher-spawned apps appear on the monitor being looked at
  instead of whichever camera last took keyboard focus.
- Client-facing `RelativeMotionEvent` deltas are divided by the camera zoom (only while no grab
  is active — grabs do their own scaling). Absolute coordinates were already unscaled, so clients
  dragging via `wl_pointer.relative_motion` accumulated the zoom error.
- Reversible: yes

## [2026-10-19] Launcher apps open on the camera under the pointer
- `send_initial_configure`'s last-resort monitor was the *active* one, which is why the commit
  path's cursor-based target (added earlier) was dead code: by mapping time the output was
  already pinned to the last keyboard-focused camera. The fallback now resolves the output under
  the pointer first (resolved before the `unmapped_windows` borrow), keeping rules, fullscreen
  requests and parent-following priorities above it.
- Verified with wev inside a nested instance at zoom 2 that client pointer coordinates are exact
  (enter position matched `ocean_to_output` of the window rect to sub-pixel): the reported
  click-drag drift is not a coordinate-conversion bug.
- Reversible: yes

## [2026-10-19] Pointer warp hints are zoom-aware
- `cursor_position_hint` mapped a client-local position as `origin + location`. With
  `Monitor::pointer_focus_location` the origin is cursor-dependent when zoomed, so recover the
  content origin (`origin * zoom - cursor * (zoom - 1)`) and scale the local point by the zoom;
  layer surfaces keep the one-to-one mapping. Only clients that warp the pointer (pointer
  constraints, games, remote desktop) are affected.
- Reversible: yes

## [2026-10-19] NIRI_SOCKET in the session env; zoomed drag and hit-alignment tests
- The session now imports `NIRI_SOCKET` into systemd/dbus alongside `TETHUM_SOCKET`. Bars and
  shells started by systemd (DMS) resolve the compositor from it, and their logout/keybind
  integration speaks the niri IPC that we share. Verified the exact DMS payload
  `{"Action":{"Quit":{"skip_confirmation":true}}}` quits a running instance cleanly (exit 0).
- New tests: `interactive_move_tracks_the_pointer_at_any_zoom` (a drag moves the window by the
  pointer delta divided by the view zoom, checked at 1x, 2x, 0.5x) and
  `hits_match_the_rendered_window_at_any_zoom` (with a border on, a hit at the rendered window
  centre reports the window's logical centre at 1x, 2x, 0.5x).
- Trap: `hit.win_pos` already includes the window's inset within its tile (`buf_loc`); adding
  `window_loc` again double-counts it. Verified by the border test failing with that change.
- Reversible: yes

## [2026-10-19] Screencast boxes: outline-only viewports (user spec)
- Decision (user, supersedes the 2026-10-08 camera-handle sketch): each active screencast gets an
  **outline-only box** on the ocean — no stream mirror is rendered into it (explicitly no
  overhead). The box *is* the cast's viewport: moving the box moves/pans what the remote viewer
  sees. Drag it by clicking the outline or the title box floating above it; the title box is
  filled with the same color as the outline. A drag arrow sits in the bottom-right corner and
  resizes the stream (the box's size drives the stream resolution and renegotiates via
  `Cast::ensure_size`).
- Colors: casts get a config color (`casts { color }`) and the stylix target sets it from the
  palette (base16 accent), like the border colors already do.
- Scope: PipeWire casts (they have `CastTarget`); wlr-screencopy stays output-based (one-shot/
  output captures by protocol).
- Implementation plan: `Casts { color }` config + snapshot; cast boxes stored with the ocean
  (stream_id, title, rect); seeded from the target view (output camera view / window rect) on
  cast start, removed on stop/target change; rendered per monitor (outline + filled title box +
  text + SE arrow) at the camera transform; a pointer grab for move (outline/title) and resize
  (arrow) without needing a modifier; `render_for_screen_cast` renders the ocean *through the
  box's rect* (crop+rescale+relocate of the free-window tiles) and sizes the stream from the box.
- Reversible: yes

## [2026-10-19] Portal picker gains a "Box" tab (default) on top of Window/Display
- Decision (user): keep the existing Window and Display tabs, but add a third **Box** tab,
  selected by default, which starts a cast of a *box* — an outline viewport on the ocean whose
  size is the cast resolution ("allows you to set the resolution of the cast"). The box is then
  draggable/resizable on the ocean per the screencast-box spec above; resizing changes the stream
  resolution and renegotiates via `Cast::ensure_size`.
- Prerequisite uncovered while diagnosing OBS: the session currently runs the real
  xdg-desktop-portal-gnome as the ScreenCast backend, so the fork's own picker never appears and
  its portal was not serving ScreenCast at all. The Box tab requires the fork's backend to be the
  active ScreenCast backend (`resources/tethum-portals.conf` + not running the gnome portal).
- Reversible: yes

- Implemented (2026-10-19): `casts { color }` config + stylix target (`base0E`) + settings.nix
  option; `CastBox { stream_id, title, rect }` stored in the ocean (`upsert_cast`, `cast`,
  `set_cast_rect`, `remove_cast`, `moved_rect`/`resized_rect` with a 64px minimum); boxes seeded
  from the cast target (output camera view / window rect) on start and retarget, dropped on stop;
  per-monitor render of outline + filled title box + "screencast N" text (cairo/pango textures
  cached per (stream, scale) in `Tethum::cast_text_cache`) + SE arrow; `CastBoxGrab` (title or
  outline drags the viewport, arrow resizes, deltas in view units, cumulative from the press);
  press hook before the window branches with no modifier; `render_box_casts` renders the ocean
  through the box rect (crop of the free-window tiles, stream size = box size, once per frame
  from the first sorted output) and the per-output cast paths skip box casts. Tests:
  `cast_box_moves_and_resizes`, `cast_box_hits_follow_the_camera` (title/outline/arrow at zoom
  1/2/0.5, interior pass-through).
- Portal note: the picker is xdg-desktop-portal-gnome's own UI (tethum provides the
  `org.gnome.Mutter.ScreenCast` stream side), so a custom "Box" tab is not reachable from this
  repo. Every display/window cast gets a box instead, whose size is the stream resolution —
  resizing on the ocean is the resolution control.

- Settled semantics (2026-10-19, sixth live report; supersedes the camera-handle, cover and
  own-camera drafts): the box rectangle *is* the visual capture area — the whole box streams.
  `CastBox { stream_id, title, rect, zoom }`: `rect` is the ocean region (dragging pans it,
  resizing enlarges it); `zoom` is the frozen stream pixels per ocean unit, taken at creation
  (stream size = `rect.size * zoom`), so no live monitor camera rescales the feed.
  The stream renders top-to-bottom: ocean free windows at `(ocean_pos - rect.loc) * zoom`, then
  the active monitor's background (background-layer wallpaper + backdrop colour) pinned to the
  box frame with a centered cover scale — so the whole box is filled and the wallpaper never pans
  with the camera — then a flat backdrop last. Element order is top-to-bottom (Smithay's damage
  tracker reverses it); earlier revisions pushed the backdrop first and it painted over windows.
  Boxes are user-owned: target re-announces never re-seed an existing rect.
- Reversible: yes

## [2026-10-19] Cast boxes: one fixed stream resolution, capture fitted into it (supersedes the box-sized stream)
- Decision (user): every box cast streams at a **fixed resolution** — `CAST_RESOLUTION` = 1280×720
  (`screencasting/mod.rs`), handed to `PipeWire::start_cast` and requested by every frame, so the
  size is negotiated once at cast start and never again. The box's `rect` stays the capture area,
  but it is now *scaled to fit* that frame: the content's long axis fills the frame, the content is
  centred, and the band on the short axis stays flat black. `CastBox` loses `zoom`.
- Why: the old model sized the stream from the box (`rect.size * zoom`) and asked the consumer for
  a new size on every box change. `pw_utils`'s `param_changed` accepts a consumer-proposed format
  only if it equals the pending request (`wrong size, waiting`), so a consumer that keeps its own
  size pins the stream on the last painted frame at the old size while its video element resizes —
  the user's "two sizes" report (content stuck in a corner of a bigger canvas).
- Why black: user asked for "black as the background", so the cast frame no longer reads
  `overview.backdrop-color`. The monitor background (wallpaper + backdrop colour) is still pinned,
  but only across the *fitted content* — the band around it stays black (set
  `overview { backdrop-color }` if a matching band is wanted instead).
- Consequences: resizing a box to a different aspect letterboxes instead of renegotiating; the
  stream resolution is now constant per cast (good for OBS/Discord); a resize can never stall the
  stream. The `casts` IPC response exposes neither the box nor the stream size.
- Tests: `cast_capture_fits_the_resolution` (fit, centring, band math, collapsed capture);
  `cast_box_moves_and_resizes` / `cast_box_hits_follow_the_camera` unchanged apart from seeding.
- Reversible: yes

## [2026-10-19] Box casts have no cursor elements (fixes the blank stream)
- Decision: `render_box_casts` passes no cursor data (`dequeue_buffer_and_render` now takes
  `Option<&CursorData>`), and Metadata-cursor consumers get `add_invisible_cursor()` instead.
- Why: it passed `CursorData::compute(&elements, elements.len(), ..)`, so every element counted as
  a pointer element. In `CursorMode::Metadata` the render then sliced
  `&elements[elem_count..]` — an empty list — so the *frame* was never drawn; the consumer only
  received the cursor bitmap (the whole scene, misclassified), which is why the picture sat in a
  fixed small box in the top-left and ignored the box size, with `glBlitFramebuffer` errors.
  Every "still confined" report up to now was that artifact, not the capture geometry.
- The pointer is screen chrome (like the bar), so it cannot be part of a box's feed.
- Reversible: yes

## [2026-10-19] Cast box chrome order and band colour
- Decision: the box's title text and arrow glyph are pushed **before** their fill; the band the
  fitted content does not reach is `overview.backdrop-color` (not a separate black).
- Why: elements go out front-to-back (Smithay's damage tracker draws the list in reverse), so the
  fill pushed last was covering its own label — the title was only visible past the box's right
  edge. The band is background, so it should be the compositor's background colour; user asked for
  "bars coloured the background colour" after seeing pure black.
- Reversible: yes

## [2026-10-19] `casts { band-color }`, defaulting to the backdrop colour
- Decision: the band around a box cast's fitted content is `casts { band-color }`; unset means
  `overview.backdrop-color`. Config field is `Casts.band_color: Option<Color>` (knuffel child
  `band-color`, merged with `merge_clone_opt`), exposed as `programs.tethum.settings.casts.band-color`.
- Why: the user wants a dedicated knob, but the common case is "same as the compositor background";
  an `Option` keeps the fallback live (a `Casts::default()` constant would ignore a custom
  `overview { backdrop-color }`).
- Naming: `band-color`, not `bar-color` — "bar" already means the shell bars in this config.
- Reversible: yes

## [2026-10-19] Cast box chrome renders above the window layer
- Decision: `render_cast_boxes` is pushed right after the top layer, before the interactive-move
  window and the free windows. Overlay and top layer surfaces (bar, notifications) stay above it.
- Why: the press path already tests `cast_box_under` before `window_under_cursor`, so the pointer
  grabbed the box while the eye saw the window on top of it. Drawing order now matches input. The
  box interior stays pass-through: only outline/title/arrow grab.
- Reversible: yes

## [2026-10-19] The pinned background is clipped to the fitted content
- Decision: the box's background element chain is crop(relocate(rescale(background))) with the crop
  = the fitted content rect in frame pixels.
- Why: "cover" overflows on the short axis, and the overflow was painting the band, so the band
  colour was invisible around a non-16:9 box (user: "at the edges it still shows wallpaper").
- Reversible: yes

## [2026-10-19] The picker is our own portal backend (Box | Window | Display)
- Decision (user): tethum ships `tethum-portal-picker`, a portal ScreenCast backend + GTK4 picker,
  with a Box tab (default, resolution + frame rate) next to Window and Display. Box is the portal's
  *virtual* source type, implemented as `RecordVirtual` on tethum's Mutter interface with `size`
  and `frame-rate` extension properties; the box seeds from the active monitor's view (user's
  choice) and streams exactly the requested resolution.
- Why not patch xdg-desktop-portal-gnome: its dialog is compiled into that package (no UI files),
  so adding a tab means patching upstream C on a moving target, and the box plumbing would still
  have to be invented. Our own backend is ~800 lines and follows the same protocol.
- Consequences: the session must route ScreenCast to us (`tethum-portals.conf` /
  `xdg.portal.config`) and install our `.portal` + service file; gnome's portal keeps the other
  interfaces. Window/Display show no live previews yet, and "Remember this selection" persistence
  is not implemented (every request shows the picker).
- Reversible: yes

## [2026-10-20] Convert Box picker Hz to PipeWire milli-Hz
- Decision: `RecordVirtual` accepts the picker's human frame rate (60), then converts it to the
  compositor/PipeWire milli-Hz convention (60_000) before `PipeWire::start_cast`.
- Why: the first implementation passed 60 directly into `make_video_params`, which advertises a
  fraction of 60/1000 = 0.06 FPS; OBS consequently received one frame every ~16–20 seconds.
- Reversible: yes

## [2026-10-20] Only Box/Virtual casts create ocean boxes
- Decision: `CastTarget::Output` and `CastTarget::Window` keep their native screencast paths and
  native stream sizes; `CastTarget::Virtual` is the only target that seeds and renders a draggable
  ocean `CastBox`.
- Why: selecting Display or Window in the picker must preserve the original niri behavior; the Box
  tab is the opt-in feature that asks for a fitted ocean viewport at a chosen resolution/fps.
- Reversible: yes

## [2026-10-20] Retargeting to Display/Window removes a prior Box
- Decision: when a cast target changes from Virtual to Output or Window, remove its existing
  `CastBox` before selecting the native render path.
- Why: the native renderer intentionally skips casts that have an Ocean box; leaving the old box
  made a retargeted monitor/window continue using the stale ocean viewport instead of following the
  selected monitor or window.
- Reversible: yes

## [2026-10-20] Refresh click-grab origin during zoomed client selection
- Decision: ClickGrab accepts the current focus origin when it is still the same surface, while
  retaining the original grab for transient no-focus states.
- Why: the camera makes window focus origins cursor-dependent; retaining the initial origin caused
  text-selection drags to drift farther from the pointer as the drag distance grew when zoomed.
- Reversible: yes

## [2026-10-20] Click grabs match surface trees, not exact subsurfaces
- Decision: refresh a zoomed click grab's focus origin when the current hit surface has the same
  root surface as the clicked surface; keep the original focus for another tree or no focus.
- Why: text selection can cross subsurfaces inside one client window. Exact WlSurface equality made
  the previous zoom fix fall back to the stale press-time origin and selection still drifted.
- Reversible: yes

## [2026-10-20] Active monitor follows pointer crossings
- Decision: update `Layout::active_output` on every pointer motion that enters a different output,
  independently of focus-follows-mouse and keyboard focus.
- Why: launcher clients such as Vicinae use the active output for placement; without this, moving
  the pointer alone left launchers opening on the last keyboard-focused monitor. This changes only
  the active camera target, not window activation or keyboard focus.
- Reversible: yes

## [2026-10-20] Box cursor is global and ocean-positioned
- Decision: a Box cast includes the mouse whenever its global ocean position is inside the Box rect,
  regardless of which monitor contains the pointer. Render the cursor using the pointer output's
  physical scale, then apply the Box camera transform.
- Why: the Box is an ocean viewport, not a monitor capture; restricting the pointer to the output
  pass that happens to render the stream made the cursor disappear when it crossed monitors.
- Reversible: yes

## [2026-10-21] Camera scroll binds are not rate-limited
- Decision: a scroll tick bound to a camera transform (`zoom-camera`, `pan-camera-*`) is always
  applied, cooldown or not. Discrete actions keep the cooldown's drop semantics.
- Why: ScrollTracker already coalesces device noise into whole ticks, so a cooldown only drops
  input, making zoom speed depend on how fast the wheel is turned
  ("it doesn't zoom out fast enough, it skips clicks if I scroll fast").
- Reversible: yes

## [2026-10-21] The three Oct-21 reverts were a bisect, not a defect; two are reinstated
- Decision: re-applied `724cc8f` (clip rounded geometry regardless of clip-to-geometry; stop casts
  on Paused/Error/Unconnected) and `fd4947f` (camera scroll ticks ignore the cooldown).
  `94f0c5a` (sharp bilinear filtering when zoomed) stays out: zoomed-in sampling keeps
  `TextureFilter::Nearest`.
- Why: the reverts were bisecting a *session environment* bug (the system flake declared the
  session unit, and NixOS's drop-in replaced the compositor's PATH — no `sh`, so `spawn "sh" "-c"`
  binds failed). Nothing in the reverted commits was the cause, so keeping them reverted only loses
  working behavior. The filtering feature was a separate, user-rejected direction ("keep nearest
  neighbour").
- Reversible: yes (re-revert)

## [2026-10-21] Corner anti-aliasing width comes from screen-space derivatives
- Decision: `tethum_rounding_alpha` now takes a per-fragment width computed as the screen-space
  derivative of the interpolated coordinates (`tethum_one_pixel`) instead of deriving the band from
  a scale uniform. The shaders that use it enable `GL_OES_standard_derivatives`.
- Why: the camera zoom is applied by wrapping render elements in a `RescaleRenderElement` at draw
  time, so an element's own scale is the *layout* scale and the band came out `zoom` pixels wide —
  corners and borders went soft exactly when zoomed in. Measured by `tests/rounded_corner_gpu.rs`:
  0.9 px at 1x and 3.4 px at 4x before, 1.2 px at both after.
- Reversible: yes

## [2026-10-21] The border ring covers a pixel of the content
- Decision: the ring's inner cut-out grows by 1.5 px instead of 0.5 (`FocusRing::thicken_corners`),
  and the clipped content mask may bleed 1 px past its geometry under the ring (`clip_bleed`, set
  only when a border ring is drawn; 0 for the alt-tab thumbnails).
- Why: every element's rect is rounded to physical pixels independently at draw time while its mask
  is computed from unrounded coordinates, so at fractional window positions and under zoom the
  content and the ring can miss each other by up to a pixel and let the blurred backdrop show as a
  seam. The 1 px of ring width costs a hair of content and cannot show outside the ring.
- Reversible: yes

## [2026-10-21] The ring overlaps the content; the content overscans under the ring
- Decision: `FocusRing` grows each of its eight parts *inward* past the cut-out (`grow = extra + 1`)
  so the cut-out, not the part's own edge, ends the border; `thicken_corners` goes back to 0.5.
  `ClippedSurfaceRenderElement` grows its drawn rect and its source rect by `bleed` (1 logical px,
  `src` grown by the matching buffer amount so clamped edge texels are sampled and the content is
  not stretched), and tile.rs only sets `bleed` when a border ring is drawn.
- Why: element rects are rounded to physical pixels independently at draw time (the monitor zooms by
  rescaling each element), so a part edge parked exactly on the window edge lands a pixel away from
  the content's edge and the backdrop shows through as a seam. Growing the parts is what makes the
  previous 0.5 px cut-out margin effective — before this, only the corner parts reached the cut-out,
  so corners came out thicker than the edges ("the rounded edges look wonky") and the straight edges
  kept their seam. Content overscan hides the disagreement under the ring without changing the
  visible width (the ring's cut-out still ends the border).
- Reversible: yes

## [2026-10-21] The compositor is the logind session process; the unit is optional
- Decision: `resources/tethum-session` no longer starts `tethum.service`. It imports the login
  manager environment and `exec tethum --session`. In session mode and only when not running as
  a systemd service, tethum starts the new `tethum-session.target` (after sockets + env import)
  and starts `tethum-shutdown.target` and unsets the imported variables on exit.
  `tethum.service` / `tethum-shutdown.target` remain for external session management, and the
  dinit branch of the script is untouched.
- Why: naming the compositor as a unit gave the logind session and the unit independent
  lifetimes. A unit restart (NixOS activation) closed the PAM session while systemd started the
  compositor again, leaving a `State=closing` seat; WirePlumber's seat-gated BlueZ monitor then
  stayed off, BlueZ removed its A2DP SDP records, and every device connect failed instantly with
  `br-connection-unknown`. Full chain in NOTES.md.
- Consequences: a new tethum build is picked up on the next login, not by restarting a unit
  (which can no longer restart the session's compositor). This diverges from niri's
  `niri-session` + `niri.service` model; the script keeps that path only for dinit.
- Reversible: yes — restore the `systemctl --user --wait start tethum.service` branch and let the
  unit drive the targets again.

## [2026-10-21] New windows open centred on the cursor
- Decision: `FreeSpace::new_window_position` takes an optional cursor (in view coordinates) and,
  when the window has no `default-floating-position` rule, places the window centred on it instead
  of in the middle of the view. A cursor at the view origin — i.e. one that has not moved since
  startup — is treated as absent, so the centred default still applies before the first pointer
  motion.
- Why: launcher-spawned windows landed in the middle of the view regardless of where the user was
  looking. `Monitor::output_to_view` (extracted from `output_to_ocean`, which now uses it) converts
  the cursor's output position into the frame `add_window` positions in.
- Reversible: yes (pass `None`)

## [2026-10-21] The mask ends the border on every side, including the straight ones
- Decision: `tethum_rounding_alpha`'s middle branch (the rect's own edges, away from the corners) is
  an anti-aliased inside/outside step biased outward, instead of a flat 1.0; the ring's parts grow
  outward as well as inward (`out = 2`, integral) so their own edges are never what the border ends
  on. `grow` is rounded up to an integer for the same reason.
- Why: the straight parts ended on a hard quad edge while the corner arcs ended on the anti-aliased
  mask, so the border stepped where they met and the band's width visibly wobbled around a corner.
  Making the mask decide both is the only way to have one continuous boundary.
- The offsets that move a part's rect must stay integral: element rects are rounded to physical
  pixels before the monitor applies the camera zoom, so a fractional logical offset is multiplied by
  the zoom before it is rounded away — a 1.5 px offset became a 1-2 px hole in the border at 6x
  zoom. With integral offsets the residual is sub-pixel and the new anti-aliased edge covers it.
- Measured by `border_width_is_uniform_around_the_outline` (straight vs radial corner widths at
  three positions/zooms) and `no_seam_between_content_and_border_ring`.
- Reversible: yes

## [2026-10-21] Mod + middle click resets the camera
- Decision: a Mod+middle press that never moves the pointer past `CLICK_SLOP` (4 output px) resets
  the camera of the output it started on — pan back to home, zoom back to 1 — on release. A press
  that moves further keeps panning exactly as before.
- Why: `reset-camera` needs to be quick to reach, and Mod+middle is the pan gesture, so the reset
  shares the button rather than taking a chord. `Mod+Alt+R` still does the same thing from the
  keyboard.
- Reversible: yes (drop the reset in `CameraPanGrab::button`)

## [2026-10-23] Camera follows the focused window (Mod+D)
- Decision: `toggle-window-follow` arms one follow target — the focused window. Every layout
  refresh re-centers the camera of the monitor whose view contains the window's center (the active
  monitor wins a tie, then the largest overlap). Moving the window onto another monitor hands the
  follow to that camera and leaves the previous camera's pan alone, which is the "other camera
  stays snapped to it" case.
- Decision: panning (`pan-camera-*`, the middle-drag, drag edge-panning), `reset-camera`, and the
  middle-click reset clear the target. Zoom keeps it: a snapped camera zooms about its view center
  instead of the cursor, so the window stays centered.
- Decision: a followed fullscreen or windowed-fullscreen window renders above the top layer and
  takes keyboard/pointer input before it, reusing niri's fullscreen ordering. Layer-shell bars are
  therefore covered while the screen is snapped and come back as soon as the snap is broken.
- Follow geometry uses the window's resting position (`position` + `tile_size`), not its animated
  render offset, and is skipped during the overview and while a free drag is in flight: both would
  otherwise fight the gesture.
- Verified live in a nested instance: snapshot centered, pan leaves the window off-center, second
  toggle re-centers; fullscreen on a snapped camera is full-bleed and stays put after a pan.
- Reversible: yes (c33da73)

## [2026-10-23] Mod+D holds the zoom; zoom is a snap-breaker
- Decision: a zoom action clears the follow target and then applies normally. While snapped the
  camera keeps its zoom; there is no special zoom path. `reset-camera-at-cursor` uses
  `center_on_ocean`, so the clicked ocean point lands in the middle of the screen (the old code
  set `pan = ocean_point`, which put it at the view origin).
- Why: user: "Mod+D locks the zoom until the window lock is broken by a zoom event or a pan event
  or a mod middleclick", and the middle-click reset should center the screen on the click.
- Reversible: yes (de2d73e)

## [2026-10-23] Screenshot UI freezes the ocean, not just the screen
- Decision: at open, render one `FrozenOcean` canvas — every free window at its ocean position
  over the backdrop — alongside the per-output frozen screen. The UI draws both through the live
  camera transform (`OceanView` = offset + zoom), so panning/zooming moves a frozen picture and
  reveals windows that were off-screen. The frozen screen stays pinned to the ocean rect it
  covered at open time, so the first frame is pixel-identical (wallpaper, bars, pointer).
- The selection and panel stay screen-fixed; capture re-renders the frozen base for the selection
  output at the current camera and crops, so the saved image matches the framing on screen.
- Bounds: 8192 px per side and 16 Mpx total; the canvas resolution drops for a large ocean. A
  failed canvas capture leaves the old screen-only freeze in place.
- Reversible: yes (85d67dc)

## [2026-10-24] Mod+middle resets only on exactly zero motion
- Decision: the middle-click camera reset fires only when the press is released without the
  pointer moving at all. Any nonzero delta (absolute or relative) marks the press as a drag and
  suppresses the reset; the 4 px slop is gone.
- Why: user: "Any movement at all should make it so the middle click doesn't do the snap zoom
  thing" — a slow pan starting with jitter was resetting the camera.
- Reversible: yes (bbe52ff)

## [2026-10-24] Mod+middle resets only on a press with no motion and no scroll
- Decision: the grab records any pointer motion or any axis event; the release resets the camera
  only when the press had neither. Wheel input during the hold is a zoom gesture, so the reset
  must not also fire.
- Why: user: scrolling while holding Mod+middle still reset zoom and recentred on the pointer.
- Reversible: yes (5a21370)

## [2026-10-24] Middle-click reset warps the pointer to the view center
- Decision: after `reset_camera_at_cursor` recenters the clicked ocean point, the pointer is
  moved to the center of that output. The warp happens after the grab is released: warping while
  the grab is active feeds the camera grab a motion event, which pans the camera straight back
  off the fresh center.
- Why: user wants the mouse to sit where the content it clicked now is.
- Reversible: yes

## [2026-10-27] Pointer warps from grabs are deferred; Mod+D resets zoom
- Decision: a pointer grab never touches the seat pointer. `CameraPanGrab` records the desired
  location in `State::pending_pointer_warp` and `State::refresh` applies it with `State::move_cursor`
  once the grab dispatch is off the stack. Calling `move_cursor` inside the grab's button handler
  re-entered the pointer while its state was held and froze the session (mouse icon redrawn once,
  then dead).
- Decision: `toggle_follow_window` resets the followed camera's zoom to 1 before centering, so
  Mod+D leaves the view at 1:1 like the middle-click reset does. Zoom still breaks the snap.
- Verified live: a nested instance received a real Mod+middle click (uinput, Alt as nested mod) and
  stayed responsive; before the change the same path froze.
- Reversible: yes (a059f55)

## [2026-10-28] Straight border edges anti-alias like the arcs
- Decision: `tethum_rounding_alpha`'s straight-edge branch uses the same centred transition as the
  corner arcs (`clamp(d / one_pixel + 0.5)`), instead of being opaque up to the boundary and
  fading only outside it.
- Why: the outward bias made flat edges half a pixel wider than the arcs, so the outer border edge
  stepped where an arc meets an edge — visible at any zoom as a 1 px notch, and it survived every
  geometry-side attempt because it is a coverage convention mismatch, not a rounding one.
- Measured on a live corner: outer AA rows now run 45/158/165/165/71 along the flat top edge and
  42/153 at the junction just before it; previously the junction jumped between 129 and 155 alpha.
- Reversible: yes (f8f1e5a)

## [2026-10-28] Mod+D selects the pointer's camera
- Decision: `toggle-window-follow` receives the output under the pointer from the input layer and
  stores it as `Layout.follow_output`. Refreshes keep centering the active window in that camera;
  they no longer infer or transfer the target from which cameras happen to contain the window.
- Why: monitors are cameras over one shared ocean and do not own windows. Pointer position is the
  only unambiguous camera target for a camera-specific action.
- Reversible: yes (1e41e93)

## [2026-10-28] Free-window resize anchors and snaps
- Decision: Mod+right-click resize selects the nearest window corner, keeps the opposite corner
  fixed, and snaps the active edge to nearby free-window edges within the existing
  `SNAP_DISTANCE`.
- Why: resizing follows the same direct-manipulation model as free-window placement; snapping the
  active edge avoids moving the fixed corner.
- Reversible: yes

## [2026-10-28] Camera magnification samples with sharp bilinear, not nearest
- Decision: window content sampled at camera zoom > 1 goes through a sharp-bilinear sampler
  (integer prescale of the *actual* magnification, then the hardware bilinear filter) instead of
  the renderer's nearest mag filter. Supersedes the 2026-10-07 "pixels are pixels" nearest rule.
  The prescale is `floor(dst_px / src_texels)` clamped to [2, ∞) while magnifying and 1 otherwise,
  so the interpolated band stays about one destination pixel wide at any zoom; below 2x it is
  forced to 2 rather than degrading to plain bilinear. At zoom <= 1 (and for every non-camera
  render: snapshots, thumbnails, screencasts) the shader is the identity and behaviour is unchanged.
- Implementation: `render_helpers/sharp_bilinear.rs` (`SharpBilinearRenderElement`, `prescale`);
  shaders `sharp_bilinear.frag` + `sharp_sample.frag`, with the same sampling helper compiled into
  `clipped_surface.frag` so rounded/clipped windows use it too. `LayoutElementRenderElement` gained
  a `SharpWayland` variant; `Tile::render_inner` wraps toplevel surfaces and popups when
  `RenderCtx::zoom > 1`. The output's upscale filter is now always Linear (the shader needs the
  interpolation); nearest no longer exists on the zoom path.
- Why: nearest at fractional zoom gives uneven texel sizes (pixel wobble); the user asked for the
  rsn8887/themaister sharp-bilinear look — hard pixel edges with ~1px softness — and described it
  as "supersample 2-3x then bilinear down".
- Reversible: yes (drop the wrapper and restore the Nearest branch in `Tethum::render`)

## [2026-11-14] A rule's inhibit-shortcuts false beats the app's own inhibitor
- Decision: in `State::is_inhibiting_shortcuts`, a focused window whose resolved
  `inhibit-shortcuts` is `Some(false)` ignores the protocol inhibitor it requested through
  `zwp_keyboard_shortcuts_inhibit_manager_v1`; only the user's compositor-side toggle
  (`inhibit_shortcuts_toggled`, driven by `toggle-keyboard-shortcuts-inhibit`) can hand it the
  keys. A `Some(true)` rule keeps its existing meaning and still wins if it comes later,
  because `ResolvedWindowRules::compute` applies rules in order.
- Why: Discord/Electron (`globalShortcut`), browsers and games request the protocol inhibitor and
  silently disabled every compositor bind while focused, including Mod+R. Kyle wants the
  compositor's mod key to always respond; his config opts every window out with one catch-all
  rule, while the nested-compositor `app-id ^tethum$` rule sets it back to true afterwards.
- The compositor-side toggle is cleared when the window regains focus (`8f0b524`): one Mod+Escape
  must not latch a window into taking every bind. The option docs already promised this reset;
  the code now matches. Rule=true windows keep the same reset through `rule_inhibit_disabled`.
- Reversible: yes (drop the early return in `is_inhibiting_shortcuts`)

## [2026-11-25] The Mod+D lock is per camera, and a locked fullscreen window hides the top layer
- Decision: the follow lock lives on the monitor (`Monitor.follow`), replacing the single
  `Layout.follow_target` / `follow_output` pair. Every monitor can hold a lock, several can
  follow one window, and a lock is released only by a camera gesture on that monitor (pan, zoom,
  reset, Mod+middle), by the toggle pressed on that monitor, or by the window closing. Supersedes
  the single-target parts of the 2026-10-23 and 2026-10-28 entries; zoom stays a lock-breaker.
- Why: user: the lock "shouldn't ever unlock from it until the user mouses over to that monitor
  and tries to pan, moving the window on another monitor should still keep the lock on the locked
  monitors". The one global slot was cleared by any pan, zoom or drag edge-pan on any monitor, and
  locking a second monitor took the lock from the first. That was also why the bar came back
  "inconsistently" over a locked fullscreen window.
- Decision: the toggle on a locked monitor always releases it, whatever has the keyboard focus by
  then; on an unlocked monitor it locks onto the focused window. Retargeting to the focused
  window would make the second press depend on focus, which moves while the lock is held.
- Decision: a drag never releases a lock, and a locked camera follows its window through every
  drag, including one on its own monitor. There the window stays centered and the ocean slides
  under it: the pointer's ocean position moves with the camera, so the window is placed from how
  far the pointer went on screen since it got onto that camera (`FreeWindowDrag.locked_anchor`),
  not from its ocean position. A camera locked onto some other window does not edge-pan.
- Why: user: "I always want the monitor to follow the window even if its mid drag". A first cut
  paused the dragging camera until the drop, to avoid the camera/pointer feedback loop.
- Decision: a camera locked onto a fullscreen (or windowed-fullscreen) window drops the top layer
  from its frame and from pointer hit-testing, instead of drawing it under the window layer.
  Drawn underneath, the bar stayed visible around the window during the fullscreen animation and
  wherever the window did not cover the output exactly. Maximize-to-edges does not count.
- Fullscreen/maximize places the window on a camera locked onto it (the active one first),
  falling back to the active camera; before, it used the one global lock's camera even for
  unrelated windows.
- Reversible: yes

## [2026-12-03] A locked camera centers its window in the working area
- Decision: `update_follow` places the locked window through `Monitor::follow_origin` instead of
  centering it in the view. Per axis: centered in the working area (the view minus exclusive
  layer zones) while it fits there; once bigger, it is pulled back inside the view, so it grows
  behind the bar rather than off the screen; at the view's size it covers the view exactly, and
  anything bigger is centered in the view. A window that hides the top layer (fullscreen,
  windowed-fullscreen) is centered in the whole view.
- Why: user: with the DMS bar, a locked window resized "from the middle of my screen instead of
  the middle of my screen realestate"; and "if the window becomes too big to display it should
  *then* start taking up space behind the bar instead of continueing to resize off the screen
  thus shifting the center back to the center of the screen at big sizes".
- The rule is continuous in the window's size, so a resize never makes the camera jump, and a
  maximized (view-sized) window needs no special case.
- Reversible: yes

## [2026-12-03] Dragging a fullscreen or maximized window keeps it that way
- Decision: `interactive_move_begin` no longer unfullscreens or unmaximizes a free window. Such a
  window is a view-sized window on the ocean and is carried as it is, with the same
  snap-to-other-windows as any drag and nothing more.
- `FreeSpace.fullscreen_restore` now remembers the position as an offset from where the window
  went fullscreen/maximized, so leaving that state after a move puts the window next to where it
  is, not back where it was before.
- Why: user asked to "move fullscreened windows around with them dropping out of fullscreen
  mode" (read as "without": dropping out on drag was the existing behavior), then "you can do
  the same for maximized windows". The intended flow: "place it where you want on the desktop
  have it use the normal snap to other windows functionality and then ctrl+d on whatever
  monitors you want".
- Rejected: also snapping a dragged fullscreen window to the cameras' view rectangles. Built
  first, then dropped on that feedback: the lock is what puts the window on a monitor.
- Reversible: yes

## [2026-12-03] A locked window is fitted inside the layout padding first
- Decision: `Monitor::follow_origin` fits the locked window into three nested areas instead of
  two: the padded working area (`Monitor::padded_working_area`), the working area, the view.
  Padding per side is niri's: `layout.gaps` plus that side's `layout.struts`, floored at 0. The
  window is centered in the padded area, grows into the padding once too big for it, then
  behind the bar, then is centered in the view (`fit_in_nested`, continuous in the size).
- This is the only use of `gaps`/`struts` on the free canvas: nothing else places or sizes a
  window by them, and maximize still fills the view.
- Why: user: "first tries to fit the window inside the padding rules, ofc taking into account
  the bar and *then* once it gets bigger then those bounds only tries to take into account the
  bar, then when it gets bigger then that it does the current switchover to center to screen".
- Reversible: yes

## [2026-12-03] Ties between windows, with physics
- Decision: new action `toggle-window-tie` (the user binds it to Mod+W). It starts a pick
  (`TieGrab`, `Tethum.tie_source`): a tether is drawn from the window under the pointer (the
  focused one if there is none) to the pointer, and a left click on another window ties the two,
  or unties them if they are tied. Escape, any other click, or the action again cancels.
- Why: user: "create ties between windows by pressing mod + w which will create an updating line
  tether ... upon clicking another window will tether the two windows together, windows should
  have physics and try to organize themselves (they should settle rather quickly) relative to
  their ties. Mod + w again and clicking a window that already is tied should just delete the
  tie". "From the middle of my mouse" read as the middle of the window under the mouse.
- Decision (what "organize themselves" means; no spec, my call): a tie is a spring that wants
  its two windows to be neighbors: beside or above/below each other, whichever they are closer
  to, `layout.gaps` apart, centers lined up (`ties::rest_offset`). Windows in one tied group
  never overlap and keep `gaps` between them, so two windows wanting the same spot end up next
  to each other. Windows outside the group are ignored, as everywhere on the free canvas.
- Decision: unit masses, damped springs (`STIFFNESS` 250, `DAMPING` 36: about critical), overlap
  removed by position correction after each step. A dragged, interactively resized, fullscreen
  or maximized window is pinned: it pushes and pulls and is not moved. Two free windows meet in
  the middle.
- Decision: the simulation runs in `Layout::advance_animations` and keeps frames coming through
  `are_animations_ongoing` only until everything has been still for 0.1 s; then it sleeps.
  `Layout::refresh_ties` (from `State::refresh`) wakes it when anything else moved or resized a
  tied window. Rejected: sleeping on low speed alone, which caught windows at the turning point
  of a swing and left them almost a pixel off.
- Decision: a dragged or resized window does not snap to the windows it is tied to. They follow
  it, so snapping to them held the dragged window back.
- Decision: tie lines are one shader element each (`render_helpers/line.rs`, `line.frag`), kept
  between frames in `Tethum.tie_lines` so a tie that did not move causes no damage. They draw
  under the windows (visible in the gaps), and over them, with the tether, while a tie is being
  picked. Color is the border's active color (the focus ring's if the border is off).
  Rejected: rows of solid-color dots, which need hundreds of elements for a long tie.
- Ties are runtime state only: not saved, not in IPC state.
- Reversible: yes

## [2026-12-03] Tied windows keep their own `tie-gap`, not the layout `gaps`
- Decision: new `layout { tie-gap N }` (default 16, `Layout.tie_gap`, also in `settings.nix` and
  the wiki) is the distance the tie physics keeps between tied windows. Supersedes "`layout.gaps`
  apart" in the entry above.
- Why: user, after first asking for ties to "follow the niri padding rules": "instead of that
  because that should probably stay reserved for affixing windows to the screen? ... we should
  have another rule for the padding/distance between the windows". `gaps` and `struts` stay what
  they are: where a window sits on the screen (the locked-window placement).
- It lives in `layout` next to `gaps` and can be overridden per output like the rest of that
  section, but ties are ocean-wide and only the global value is used.
- Reversible: yes

## [2026-12-03] Tie lines show through see-through windows and zoom with the ocean
- Decision: besides drawing under all windows, each tie line is drawn once more per window that
  has a background effect, clipped to that window and placed right behind its contents, in
  front of its blur (`FreeWindowRender::BehindContents` from `Monitor::render_free_windows`,
  `TieLines::behind_window`). A window without a background effect needs nothing: what is under
  it already shows through.
- Why: user: "see the ties in the parts of the transparent window". The blur behind a
  see-through window is an opaque picture of the wallpaper, so a line under the window was hidden.
- Decision: line width is `TIE_LINE_WIDTH * view_zoom`: constant on the ocean, like the windows.
- Why: user: "the ties have a constant size as we zoom in/out". Read as constant relative to the
  windows; before, the width was constant on screen, so zoomed out the lines looked huge.
- Reversible: yes

## [2026-12-03] Keyboard focus navigation centers the camera and breaks the lock
- Decision: spatial focus moves (`focus_spatial`, `focus_extreme`) and `center_window` put the
  newly focused window where a lock would hold it (`Monitor::follow_origin`: padded working
  area, then the bar, then the view), on the active monitor's camera, keeping its zoom. They
  release that camera's lock. Replaces `reveal_window`, which only panned enough to bring the
  window into view. A move that finds no window does nothing and keeps the lock.
- Why: user: "when navigating with mod + arrow keys when we switch windows it centers our screen
  on the window using the same centering rules as ctrl+d uses", "it should break a ctrl+d lock",
  "mod+arrow keys shouldn't reset zoom tho".
- `follow_origin` now takes the window's on-screen size (size times zoom) so the same rule holds
  at any zoom; a locked camera is always at zoom 1.
- Reversible: yes

## [2026-12-03] `center-focused-column` picks how keyboard focus moves the camera
- Decision: the niri setting, unused on the free canvas until now, selects the camera move
  after a keyboard focus change (`Layout::show_focused_window`): `"always"` centers (the lock's
  rule), `"never"` (the default) only brings the window into view with the least movement
  (`Monitor::reveal_origin`), `"on-overflow"` centers only a window that is not in view. All use
  the same three nested areas (padding, bar, view), keep the zoom and release the lock.
  `center-window` always centers.
- Why: user, after focus moves were made to always center: "Do also keep an option to just bring
  the window into view BUT also make it so it takes into account the padding AND the bar".
  Reusing the existing setting rather than adding one: its meaning is the same, and gaps/struts
  were reused the same way. The user's config sets `"always"`.
- Reversible: yes

## [2026-12-03] A dot in the middle of every tied window
- Decision: each tied window gets a solid dot (`TIE_DOT_DIAMETER` 18, six line widths, scaled by zoom) at its
  center, drawn over the ends of its tie lines everywhere the lines are drawn, and the window a
  tether starts from gets one while picking. A dot is a line of no length (`line.frag` rounds
  the ends), keyed in the cache with `TIE_DOT_KEY`.
- Why: user: "Put a lil circle at the middle of the window where the tether ends/meets with
  another tether ... so lines dont just end or sharply change direction".
- Reversible: yes

## [2026-12-03] The overview is opt-in: no hot corner, no default bind
- Decision: no screen corner is hot unless the config names it (niri makes top-left hot when
  none is named), `hot-corners.enable` in `settings.nix` defaults to false and renders
  `top-left` when enabled, and the default config no longer binds Mod+O to `toggle-overview`.
  The action and the overview code stay: touch and gesture paths still use them.
- Why: user: "we can remove the mod + o / move mouse to top left corner overview mode since it
  does nothing useful". Taking the overview out of the layout altogether is a larger change
  than the request needs; nothing reaches it by accident now.
- Reversible: yes

## [2026-12-03] `WindowLayoutsChanged` is sent at most every 50 ms
- Decision: `ipc_refresh_windows` holds back layout changes while the last
  `WindowLayoutsChanged` is under `LAYOUTS_EVENT_INTERVAL` old, and a timer sends where the
  windows ended up. Nothing is applied to the event-stream state while holding back, so the next
  event carries the whole difference.
- Why: user: "Every time I resize a window with a tether it says niri: config reloaded". Free
  windows report their position, so a moving window is an event per frame; with the tie physics
  moving several, the shell (DMS) fell behind, hit the 64-event buffer and was disconnected as
  too slow. On reconnecting it gets the initial state, which includes `ConfigLoaded`, and shows
  that as a toast. Not confirmed from tethum's log (its stderr goes to the tty); it follows from
  the code on both sides.
- Reversible: yes

## [2026-12-03] Maximize fills the working area; `toggle_maximized` works again
- Decision: `Layout::toggle_maximized` was an empty stub since the free-canvas cutover; it now
  toggles like `toggle_fullscreen`. A maximized free window fills the working area of its
  camera (the view minus exclusive layer zones) instead of the whole view, so it sits under the
  bar rather than behind it. Fullscreen is still the one that covers the bar.
- Why: user: "if mod + f is suppose to be maximize it appears to do nothing ... i'd like mod + f
  to be maximize and mod + shift + f to be fullscreen".
- Reversible: yes

## [2026-12-03] The pointer's monitor is the active one; hover focus does not raise
- Decision: crossing onto a monitor makes it the active one whether or not
  `focus-follows-mouse` is set, and `do_action` makes the pointer's monitor active before every
  action (covers crossings made during a grab). `activate_window_without_raising` no longer
  raises: focus-follows-mouse gives focus and leaves the stack alone.
- Why: user: "focus moves instantly to the window my mouse hovers over. Also ALL events should
  be tied and done on the monitor the mouse is currently on". Raising on hover would shuffle
  overlapping windows as the pointer passes.
- Reversible: yes

## [2026-12-03] Focus asked for from outside moves the camera like keyboard focus
- Decision: `Layout::activate_and_show_window` (activate + `show_focused_window`) is used by
  `State::focus_window` (IPC `focus-window`, `focus-window-previous`, the MRU switcher), the
  foreign-toplevel `activate` request (taskbars, launchers) and xdg-activation focus. The camera
  goes to the window by the `center-focused-column` rule, as Mod+arrows do, keeping the zoom and
  releasing the lock.
- Why: user: clicking an already open app in vicinae "focuses the window but it doesn't jump the
  monitors view to it, it should applying the same centering rules as when moving with mod +
  arrow keys". Clicks and focus-follows-mouse still use plain `activate_window`: the pointer is
  on the window already.
- Reversible: yes

## [2026-12-03] Ties are in IPC: `Request::Ties`
- Decision: `Request::Ties` → `Response::Ties(Vec<[u64; 2]>)`, each tie as its two window ids;
  `tethum msg ties` prints them. Read on the event loop (`insert_idle` + async `recv`, the
  `Layers` pattern, not the `recv_blocking` that deadlocked P10). Not in the event stream.
  Supersedes "not in IPC state" in the ties entry.
- Why: Hexum (the launcher, ../Hexum) lists the windows chained to the focused one. Pairs, not
  groups, so a client can walk the chain itself and see its shape.
- Reversible: yes

## [2026-12-03] Full rename europa -> Tethum
- Decision: same sweep as the niri -> europa rename: identifiers (`europa`/`Europa`/`EUROPA` ->
  `tethum`/`Tethum`/`TETHUM`), crates (`tethum-ipc`, `tethum-config`, ...), binary, IPC socket
  (`$TETHUM_SOCKET`, `tethum.<display>.<pid>.sock`; `NIRI_SOCKET` still exported), session and
  desktop files, config path (`~/.config/tethum`), flake outputs (`programs.tethum`,
  `nixosModules.tethum`, ...), snapshots. The checkout moved to `TidePool/Tethum`. Earlier log
  entries were swept too, so they read "tethum" for what was then europa.
- Why: user: "feel free to rename it to tethum too (including the folders)", "Capital T".
- Reversible: yes (git revert)

## [2026-12-03] An app activating itself does not move the camera
- Decision: xdg-activation requests go back to plain `activate_window`; only IPC `focus-window`
  (and `focus-window-previous`, the MRU switcher) and foreign-toplevel `activate` move the camera.
  Amends "Focus asked for from outside moves the camera like keyboard focus".
- Why: user: "When opening an app it shouldn't jump/center the view to it". A launched app
  activates its new window with the launcher's token; that went through xdg-activation and
  recentered the camera on every launch. Launchers jump to running windows over IPC instead.
- Reversible: yes

## [2026-12-03] IPC windows carry `parent_id`
- Decision: `tethum_ipc::Window.parent_id` is the id of the window set as its parent
  (`xdg_toplevel.set_parent`), `None` for a main window; `#[serde(default)]` so older payloads
  still parse. A parent change sends `WindowOpenedOrChanged`. `tethum msg windows` prints it.
- Why: Hexum shows an app's windows as a tree, dialogs under the window that owns them (user:
  "a tree dropdown of all the windows with their titles and any subwindows under those").
- Reversible: yes

## [2026-12-04] Windows remember what opened them: IPC `opener_id`
- Decision: a toplevel mapped without a parent gets an opener (`Mapped::opener`, IPC
  `Window.opener_id`): the window its xdg-activation token was made for, or, with no token, its
  own client's focused window, if that one has been mapped for over a second. A token without
  a surface (a launcher's spawn) means no opener.
- Why: user: LibreWolf's Library window "should show up *under* the librewolf instance that
  spawned the history window if possible". LibreWolf sets no `xdg_toplevel` parent, so
  `parent_id` alone could not say it. The one-second rule stops an app that maps several windows
  at start from chaining them to each other (seen with a test app).
- The opener is a guess and kept apart from `parent_id`; clients decide how far to trust it
  (Hexum nests by parent, then opener, and drops a link that would loop).
- Reversible: yes

## [2026-12-04] Tether templates: saved tethers spawned together
- Decision: templates are JSON (`tethum_ipc::TetherTemplate`: windows with command, app_id, size,
  offset from the tether's center; ties as index pairs) under `$XDG_CONFIG_HOME/tethum/tethers`,
  named by relative path without `.json`. IPC `TetherTemplates`/`LoadTether`/`ExportTether`,
  `tethum msg tethers|load-tether|export-tether`, KDL `tether-at-startup`, Nix
  `settings.tether-at-startup`. Hexum gets a Templates page and a Ctrl+S save card.
- Matching: each app is spawned with `TETHUM_TETHER=<load>:<slot>`; on map the window's client
  process environment (`/proc/<pid>/environ`) names its slot. Fallback by app_id for 60 s, for
  single-instance apps and X11 apps (the client pid there is xwayland-satellite). Claimed windows
  are centered on anchor + offset with the template size, then tied to already-claimed partners.
- Export command: the slot command a window was spawned with (`Mapped::tether_command`), else
  `/proc/<pid>/cmdline` with Nix store programs reduced to their bare name (and `.x-wrapped` to
  `x`), else the app_id.
- Why: the environment survives forks and `sh -c`, which pids and activation tokens do not
  reliably; app_id covers the rest. Index ties keep the file small and order-independent.
- Reversible: yes

## [2026-12-04] Tether commands fall back to desktop entries
- Decision: export takes a window's command from its desktop entry (`<app_id>.desktop`, else
  `StartupWMClass == app_id`, `Exec` with field codes dropped) when the process gives none; load
  resolves a program missing from `$PATH` the same way (`src/tethers/desktop.rs`).
- Why: an X11 app's client is xwayland-satellite, so FilmCraft was saved as its app id
  (`ai.storyteller.filmcraft`), which is not a program: the template spawned nothing for it.
  Resolving on load repairs templates saved before the fix.
- Hexum edits template files itself (rename/move, commands, delete) as JSON values, keeping
  fields it does not know; Tethum only lists, loads and exports.
- Reversible: yes
