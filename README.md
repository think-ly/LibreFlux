<p align="center"><img src="assets/io.github.think_ly.LibreFlux.svg" width="128" alt="LibreFlux icon"></p>

# LibreFlux

A small f.lux-style screen colour scheduler for Linux. It gradually warms your
screen through the evening, up to a limit you choose, and back to normal in the
morning. It runs from a tray icon, and you set it up in a simple settings
window with a 24-hour preview graph.

<p align="center"><img src="assets/preview.png" width="560" alt="The LibreFlux settings window: a 24-hour colour graph with draggable points, colour sliders and the schedule"></p>

**LibreFlux never looks up your location and never connects to the internet.**
Sunset times are worked out on your computer, from a fixed time or from a ZIP
code or coordinates you type in. Everything it needs, including the ZIP code
table, is built in.

LibreFlux doesn't touch your display hardware itself. It drives the desktop's
built-in night light, **GNOME Night Light** or **KDE Plasma Night Light**, which
does the actual colour change smoothly on every monitor (Wayland and X11).

## Install

Download the latest release, add LibreFlux to your app launcher (with its
icon) and set it to start when you log in. This works on both GNOME and KDE:

```sh
mkdir -p ~/.local/bin
curl -fL -o ~/.local/bin/LibreFlux.AppImage \
  https://github.com/think-ly/LibreFlux/releases/latest/download/LibreFlux-x86_64.AppImage
chmod +x ~/.local/bin/LibreFlux.AppImage
~/.local/bin/LibreFlux.AppImage install
```

Then open **LibreFlux** from your app launcher. To update, run the same
commands again.

AppImages need FUSE, which most desktops include. If it won't start, install
your distribution's `fuse3` (or `libfuse2`) package.

## Uninstall

Quit LibreFlux (which puts your own Night Light settings back), remove it from
the app launcher and from startup, and delete the AppImage:

```sh
~/.local/bin/LibreFlux.AppImage quit
~/.local/bin/LibreFlux.AppImage uninstall
rm ~/.local/bin/LibreFlux.AppImage
```

To also delete your LibreFlux settings:

```sh
rm -rf ~/.config/libreflux ~/.local/state/libreflux
```

## NixOS

The repository is a Nix flake. To try it:

```sh
nix run github:think-ly/LibreFlux
```

To install it, add the flake to your system or Home Manager configuration and
include `inputs.libreflux.packages.${pkgs.system}.default` in your packages.

The AppImage also works on NixOS once AppImage support is turned on:

```nix
programs.appimage = { enable = true; binfmt = true; };
```

## Features

- Four colours: **daytime**, **sunset**, **wind-down** and **bedtime**. Bedtime is the warmest it gets.
- A 24-hour graph of the curve in its real colours. Drag its points to change
  times and colours, or drag across it to preview any time of day.
- Sunset at a fixed time, or calculated from a US ZIP code or latitude and
  longitude (by default the fade starts 30 minutes before the sun sets).
- Drag a colour slider to preview that colour live.
- The settings window opens in the screen corner next to the tray icon, based on
  where your panel is (GNOME top bar, Dash to Panel, or KDE's panel). Only one
  can be open at a time.
- **Keep on top**: stays above other windows, in sync with the desktop's own
  "Always on Top" window menu item.
- **Auto-hide**: closes when you click on something else, like f.lux.
- **Run on startup**: starts when you log in.
- Pause for an hour, until wake time, or until resumed.
- Quitting puts your original Night Light settings back.
- 12- or 24-hour times, following your desktop's clock setting by default.

### The tray icon

- **KDE Plasma**: click to open the settings window; right-click for a menu.
- **GNOME**: double-click to open the settings window; click once for a menu.
  (Ubuntu's AppIndicator extension decides this, not LibreFlux.)

## Requirements

One of:

- **GNOME**, with the AppIndicator extension for the tray icon. Ubuntu ships it
  enabled; elsewhere, install *AppIndicator and KStatusNotifierItem Support*.
  Without it, LibreFlux still runs: open it from the app launcher.
- **KDE Plasma 6** (or 5). The tray icon works out of the box.

The desktop is detected automatically. To force one, set
`LIBREFLUX_BACKEND=gnome` or `LIBREFLUX_BACKEND=kde`.

## Usage

```
libreflux               run in the background with a tray icon
libreflux settings      open the settings window
libreflux toggle        pause if running, resume if paused
libreflux pause [MIN]   pause for MIN minutes (default: until resumed)
libreflux resume        resume the schedule
libreflux quit          quit LibreFlux (and close its window)
libreflux status        print the current colour temperature
libreflux install       add LibreFlux to the app launcher and start it at login
libreflux uninstall     undo `install`
```

With the AppImage, use `~/.local/bin/LibreFlux.AppImage` in place of `libreflux`.
To bind a key, add a custom keyboard shortcut in your desktop's settings that
runs `LibreFlux.AppImage toggle`.

## Files

| Path | What |
|---|---|
| `~/.config/libreflux/config.toml` | Settings (plain TOML, safe to edit by hand) |
| `$XDG_RUNTIME_DIR/libreflux/` | Pause state and live previews (cleared at logout) |
| `~/.local/state/libreflux/{gnome,kde}-night-light-backup.toml` | Your original Night Light settings, restored on quit |

## Building

```sh
cargo build --release              # target/release/libreflux
./packaging/build-appimage.sh      # dist/LibreFlux-x86_64.AppImage
```

The AppImage script downloads `appimagetool` the first time it runs (to
`packaging/.tools/`). LibreFlux itself never uses the network.

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option.
