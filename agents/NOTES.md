# Notes

## P9 / P10 work in progress (2026-10-08)
- P9 (floating means free) behavior routing is **stashed**: `git stash list` -> stash@{0}
  "P9 WIP: floating -> free routing ...". It contains: `open-floating` windows opening as free
  ocean windows at their rule position/size; `toggle-window-floating` and
  `set/move/switch-focus-between-floating-and-tiling` routed to free; and the ported
  rule sizing/placement/preset API in `FreeSpace` (`free_window_size`, `free_toplevel_bounds`,
  `new_window_position`, `set_window_width/height`, `configure_new_window`, plus a `transform`
  field and `smithay::output::Scale` instead of `f64`).
  Why stashed: with the routing in, the suite goes 10 -> 30 failures because niri's floating-layer
  tests (layout + compositor) assert the old model. P9 must land *with* its test migration:
  delete `layout/floating.rs` + the workspace/monitor floating plumbing (~80 references in
  workspace.rs alone: field, FloatingActive, render element variant, add_tile branches,
  window_under/resize_edges_under/tiles_with_render_positions/refresh/update_config/...), then
  rewrite `src/tests/floating.rs` and the 3 fullscreen/window-opening tests against free windows.
- P10 camera IPC was attempted and **reverted**: adding `Camera` to `europa_ipc::Output` plus
  `Request::Camera`/`Request::SetCamera`, a `msg camera` / `msg set-camera` CLI and handlers using
  the `insert_idle` + `rx.recv_blocking()` pattern **deadlocked the nested instance's IPC loop**
  (every later request hung, `msg outputs` included; killing the client did not unblock the
  server). Debug starting points: whether the IPC request handling runs on the event loop thread
  or a worker thread for these requests, and whether the idle callback ever ran (it should send on
  the channel; a dropped sender would return early, not hang). Everything else from that attempt
  (the `Output.camera` field, `refresh_ipc_outputs` filling it) looked fine but was reverted with it.
