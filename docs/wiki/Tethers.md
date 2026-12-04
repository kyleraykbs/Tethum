### Ties

`toggle-window-tie` ties two windows with a spring: they settle side by side, a gap apart, and a tied window follows the one you drag. Windows tied together, directly or through others, form a tether.

### Templates

A tether can be saved as a template and spawned again whenever you like: every app starts, and each window is placed and tied as it opens.

Templates are JSON files under `$XDG_CONFIG_HOME/tethum/tethers`, in any folder structure. A template's name is its path in there without `.json`: `~/.config/tethum/tethers/work/dev.json` is `work/dev`.

```sh
# Save the tether of the focused window (--window ID for another, --force to replace).
tethum msg export-tether work/dev

# Spawn it.
tethum msg load-tether work/dev

# List the templates.
tethum msg tethers
```

To spawn templates when tethum starts, use [`tether-at-startup`](./Configuration:-Miscellaneous.md#tether-at-startup):

```kdl
tether-at-startup "work/dev"
```

Hexum, the launcher, lists the templates on its Templates page (Enter spawns one) and saves the focused window's tether with Ctrl+S.

### The file

```json
{
  "windows": [
    { "command": ["kitty", "-e", "nvim"], "app_id": "kitty", "offset": [-358, 0], "size": [700, 800] },
    { "command": ["firefox"], "app_id": "firefox", "offset": [358, 0], "size": [700, 800] }
  ],
  "ties": [[0, 1]]
}
```

- `command`: the program and its arguments. Only `command` is required.
- `app_id`: recognizes the window when the app does not open it from the process that was spawned.
- `offset`: where the window's center goes, relative to the center of the tether, which is placed at the center of the active camera's view.
- `size`: the window's size.
- `ties`: pairs of indices into `windows`.

Saving writes each window's `title` too, only as a note to the reader.

### How windows are recognized

Each app is spawned with `TETHUM_TETHER=<load>:<slot>` in its environment, so a window opened by that process (or a child of it) claims its own slot. Apps that hand the launch to an instance already running, and X11 apps (whose windows come from xwayland-satellite), are recognized by their app id instead, as long as their slot is waiting: up to 60 seconds after loading.

When saving, a window spawned from a template keeps its template command. For any other window, the command is the process's command line; a program in the Nix store is saved by its bare name (`.firefox-wrapped` becomes `firefox`) so the template survives updates. Edit the file if the guess is wrong, such as for a terminal server.
