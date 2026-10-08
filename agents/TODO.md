# TODO

## 1. Europa ocean: 2D layout + cameras
- [ ] Camera struct per output: viewport rect (pan x/y + zoom) over unbounded 2D ocean of window coordinates
- [ ] Replace niri's 1D column strip layout with 2D placement policy (open question: free placement vs auto-tiling algorithm — ASK USER before building)
- [ ] Scroll = pan camera; per-monitor independent cameras (two outputs can view same region)
- [ ] Zoom: continuous camera scale; GL_NEAREST texture sampling (see DECISIONS); settle-scale renegotiation deferred until later
- [ ] Focus/keyboard follows the camera of the focused output

## 2. Screencasts as draggable boxes (stretch)
- [ ] Treat screencast surfaces as ordinary ocean-positioned windows
