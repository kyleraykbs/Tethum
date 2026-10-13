# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): monitors are cameras on one shared ocean, one island by default; islands are shared
ocean objects; drag-out makes an island, floating makes a free window; snap-don't-block; spatial focus;
nearest-neighbour sampling for zoom.

### P1-P6. DONE (6d6e1c1, 575edc8, 4ed884d, 0a6cae4, f847f32, fff048b)
### P7 — Shared islands, cameras on one space. DONE (uncommitted, see WIP commit)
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
- [ ] `open-floating` rules open free ocean windows at their rule position/size
- [ ] `toggle-window-floating` becomes the free toggle
- [ ] Delete the per-island floating layer (`layout/floating.rs` + workspace integration); port presets,
      min/max sizing and rule-driven sizes into `FreeSpace`
- [ ] Rewrite `tests/floating.rs` (and the red fullscreen/window-opening tests) against free windows
      Status: 185 pass / 27 fail. Groups, in the order to take them:
      1. Bounds-only fullscreen/maximize snapshots: DONE (9c59c80). The *later* snapshots in those
         same tests still differ: expected `[Activated]` (still free), we end in the island's strip
         (`[Activated, Fullscreen]`, scrolling bounds) - the unfullscreen/float sequence needs a look.
      2. State semantics (3): `floating_doesnt_store_{fullscreen,maximized}_size` expect niri's
         0x0 "client picks" and we send e.g. `936 x 1048` - `FreeSpace::set_window_maximized` falls back
         to `request_tile_size(view_size)` when it has no remembered size, which *forces* a size the
         client never asked for. The decision ("keep its current size") means falling back to the
         client's own size (niri's 0x0 configure) instead.
         `unmaximize_to_same_size_same_bounds_floating` keeps `Maximized` after unmaximize - likely a
         real bug in the free unmaximize path (state not cleared).
      3. Rule min/max (1): `floating_respects_non_fixed_min_max_rule` - the open-floating/rule sizing
         path ignores the rule's min/max (got 300x1048, want 200x100).
      4. "No configure" cluster (7): `resize_in_steps`, `resize_to_different_size`,
         `resize_to_different_then_same`, `state_change_doesnt_break_use_window_size`,
         `moving_across_workspaces_doesnt_cancel_resize`,
         `interactive_move_restores_floating_size_when_set_to_floating`, `unfocus_preserves_current_size`.
         Traced: these drop activation (`europa_focus_output(2)`) to bypass niri's size-only throttling
         (`ConfigureIntent::Throttled` in `window/mapped.rs::configure_intent`). A free window stays
         active as long as the *active camera* shows it, so the state change never happens and nothing is
         sent. In the test fixture the outputs have no islands yet, so every camera has the same default
         home and *all* cameras see the same region - the free window is therefore active from every
         output, which is why focusing another output does nothing. Rewrite these tests to drop
         activation the free-window way (focus a second free window, or an island window, so
         `free_space.active_window_id` clears), or bypass throttling by acking the previous configure /
         `disable-resize-throttling`.
      5. Free windows' windowed fullscreen (2) - not wired.
      6. `window_opening::target_output_and_workspaces` - workspace->output targeting; update or delete.
- [ ] Fix the 10 red compositor tests listed in DECISIONS (they encode the pre-shared-island model)

### P11 — Screencasts are cameras (spec in DECISIONS.md)
- [ ] A camera per active cast (home + pan + zoom), created for every cast
- [ ] Box titled "screencast N" anchored to that camera, with a draggable title bar that pans it
- [ ] Live captured content in the box; clicks go through to what it shows
- [ ] Standalone action to create a cast-camera without a client

### P10 — The rest of the deferred list
- [ ] Window buffers follow the active camera's scale; other cameras sample nearest
- [ ] Camera IPC: pan/zoom/home in `msg outputs` plus a `msg camera` command
- [ ] Resize windows wherever they are drawn (foreign/free through any camera)
- [ ] Free-window close animation

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
- [ ] `parse-binds.nix` skips `screenshot`/`screenshot-screen`/`screenshot-window`, so those
      actions are missing from `config.lib.europa.actions` and Nix configs must write them as raw
      leaves (`action.screenshot = [];`). Regenerating `memo-binds.nix` (from binds.rs) does not
      change this - the filter is in the generator. Hit while wiring the system flake.
- [ ] `memo-binds.nix` is only regenerated by hand; the Nix actions list silently goes stale when
      actions are added (new-island, move-island-*, toggle-window-free, zoom-camera, pan-camera-*,
      reset-camera were all missing until regenerated).
