<p align="center"><img src="assets/io.github.think_ly.LibreFlux.svg" width="128" alt="LibreFlux icon"></p>

<p align="center"><img src="assets/preview.png" width="560" alt="The LibreFlux settings window: a 24-hour colour graph with draggable points, colour sliders and the schedule"></p>

# LibreFlux

A small f.lux-style screen colour scheduler for Linux. It gradually warms your
screen through the evening, up to a limit you choose, and back to normal in the
morning. It runs from a tray icon, and you set it up in a simple settings
window with a 24-hour preview graph.

LibreFlux doesn't touch your display hardware itself. It drives the desktop's
built-in night light, **GNOME Night Light** or **KDE Plasma Night Light**, which
does the actual colour change smoothly on every monitor (Wayland and X11).

## Features

- Four colours: **daytime**, **sunset**, **wind-down** and **bedtime**. Bedtime is the warmest it gets.
- Gradual fades after sunset, while winding down, before bedtime and after waking, each with its own length.
- Sunset at a fixed time, or calculated from your location (by default the fade starts 30 minutes
  before the sun sets). Type a US ZIP code to fill in
  latitude and longitude, offline, or enter them yourself.
- A 24-hour graph of the curve in its real colours. Drag across it to preview any time of day.
- Drag a colour slider to preview that colour live.
- Tray menu with the current colour, *Pause* (1 hour / until wake time / until resumed), *Enabled* and *Quit*.
- Left-click the tray icon to open the settings window. If it's already open, it
  comes to the front, centred on the screen your mouse is on. Only one settings
  window can be open at a time.
- The settings window stays on top of other windows. The pin at its top left turns
  that off and on, and stays in sync with the desktop's own "Always on Top"
  window menu item. (The window runs under X11/XWayland, because Wayland doesn't
  let apps keep themselves on top or place their windows.)
- Command line for keyboard shortcuts: `libreflux toggle`, `pause [minutes]`, `resume`, `status`.
- Quitting puts your original Night Light settings back.

## Requirements

One of:

- **GNOME**: uses the `org.gnome.settings-daemon.plugins.color` settings
  (`gsettings`). For the tray icon, the AppIndicator extension is needed.
  Ubuntu ships it enabled; elsewhere, install *AppIndicator and
  KStatusNotifierItem Support*. Without it, LibreFlux still runs: use
  `libreflux settings` to open the window.
- **KDE Plasma 6** (or 5): uses KWin's Night Light through `kwriteconfig6` (or
  `kwriteconfig5`) and `dbus-send`, which Plasma installs. The tray icon works
  out of the box.

The desktop is detected from `XDG_CURRENT_DESKTOP`. To force one, set
`LIBREFLUX_BACKEND=gnome` or `LIBREFLUX_BACKEND=kde`.

## Building

```sh
cargo build --release
install -m755 target/release/libreflux ~/.local/bin/
```

To start it at login and add it to the app grid with its icon (change the `Exec=` paths
if `~/.local/bin` isn't on your `PATH`):

```sh
cp assets/io.github.think_ly.LibreFlux-autostart.desktop ~/.config/autostart/io.github.think_ly.LibreFlux.desktop
cp assets/io.github.think_ly.LibreFlux.desktop ~/.local/share/applications/
install -Dm644 assets/io.github.think_ly.LibreFlux.svg ~/.local/share/icons/hicolor/scalable/apps/io.github.think_ly.LibreFlux.svg
```

## Usage

```
libreflux               run in the background with a tray icon
libreflux settings      open the settings window
libreflux toggle        pause if running, resume if paused
libreflux pause [MIN]   pause for MIN minutes (default: until resumed)
libreflux resume        resume the schedule
libreflux quit          quit LibreFlux (and close its window)
libreflux status        print the current colour temperature
```

To bind a key, add a custom shortcut in GNOME Settings → Keyboard that runs
`libreflux toggle`.

## Files

| Path | What |
|---|---|
| `~/.config/libreflux/config.toml` | Settings (plain TOML, safe to edit by hand) |
| `$XDG_RUNTIME_DIR/libreflux/control.toml` | Pause state and live previews (cleared at logout) |
| `~/.local/state/libreflux/{gnome,kde}-night-light-backup.toml` | Your original Night Light settings, restored on quit |

## How it works

The background loop works out the colour for the current time and hands it
to the desktop's night light, turning it off when the colour is neutral
(6500 K):

- **GNOME**: Night Light is set to an all-day manual schedule at that temperature.
- **KDE**: Night Light is set to "always on" (`Mode=Constant`) with that
  temperature in `kwinrc`, and KWin is told to reload. Live previews use KWin's
  own preview call over D-Bus.

Your own night light settings are saved first and put back when you quit. Fades are interpolated in mireds (1,000,000 / K),
which matches how the eye perceives colour changes much better than linear kelvin.

## Data

`data/us-zip-centroids.tsv` comes from the US Census Bureau's
[2024 Gazetteer Files](https://www.census.gov/geographies/reference-files/time-series/geo/gazetteer-files.html)
(ZIP Code Tabulation Areas). It's in the public domain, and is reduced here to
each area's centre point, rounded to 0.01°. ZIP lookups never leave your machine.

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option.
