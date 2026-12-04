# TODO

## 0. Ocean-first free canvas (2026-10-18). DONE (uncommitted, on top of ca559df)
- Islands/workspaces/columns/strips/view orders deleted; `Ocean { free }` only; monitors are
  cameras; every window opens free anchored to the target camera's view
- Layout unit tests rewritten free-only (10 pass); compositor suite 102 pass; snapshots re-blessed
- Throttle settled-check via committed geometry (lock-safe); toggle keeps clamped size, skips when
  settled; unfullscreen/unmaximize without remembered size asks 0 × 0
- Left: delete strip modules once protocols/a11y/screenshots stop using `Workspace`;
  island/workspace/column/floating actions still in binds/IPC surface as no-ops/stubs;
  `target_output` matrix replaced by 6 free snapshots; screencast cameras (P11) untouched

- [x] Islands are shared ocean objects with their own origins; per-monitor columns/stacks and the
      foreign-placement machinery removed
- [x] One island by default, shared by every monitor's view order; `new-island`; islands join all orders
- [x] Camera home interpolates over island origins; switches still animate; switch resets pan, keeps zoom
- [x] Render/hit-test every island in view through every camera; insert position from the pointer
- [x] Monitor add/remove no longer creates or redistributes islands
- [x] Drag a whole island: Mod + pointer on its background, `move-island-*` actions, edge snapping
- [x] First-claim island sizing; islands refreshed once with the strongest camera claim
### P8 — Drag-out makes an island. DONE
- [x] Dropping a dragged window on open ocean creates an island there containing it
- [x] Dropping on an existing island still inserts into it

### P9 — Floating means free. NEXT
- [x] `open-floating` rules open free ocean windows at their rule position/size
- [x] `toggle-window-floating` becomes the free toggle
- [ ] Delete the per-island floating layer (`layout/floating.rs` + workspace integration); port presets,
      min/max sizing and rule-driven sizes into `FreeSpace`
- [ ] Rewrite `tests/floating.rs` (and the red fullscreen/window-opening tests) against free windows
      Status: 209 pass / 1 fail (186/27 when this pass started). Everything in this section is
      done except the last item below; the fixes are: free windows keep their own size (size sync
      in `FreeSpace::refresh` + niri's floating-size rule ported into `toggle_window_free`),
      maximize remembers the window's size, the rule min/max is applied when freeing, dragging a
      fullscreen/maximized free window unfullscreens it, a free drag leaves the size alone, a
      dropped free window joins the island under the pointer, islands are pruned globally after a
      shared island is cleaned up, windowed-fullscreen toggling is idempotent under shared islands
      (it used to flip twice and cancel itself), and the activation/throttling workarounds pan the
      camera (`unfocus_free_window`/`refocus_free_window`).
      Left (one, and it needs a decision):
      - `window_opening::target_output_and_workspaces`: a window whose rule says
        `open-on-output "headless-2"` still lands on headless-1. The test's `final monitor` field
        is the first monitor in `Layout::workspaces()` that lists the island holding the window,
        which is iteration order once islands are shared - so the field needs an ownership model
        before it can be re-pinned. `Workspace::find_preferred_output` (returns the output index
        matching the workspace's `original_outputs`) is the helper that expresses "the island
        belongs to the output it was configured for", and it has been dead since the P7 rewrite.
        Options: wire it back into targeting; open on the monitor whose camera is active at map
        time; or keep per-monitor island stacks for targeting while rendering shared islands.
        Do not bless the snapshots until that is chosen; `INSTA_UPDATE=always` on this test
        rewrites 124 of them.
      - Related wart, worth a pass of its own: `with_windows`/`with_windows_mut`/`windows()` walk
        islands once per monitor that views them, so any mutation inside those walks is applied
        once per viewer. Only windowed fullscreen was fixed (by resolving the value up front);
        the walks should skip islands already visited.

### P11 — Screencasts are cameras (spec in DECISIONS.md)
- [ ] A camera per active cast (home + pan + zoom), created for every cast
- [ ] Box titled "screencast N" anchored to that camera, with a draggable title bar that pans it
- [ ] Live captured content in the box; clicks go through to what it shows
- [ ] Standalone action to create a cast-camera without a client

### P10 — The rest of the deferred list
- [ ] Window buffers follow the active camera's scale; other cameras sample nearest
- [ ] Camera IPC: pan/zoom/home in `msg outputs` plus a `msg camera` command
- [x] Resize windows wherever they are drawn (foreign/free through any camera)
- [x] Free-window close animation

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
- [ ] `parse-binds.nix` skips `screenshot`/`screenshot-screen`/`screenshot-window`, so those
      actions are missing from `config.lib.tethum.actions` and Nix configs must write them as raw
      leaves (`action.screenshot = [];`). Regenerating `memo-binds.nix` (from binds.rs) does not
      change this - the filter is in the generator. Hit while wiring the system flake.
- [ ] `memo-binds.nix` is only regenerated by hand; the Nix actions list silently goes stale when
      actions are added (new-island, move-island-*, toggle-window-free, zoom-camera, pan-camera-*,
      reset-camera were all missing until regenerated).

## Camera/ocean polish pass (2026-10-16)
- Camera pan/zoom state is now covered by render-geometry, inverse-transform, zoom-clamp,
  pointer-drag math, and independent multi-monitor camera tests.
- Mod+middle dragging keeps the press-time output coordinate system; free-drag edge panning
  updates the camera before converting the pointer to ocean coordinates, avoiding stale drop/snap
  positions.
- Queued redraws increment a transparent compositor-owned render element commit, so backend
  damage trackers cannot discard camera-only layout changes.
- The static visual app has no pointer injection or camera-control harness. Do not claim it
  validates pointer interaction; deterministic layout tests cover those paths instead.
- Monitor camera overlay boxes and screencast camera boxes remain a separate feature: they need
  a labeled texture/render layer, hit-testing/input forwarding, and capture composition rather
  than a cosmetic rectangle. Keep this open until implemented end-to-end.
