# tethum-ipc

Types and helpers for interfacing with the [tethum](https://github.com/niri-wm/niri) Wayland compositor.

## Backwards compatibility

This crate follows the tethum version.
It is **not** API-stable in terms of the Rust semver.
In particular, expect new struct fields and enum variants to be added in patch version bumps.

Use an exact version requirement to avoid breaking changes:

```toml
[dependencies]
tethum-ipc = "=26.4.0"
```
