This page contains various bits of information helpful for integrating tethum in a distribution.
First, for creating a tethum package, see the [Packaging](./Packaging-tethum.md) page.

### Configuration

Tethum will load configuration from `$XDG_CONFIG_HOME/tethum/config.kdl` or `~/.config/tethum/config.kdl`, falling back to `/etc/tethum/config.kdl`.
If both of these files are missing, tethum will create `$XDG_CONFIG_HOME/tethum/config.kdl` with the contents of [the default configuration file](https://github.com/niri-wm/niri/blob/main/resources/default-config.kdl), which are embedded into the tethum binary at build time.

This means that you can customize your distribution defaults by creating `/etc/tethum/config.kdl`.
When this file is present, tethum *will not* automatically create a config at `~/.config/tethum/`, so you'll need to direct your users how to do it themselves.

Keep in mind that we update the default config in new releases, so if you have a custom `/etc/tethum/config.kdl`, you likely want to inspect and apply the relevant changes too.

The default configuration locations can be overridden with the `TETHUM_CONFIG` environment variable.

<sup>Since: 26.04</sup> You can also change the configuration path at runtime via the tethum IPC or using the command `tethum msg action load-config-file --path <path-to-config.kdl>`.

<sup>Since: 25.11</sup> You can split the tethum config file into multiple files using [`include`](./Configuration:-Include.md).

### Xwayland

Xwayland is required for running X11 apps and games, and also the Orca screen reader.

<sup>Since: 25.08</sup> Tethum integrates with [xwayland-satellite](https://github.com/Supreeeme/xwayland-satellite) out of the box.
The integration requires xwayland-satellite >= 0.7 available in `$PATH`.
Please consider making tethum depend on (or at least recommend) the xwayland-satellite package.
If you had a custom config which manually started `xwayland-satellite` and set `$DISPLAY`, you should remove those customizations for the automatic integration to work.

You can change the path where tethum looks for xwayland-satellite using the [`xwayland-satellite` top-level option](./Configuration:-Miscellaneous.md#xwayland-satellite).

### Keyboard layout

<sup>Since: 25.08</sup> By default (unless [manually configured](./Configuration:-Input.md#layout) otherwise), tethum reads keyboard layout settings from systemd-localed at `org.freedesktop.locale1` over D-Bus.
Make sure your system installer sets the keyboard layout via systemd-localed, and tethum should pick it up.

### Autostart

Tethum works with the normal systemd autostart.
Tethum brings up `tethum-session.target` when it runs as a session, which in turn activates `graphical-session.target` as well as `xdg-desktop-autostart.target`.

To make a program run at tethum startup without editing the tethum config, you can either link its .desktop to `~/.config/autostart/`, or use a .service file with `WantedBy=graphical-session.target`.
See the [example systemd setup](./Example-systemd-Setup.md) page for some examples.

If this is inconvenient, you can also add [`spawn-at-startup`](./Configuration:-Miscellaneous.md#spawn-at-startup) lines in the tethum config.

### Screen readers

<sup>Since: 25.08</sup> Tethum works with the [Orca](https://orca.gnome.org) screen reader.
Please see the [Accessibility](./Accessibility.md) page for details and advice for accessibility-focused distributions.

### Desktop components

You very likely want to run at least a notification daemon, portals, and an authentication agent.
This is detailed on the [Important Software](./Important-Software.md) page.

On top of that, you may want to preconfigure some desktop shell components to make the experience less barebones.
Tethum's default config spawns [Waybar](https://github.com/Alexays/Waybar), which is a good starting point, but you may want to consider changing its default configuration to be less of a kitchen sink, and adding the `tethum/workspaces` module.
You will probably also want a desktop background tool ([swaybg](https://github.com/swaywm/swaybg) or [awww (which used to be swww)](https://codeberg.org/LGFae/awww/)), and a nicer screen locker (compared to the default `swaylock`), like [hyprlock](https://github.com/hyprwm/hyprlock/).

Alternatively, some desktop environments and shells work with tethum, and can give a more cohesive experience in one package:

- [LXQt](https://lxqt-project.org/) officially supports tethum, see [their wiki](https://lxqt-project.org/wiki/Wayland-Session) for details on setting it up.
- Many [XFCE](https://www.xfce.org/) components work on Wayland, including tethum. See [their wiki](https://wiki.xfce.org/releng/wayland_roadmap#component_specific_status) for details.
- There are complete desktop shells based on Quickshell that support tethum, for example [DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell) and [Noctalia](https://github.com/noctalia-dev/noctalia-shell).
- You can run a [COSMIC](https://system76.com/cosmic/) session with tethum using [cosmic-ext-extra-sessions](https://github.com/Drakulix/cosmic-ext-extra-sessions).

### Security model

See the [Security Model](./Security-Model.md) page for an overview of tethum's security model.
