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
