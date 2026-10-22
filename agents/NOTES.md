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

### P9 second pass (2026-10-08, later)
Restored the stash and went further: `set-window-width/height`, `set-column-width` and
`reset-window-height` now route to the focused free window; `Workspace::new_window_size` and
`configure_new_window` resolve *floating* sizes/bounds through `free_window_size` /
`free_toplevel_bounds` (against the workspace's view). That took the suite from 30 to **26**
failures (185 pass). The work is stashed again (`git stash list`).

Remaining causes, precisely:
1. **Free windows have no fullscreen/maximize.** niri implements both inside the workspace/tile
   container, which free windows are outside of. Needed: `Layout::set_window_fullscreen` /
   `set_window_maximized` route to `FreeSpace`, which remembers the pre-fullscreen position and
   size, sizes the window to the monitor's working area, and restores on exit (also fixes the
   `windowed_fullscreen*` and `*_unfullscreen_*` / `*_unmaximize_*` tests).
   Failing: tests::fullscreen::{windowed_fullscreen, windowed_fullscreen_chain},
   tests::floating::{unfullscreen_to_same_size_floating, unfullscreen_to_same_size_same_bounds_floating,
   unfullscreen_to_same_size_windowed_fullscreen_floating, unmaximize_to_same_size_floating,
   unmaximize_to_same_size_same_bounds_floating, unmaximize_to_same_size_windowed_fullscreen_floating,
   floating_doesnt_store_fullscreen_size, floating_doesnt_store_maximized_size,
   interactive_move_unfullscreen_to_floating_restores_size,
   interactive_move_unmaximize_to_floating_restores_size},
   layout::tests::{restore_to_floating_persists_across_fullscreen_maximize,
   unmaximize_during_fullscreen_does_not_float,
   fullscreen::interactive_move_restore_to_floating_animates_view_offset}.
2. **Remembered floating size.** niri restores `tile.floating_window_size` when a window floats
   again; the user explicitly chose "keep its current size" on detach, so these tests assert
   behaviour we intentionally changed -> update or delete them (do NOT re-pin):
   tests::floating::{restore_floating_size, interactive_move_restores_floating_size_when_set_to_floating}.
3. **Resize bookkeeping while free.** tests::floating::{resize_in_steps, resize_to_different_size,
   resize_to_different_then_same, resize_during_interactive_move_propagates_to_floating,
   moving_across_workspaces_doesnt_cancel_resize, state_change_doesnt_break_use_window_size,
   floating_respects_non_fixed_min_max_rule} - check each: some may need `FreeSpace` to honour
   `floating_preset_width_idx`/presets, others are stale.
4. **Activation semantics.** tests::floating::unfocus_preserves_current_size expects a configure
   when another *output* takes focus. With shared islands both cameras look at the same space, so
   the window stays visible and activated; make the free space's `is_focused` mean "the focused
   monitor's view contains the window" and update the test's expectation.
5. **Free-window close animation: DONE** (closing windows live in `FreeSpace`, rendered at their ocean
   position through every camera; verified live: closing a free window fades it out over its rect).

6. **Delete the floating layer** (still present, now unreachable): `layout/floating.rs` +
   workspace.rs (195 refs) + monitor.rs (11) + mod.rs. Mechanical but wide; do it in one pass with
   the compiler driving, after the behavioural tests above are green.
7. `tests::window_opening::target_output_and_workspaces` is the pre-existing model change
   (workspace->output targeting); decide its replacement (named islands + `open-on-output` as a
   camera-home anchor).

### P9 third pass (2026-10-08, later still)
Free windows now have fullscreen and maximize: `Layout::set_fullscreen`/`set_window_maximized`
(and `toggle_fullscreen`) route free windows to `FreeSpace::set_window_fullscreen` /
`set_window_maximized`, which remember the tile's size and ocean position, cover the active
camera's view (its home), and restore on exit. Suite: 183 passed / 28 failed.

Remaining diffs observed for this group (start here next pass):
- `unfullscreen_to_same_size_floating`: the *bounds* we send for a fullscreen free window are the
  full view (1920x1080) but niri's floating fullscreen expects the working area minus the border
  (1888x1048). The size is already right; find where the toplevel bounds are set on the fullscreen
  path (`Tile::request_fullscreen` -> `Mapped::request_size`) and make the free path match.
- `unfullscreen_to_floating_doesnt_send_extra_configure` / `unmaximize_to_floating_doesnt_send_extra_configure`:
  extra configure semantics on the restore path (we now restore the remembered tile size; re-check
  against the test's expectation of the pre-fullscreen floating size).
- `floating_doesnt_store_fullscreen_size` / `floating_doesnt_store_maximized_size`: assert that going
  fullscreen does not overwrite the remembered floating size - check whether our
  `fullscreen_restore` bookkeeping matches that intent or the tests need updating.

### P9 fourth pass (2026-10-08, latest)
- Free windows' activation now follows the camera that shows them: `Layout::refresh` passes
  `is_focused` = "the active monitor's ocean view intersects the window" and uses it as the
  activation flag too, since `deactivate-unfocused-windows` has nothing to refine for windows that
  belong to no monitor. `unfocus_preserves_current_size` was updated to move the camera off the
  island (switching islands, with animations completed) instead of focusing another output - with
  shared islands, another output sees the same space.
- `FreeSpace::set_window_width/height` keep the other axis at the window's *current* size
  (`expected_size().unwrap_or_else(|| size())`) instead of defaulting to 0.
- **Bounds convention decision**: for a fullscreen free window the *size* is the view (1920x1080,
  matching niri) but the *bounds* we send are also the view, whereas niri's snapshots expect
  1888x1048 = view - 2*16. That 1888 is an artifact of niri fullscreening *floating* windows by
  first converting them to the scrolling layout (whose bounds subtract the gaps); bounds < size is
  also inconsistent. So our convention (bounds = view - border, i.e. >= size) is the sane one and
  those snapshots should be updated rather than the code changed. Same reasoning applies to the
  `*_same_size_same_bounds_*` / `*_windowed_fullscreen_*` variants.

## Free-canvas cutover (2026-10-18)
- Deadlock lesson: `Mapped::configure_intent` runs inside `with_toplevel_role_and_current`
  (surface-state lock held). Calling `self.window.geometry()` in there re-locks the same
  surface state via `with_states` and deadlocks (futex, ~0 CPU). Hoist geometry reads out.
- Throttle lesson: acked-configure-size vs sent-size goes stale permanently on 0x0 opens
  (client picks size, ack names 0x0). Settle also on committed-geometry == sent-size.
- Test-hang signature: `roundtrip` spinning with ~0 CPU + futex = server-side deadlock, not
  a configure storm (storm would burn CPU + fill sockets; strace shows it).
- `recent_configures()` drains by cursor on call; an unconsumed iterator still advances it.
- Snapshot blessing: INSTA_UPDATE=always on the test binary, then `git diff` the .snap files.
  1215 target_output snapshots deleted with the test rewrite, not re-blessed.
- Stash discipline: `git stash push --include-untracked` grabs debug edits too; the
  `.pending-snap` files insta leaves behind break `stash pop` — delete them first.

## Free-window cutover leftovers that can panic (2026-10-19)
- `Layout::popup_target_rect` used `workspaces().find_map(..).unwrap()`; free windows belong to
  no workspace, so opening any client menu (KeePassXC dropdowns) panicked the whole compositor.
  Grep for `.unwrap()` next to the strips when touching window geometry.

## Ocean transforms: keep one convention (2026-10-18)
- Single source of truth: `Monitor::ocean_to_output` (zoom about the view center;
  `view_zoom()` = overview zoom * camera zoom) and its inverse `output_to_ocean` (undo the
  camera zoom about the center, then divide by the *overview* zoom only).
- Render elements are built by rescaling about the origin, so every element must be relocated by
  `official_pos - origin_scaled_pos`; getting this wrong only shows up while zoomed (clicks land
  past the window, bounding boxes sit in the wrong place).

## Pointer grabs must forward to the inner handle (2026-10-18)
- A `PointerGrab` that does not call `handle.motion(data, None, event)` leaves the seat's pointer
  location frozen at the press point: the cursor stops following the mouse and
  `on_pointer_motion`'s `current_location() + delta` yields garbage deltas (the camera only
  jumped on the last delta). `None` focus keeps motion off clients. See the camera grab fix.

## Nested-session gotchas (2026-10-18)
- **The winit backend defaults the mod key to Alt.** niri's `Backend::mod_key` returns
  `input.mod-key-nested` if set, else `Alt` when `input.mod-key` is not Alt, else `Super`; a TTY
  session uses `input.mod-key` (Super by default). So inside a nested europa "Mod" is Alt, while
  the host niri session's Mod is Super. Nested test: press **Alt+Return** to spawn a terminal
  inside europa, Alt+arrows to move focus, **Alt+middle to pan the camera**.
- **A host niri owns Super + mouse before clients see it**: hardcoded Mod+MMB (workspace-view
  pan), Mod+LMB (move window), Mod+RMB (resize). Super+mouse can therefore never reach a nested
  europa; use Alt (see above) or test on a TTY.
- **Free windows have no output**, so any `if let Some(output) = output { queue_redraw(...) }`
  in the handlers silently skips them; use `Europa::queue_redraw_for_window` /
  `State::queue_redraw_for_popup`. Symptom: a client commits (typing, progress) but the screen
  only updates when the camera moves.

## Portal ScreenCast: front-end caches AvailableSourceTypes=0 at session start (2026-10-19)
- Symptom: OBS offers no "Screen Capture (PipeWire)" source; Discord still shows the picker.
- Cause: `org.freedesktop.portal.Desktop` reported `AvailableSourceTypes=0` and
  `AvailableCursorModes=0` while the actual ScreenCast backend
  (`org.freedesktop.impl.portal.desktop.gnome`, the real xdg-desktop-portal-gnome 50 in this
  session) reports 7/7. The front-end queried the backend before it was ready and cached zero.
- Immediate fix: `systemctl --user restart xdg-desktop-portal.service` — properties become 7/7 and
  OBS shows the PipeWire source again.
- Durable fix belongs in the session setup (portal after the impl backends, or a restart at
  session start). Also note: the *real* gnome portal currently owns the ScreenCast backend, so
  the fork's own portal backend (`xdp-gnome-screencast`) is not in use — it must be made the
  active backend (portals.conf + dropping xdg-desktop-portal-gnome) for the fork's own picker
  and the cast Box tab to exist at all.

## PipeWire cast sizes: never change them mid-stream (2026-10-19)
- `Cast::ensure_size` asks the consumer for a new size via `stream.update_params`, moving the state
  to `ResizePending`. `param_changed` then accepts a proposed format **only** if its size equals
  the pending request; anything else logs `wrong size, waiting` and returns — the cast stays in
  `ResizePending` and skips rendering (`stream size still hasn't changed, skipping frame`).
- So a consumer that keeps its own size (Discord/OBS negotiate their own) pins the stream: its
  video element follows the newly *announced* size while the last painted frame is still the old
  size — the picture sits in a corner of a bigger, otherwise black canvas. Symptom looked like
  "two separate sizes: the canvas resizes, the content doesn't".
- Box casts therefore use one fixed `CAST_RESOLUTION` (1280x720), requested at start and every
  frame, and fit the box's capture rect into it. Do not reintroduce per-frame size changes.
- Cheap live probe: `pw-dump |` the europa node's negotiated format size, and `europa msg casts`
  (it does *not* print the box rect or stream size, only session/stream/target/node).

## Box casts never rendered: cursor metadata ate the frame (2026-10-19, fixed)
- `render_box_casts` passed `CursorData::compute(&elements, elements.len(), ..)` — i.e. *every*
  element counted as a pointer element. In `dequeue_buffer_and_render`, `CursorMode::Metadata`
  (what OBS/gnome-portal consumers ask for) does `elements = &elements[cursor_data.elem_count..]`
  → an empty slice → the damage tracker had nothing to draw, so the frame stayed blank and only
  the *cursor* bitmap went out. Symptoms: stream mostly black with a small picture at the
  top-left that ignores the box size, `GL_INVALID_FRAMEBUFFER_OPERATION in glBlitFramebuffer` +
  `error rendering cursor: ... capture_framebuffer() ... blitting between framebuffers`.
- Fix: box casts pass `None` (no cursor elements at all — the pointer is screen chrome, not ocean
  content); `dequeue_buffer_and_render` takes `Option<&CursorData>` and emits
  `add_invisible_cursor()` in Metadata mode when it is `None`.
- Rule: `elem_count` must be the index of the first *non-pointer* element. Never pass
  `elements.len()` unless every element really is a cursor element.
- Debug the live session cheaply: `journalctl --user -b | grep -E "record_monitor|param_changed|error rendering cursor"`.
  Debug logging is on in the session; that log is how this was found.

## Cast band vs the pinned background (2026-10-19)
- The box's background pin (the monitor's background layers + backdrop colour) is scaled to *cover*
  the fitted content, which overflows on the short axis — and that overflow painted over the band,
  so bands looked like wallpaper however `casts { band-color }` was set.
- Fix: the pinned background elements are wrapped in a `CropRenderElement` bound to the fitted
  content rect in frame pixels (`content_bounds`), so the band stays the flat band colour pushed
  last. `CastRenderElement` gained `CroppedPinnedOutput`; the now-unused `PinnedOutput` is gone.

## The screencast picker backend (2026-10-19)
- `europa-portal-picker` is a new crate: one binary with two roles — `--dialog` (GTK4/adw picker,
  `PickRequest` JSON on stdin, `Selection` JSON on stdout) and `--backend` (the
  `org.freedesktop.impl.portal.ScreenCast` impl that `xdg-desktop-portal` calls). The backend
  spawns the dialog on `Start` (like GNOME's portal does), so the GTK app stays out of the portal
  process. `--choose '<selection json>'` skips the dialog (scripts, tests, headless casts).
- Box is the *virtual* portal source type (bit 4) and maps to europa's new
  `org.gnome.Mutter.ScreenCast.Session.RecordVirtual`, whose `size (ii)` and `frame-rate (u)`
  properties are europa extensions: unset means `CAST_RESOLUTION` and the active monitor's refresh.
  europa clamps whatever arrives (`clamp_cast_resolution`: 16..16384, even sides). Box is offered
  for every request, Window/Display follow the client's `types` mask.
- Files: `resources/europa.portal` (DBusName `org.freedesktop.impl.portal.desktop.europa`),
  `resources/org.freedesktop.impl.portal.desktop.europa.service` (Exec rewritten to the store path
  by the flake), `resources/europa-portals.conf` (ScreenCast → europa). The flake builds the
  workspace (`cargoBuildFlags = [ "--workspace" ]`) and installs the picker binary.
- Verification, cheap and self-contained: `dbus-run-session -- <wrapper>` that starts a *nested*
  europa with a throwaway config containing `debug { dbus-interfaces-in-non-session-instances }`
  (nested instances do not serve the D-Bus interfaces otherwise) plus `--backend --choose ...`,
  then drive CreateSession/SelectSources/Start from a script. Subscribe to the *predicted* request
  path before each call: the impl answers inside the method, so subscribing afterwards misses it.
  Check `msg casts` (Target: virtual (box)) and `pw-dump <node>` (EnumFormat = the requested size).
- The dialog itself: run it on the live session and `msg action screenshot-window` (the *focused*
  window), then read the PNG. Do not let a second instance request `org.gnome.Mutter.ScreenCast`
  on the *live* bus — the name is requested with ReplaceExisting, so a nested instance started
  outside `dbus-run-session` steals it (the live instance reclaims it via its name monitor, but do
  not rely on that).

## Portal impl API is the (handle, session_handle, app_id, ...) -> (response, results) shape (2026-10-19)
- Signature I first implemented (CreateSession/SelectSources/Start -> request object + a separate
  Response signal) is the *old* impl API. xdg-desktop-portal 1.20's
  `share/dbus-1/interfaces/org.freedesktop.impl.portal.ScreenCast.xml` (installed next to the
  frontend — read that file, not the docs on the web) says:
  `CreateSession(o handle, o session_handle, s app_id, a{sv} options) -> (u response, a{sv} results)`,
  same for `SelectSources`, and `Start(o handle, o session_handle, s app_id, s parent_window, a{sv} options)`.
  The *frontend* invents `handle` and `session_handle`; the impl must serve
  `org.freedesktop.impl.portal.Session` at that session path. No impl-side Request objects.
- The frontend sets an unlimited timeout for backend calls, so answering inline (after the dialog)
  is correct — that is how GNOME's portal shows its picker too.
- Symptom of getting it wrong: `A backend call failed: Signature mismatch: got (oosa{sv}),
  expected a{sv}` in the xdg-desktop-portal journal, and the client reports "denied or cancelled".
- Frontend request paths: sender with `:` stripped and dots to underscores (`1_123834/token`);
  the impl no longer needs to predict them.

## Box frame-rate units (2026-10-20)
- The Box picker emits human Hz (`60`), but europa's PipeWire/output refresh convention is
  milli-Hz (`60_000`); `make_video_params` writes the refresh directly as the fraction numerator.
- Before `frame_rate_to_pipewire`, a Box cast negotiated `60/1000 = 0.06 FPS`, so OBS got roughly one
  frame every 16–20 seconds. Convert at the `StreamTargetId::Virtual` boundary; monitor/window
  paths already receive the compositor's milli-Hz mode refresh unchanged.
- Regression test: `screencasting::tests::picker_frame_rate_converts_to_pipewire_units`.

## Native Display/Window versus Box casts (2026-10-20)
- Picker `Window` → `CastTarget::Window`: native `render_windows_for_screen_cast`, native bbox size.
- Picker `Display` → `CastTarget::Output`: native `render_for_screen_cast`, native output mode size.
- Picker `Box` → `CastTarget::Virtual`: only this path seeds an ocean CastBox and uses the chosen
  resolution/frame rate. `seed_cast_box` deliberately returns no box for Output/Window.

## Native casts after retargeting (2026-10-20)
- A cast can change target through the dynamic target path. When `Output`/`Window` replaced a
  previous `Virtual` target, the old `CastBox` stayed in `Ocean`, so `render_for_screen_cast` skipped
  the cast and the stream remained pinned to the old ocean viewport.
- `seed_cast_box` now removes any existing box for `Output`/`Window`; only `Virtual` creates one.
  This keeps Display/Window captures on the native paths and makes a retargeted monitor follow its
  monitor camera again.

## Zoomed text selection drift (2026-10-20)
- Client click selection uses Smithay's `ClickGrab`, which intentionally keeps the clicked surface
  grabbed while motion focus changes. Under the ocean camera, window focus origins are
  cursor-dependent (`Monitor::pointer_focus_location`) because the client receives unscaled local
  coordinates. Keeping the press-time origin makes a drag selection drift progressively farther
  from the mouse at non-1x zoom.
- `ClickGrab::motion` now refreshes its stored focus origin only when hit-testing still reports the
  same surface; it keeps the original focus during transient no-focus/camera-scroll states. Layer
  surfaces and different surfaces do not get substituted.

## Zoomed text selection surface-tree fix (2026-10-20)
- The first ClickGrab fix only refreshed focus when the exact WlSurface matched. During text drags,
  hit-testing can move between a toplevel and its subsurfaces, so the exact-surface check fell back
  to the press-time origin and drift remained.
- ClickGrab now accepts a refreshed origin when the current and original pointer surfaces share the
  same root surface, while retaining the original focus for a different window/tree or no focus.

## Active monitor follows pointer crossing (2026-10-20)
- `Layout::active_output()` was only updated by keyboard/window focus operations and optional
  focus-follows-mouse. Pointer motion itself never changed the active camera, so launcher clients
  using active output (notably Vicinae) opened on the last keyboard-focused monitor.
- `on_pointer_motion` now checks `global_space.output_under(new_pos)` immediately after pointer
  bounds handling and calls `layout.focus_output` when the pointer enters a different output. This
  does not activate a window or steal keyboard focus; it only updates the active monitor used for
  pointer-default actions and launcher placement.

## Box cursor follows the global pointer across outputs (2026-10-20)
- Box casts now include the pointer if the global pointer's ocean position lies inside the Box rect,
  even when the pointer is currently on a different output than the output pass rendering the cast.
- The pointer is rendered using its actual output's scale, relocated to the pointer's ocean position,
  then transformed by the Box camera scale. Box cursor metadata remains disabled; the pointer is a
  regular frame element so it follows the ocean capture rather than the source monitor.

## Scroll ticks for camera moves ignore the bind cooldown (2026-10-21)
- Wheel/touchpad ticks now go through `InputState::handle_scroll_bind`, which applies every tick for
  camera actions (`zoom-camera`, `pan-camera-*`) even when the bind sets a cooldown. Discrete actions
  keep the cooldown, so a fast scroll cannot run through many workspaces.
- `Bind::scroll_tick_uses_cooldown` holds the policy; `Action::is_camera_transform` classifies.
- Regression test in `europa-config`: `rapid_scroll_notches_are_not_dropped_for_camera_moves`.

## The Oct-21 reverts were a bisect for a system-config bug (2026-10-21)
- `859fc84`, `8e53cc9` and `e78696b` reverted the screencast stabilization, the filtering feature and
  the camera scroll fix while chasing "spawn binds do nothing". The cause was outside this repo: the
  system flake declared `systemd.user.services.europa`, so NixOS rendered a unit drop-in whose
  `Environment="PATH=…"` replaced the compositor's session PATH — no `sh` in it, so every
  `spawn "sh" "-c" …` bind failed at exec, and `spawn`/`spawn-sh` swallow that failure (the
  double-fork's intermediate child closes the notify pipe, so `Command::spawn` reports success).
- Before re-reverting anything here, check the session env first: read `/proc/<pid of europa>/environ`
  or `systemctl --user show europa.service -p Environment` and compare PATH with
  `systemctl --user show-environment`.

## Rounded-corner GPU tests and their two traps (2026-10-21)
- `tests/rounded_corner_gpu.rs` renders a `BorderRenderElement` through EGL surfaceless and measures
  actual pixels: the anti-aliasing band width at 1x vs 4x, and how far the ring covers past the
  content edge. It skips when no EGL device is available.
- `resources::init` must run before anything draws a `ShaderRenderElement` (`resources::init` then
  `shaders::init`, the order the backends use). Without it `ShaderRenderElement::draw` returns early
  and every read-back pixel is transparent — the failure looks like "the shader did not compile".
- Without a tracing subscriber smithay's `[GL] …` compile log is dropped and a failed program just
  draws nothing; the test installs one at ERROR level.
- `cargo fmt` in this dev shell rewrites ~78 files the repo has committed in a different order
  (import grouping). Format only the files you touch; do not commit repo-wide fmt churn.

## Measuring border seams without a display (2026-10-21)
- `tests/rounded_corner_gpu.rs` now also renders the *composite* (backdrop, content, the eight ring
  parts) through EGL surfaceless, wraps every element in the same `RescaleRenderElement` +
  `RelocateRenderElement` pair `Monitor::render_free_windows` uses, and counts pixels inside the tile
  that still show the backdrop. Five (fractional position, odd zoom) pairs; 0 is the only passing
  number. It caught what the ring-vs-content reasoning missed: the parts' *edges* end the border
  where the cut-out is unreachable, and smithay's rescale rounds each element's loc and size
  separately, so two elements sharing a boundary can land a pixel apart.
- Inspecting it: an env-gated dump of the render as a PPM plus `magick` to PNG makes the artifact
  visible; the gap mask (red where uncovered) is what identified "right and bottom edges only".
- `render_and_download` + `map_texture` is the cheapest way to read pixels back; remember
  `resources::init` before any shader element draws, or every pixel comes back transparent.

## Never start the compositor as a service from `europa-session` (2026-10-21)

`europa-session` used to mirror `niri-session`: `systemctl --user --wait start europa.service`.
That hands the logind session and the compositor unit two independent lifetimes. Any restart of
the unit — a NixOS activation restarting a changed `europa.service`, `systemctl --user restart
europa.service` — makes `--wait` return on the *stop* half; the session script exits, ly closes
the PAM session, and systemd then starts the compositor again without one. logind keeps the
session at `Active=yes`, `State=closing` ("Session N logged out. Waiting for processes to exit.")
while the whole user manager keeps running under it.

Measured on psilocybe (bluez 5.86, wireplumber 0.5.14, kernel 6.18), what that costs:

1. WirePlumber gates its BlueZ monitor on the logind seat state
   (`scripts/monitors/bluez.lua`: `if seat_state == "active" then createMonitor() else
   monitor:deactivate()`). On a `closing` seat it deactivates the monitor and unregisters all 21
   `MediaEndpoint/A2DP*` objects from bluetoothd.
2. BlueZ drops both local A2DP SDP records (`profiles/audio/a2dp.c:2959-2971`); the adapter loses
   `Audio Sink (110b)` / `Audio Source (110a)` in `bluetoothctl show`.
3. `a2dp_sink_connect()` then returns `-ENOPROTOOPT` because `server->source_record_id == 0`
   (`a2dp.c:3629-3636`), `btd_service_connect()` fails, and the whole D-Bus `Connect()` aborts
   before a single HCI command: the UI reports `org.bluez.Error.Failed
   br-connection-unknown` *instantly*, for every device. btmon shows zero traffic, the controller
   is healthy (inquiry works, `hcitool cc` connects, `btmgmt power off/off` changes nothing), and
   a reboot "fixes" it only by creating a fresh session.

The session script therefore `exec`s `europa --session`; the compositor is the session process.
In session mode, and only when it is *not* a systemd service (`NOTIFY_SOCKET` unset), it starts
`europa-session.target` after the sockets exist and the environment is imported, and starts
`europa-shutdown.target` plus unsets the imported variables on exit. Under `europa.service` the
unit's `BindsTo=graphical-session.target` still owns the targets, and the dinit branch of the
script is unchanged.

Triage for the same symptom later: `bluetoothctl show | grep -c 'Audio Sink'` = 0 and
`loginctl show-session $XDG_SESSION_ID -p State` = `closing` mean this class of bug, not hardware.

## The border ring's *outer* boundary is part quad edge, part mask (2026-10-21)
- The ring's eight parts only grow *inward* (`3aa6385`), so the outer boundary comes from the mask on
  the corner arcs and from each part's own quad edge along the straight edges. Those edges are
  rounded to physical pixels independently, so at a fractional window position under camera zoom they
  miss the mask; measured with `ring_outer_boundary_follows_the_mask_around_the_corner` (in
  `tests/rounded_corner_gpu.rs`, currently `#[ignore]`d): 0.77 px at loc 0/0 zoom 1, but 1.18 px at
  loc 0.3/0.3 zoom 4.77. That 1 px sliver is where the shadow behind the border shows through, i.e.
  the "translucent shadow on the curve" report.
- The fix is to let the mask decide the outer boundary as well: grow the parts *outward* too, and
  make `europa_rounding_alpha`'s "middle" case an anti-aliased inside/outside step for the rect edge
  instead of a flat 1.0. Tried once and reverted: it also anti-aliases the straight border edges, so
  `corner_anti_aliasing_stays_one_pixel_wide_at_any_zoom` (which averages over every partial pixel,
  arcs and straight edges alike) starts counting the straight edges and needs to be restricted to the
  arcs first. Do that metric change as part of the same pass.

## The shadow is a partition of rectangles (2026-10-21)
- With `draw-behind-window = false`, `Shadow::update_render_elements` builds `shader_rects` as
  `shader_geo.subtract_rects(window body minus its corner squares)` — a set of 8 rects in the shape
  of the band plus the four corner squares — and shifts each by `offset - spread`. Their edges are
  real geometry: nothing but the mask cuts the shadow, so an edge that lands inside the visible
  band shows as a step. `shadow_parts_reach_past_the_window_mask` walks the mask boundary and
  requires every point 1 px inside it to be covered.
- The pixel harness (`tests/rounded_corner_gpu.rs`) could not be reused as-is for the shadow: the
  ring/content tests there are symmetric enough that an inverted read-back would not show, and the
  shadow is not. Resolve the orientation first (render a deliberately corner-only marker and read it
  back) before trusting any shadow pixel measurement.

## Where a new window's position comes from (2026-10-21)
- `Layout::add_window` computes `origin = mon.camera_home_ocean + camera.pan` and asks
  `FreeSpace::new_window_position(rules, size, cursor)` for a *view-relative* top-left; the two are
  added. The view frame is output coordinates at zoom 1 with the overview zoom undone, i.e. exactly
  `Monitor::output_to_view` (= what `output_to_ocean` adds the camera home/pan to).
- The handler (`handlers/compositor.rs`) is the only place that knows the cursor; it passes the
  cursor's output-local position, but only when the cursor is on the output the window opens on.
- `src/tests/window_placement.rs` covers it end to end through the real handler: park the cursor
  with a `zwlr_virtual_pointer_v1.motion_absolute`, open a window, compare the free tile's ocean
  position against `anchor + cursor - size/2`. Ignoring the cursor in `new_window_position` makes it
  fail with the view-centre position, so the test does measure the feature.

## Element rects round before the zoom, so offsets must be integral (2026-10-21)
- `Element::geometry()` returns integer physical pixels, and the monitor's camera zoom is applied
  afterwards by `RescaleRenderElement`, which rounds again at the zoomed scale. A fractional logical
  coordinate therefore gets multiplied by the zoom *before* it is rounded: a 1.5 px growth offset
  turned into a 1-2 px gap in the border ring at 6x zoom (946 uncovered pixels in the composite
  test). Anything that moves a rect by a fraction of a pixel is fine at zoom 1 and wrong at zoom 8.
- `coords_geo` in the border shader is world-anchored (`p - full_rect.loc`), so growing a part's
  rect does not move its mask — the mask follows the layout, not the quad.

## Pointer grabs are not reachable from the test fixture (2026-10-21)
- `CameraPanGrab` (and the other grabs) start from `State::on_pointer_button`, which only runs for
  events from the input *backend*. The test fixture's backend has `UnusedEvent` for pointer events
  and a virtual-pointer *client* injects into the seat without going through that path, so grab
  behaviour (click vs drag, and anything it triggers) can only be checked in a live session.
- The layout side of it is testable and tested: `Layout::reset_camera` / `pan_camera` are driven
  directly in `src/layout/tests.rs` and `src/tests/floating.rs`.
