# TODO

## 1. Ocean layout: islands + free windows
Spec (locked): snap-don't-block placement; drag-to-attach; new windows spawn into the
focused island; spatial-nearest focus; nearest-neighbor sampling for zoom.

### P1 — Ocean container + cameras. DONE (6d6e1c1)
### P2 — Pan. DONE (575edc8)
### P2b — Island columns + cross-camera visibility. DONE (4ed884d)
### P3 — Free windows + spawn + snap. DONE (0a6cae4)
### P5 — Spatial focus + cross-camera input. DONE (f847f32)
### P4 — Drag out/in, drop on the pointer, free resize, guides. DONE
- [x] Drag an island window out of its island and drop it on the ocean to free it
- [x] Drag edge-panning so open ocean is reachable with one monitor (pushing the view edge)
- [x] Drop-attach at the column under the pointer (centre as fallback)
- [x] Free windows resize from their edges; snap guides drawn while dragging
- [ ] Deferred: resize edges for foreign/free windows through another camera

### P6 — Camera zoom. DONE
- [x] `zoom-camera` composes with the overview zoom about the view centre; `reset-camera` clears it
- [x] One ocean↔output transform for islands, free windows, hits, hints, guides, drag panning
- [x] Nearest-neighbour sampling while zoomed (linear at zoom 1)
- [ ] Deferred: IPC layouts do not report zoom; overview keeps its own zoom semantics

### Later
- [ ] Scale-aware cross-monitor rendering (islands drawn through cameras with other scales)
- [ ] Free-window close animation; rule-driven free placement; columns from the global-space arrangement

## 2. Flake/nix
- [ ] install docs regen hooks once CLI work settles
