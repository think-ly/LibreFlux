<p align="center"><img src="assets/io.github.think_ly.LibreFlux.svg" width="128" alt="LibreFlux icon"></p>

# LibreFlux

A small f.lux-style screen colour scheduler for Linux, Windows and macOS. It gradually warms your
screen through the evening, up to a limit you choose, and back to normal in the
morning. It runs from a tray icon, and you set it up in a simple settings
window with a 24-hour preview graph.

<p align="center"><img src="assets/preview.png" width="560" alt="The LibreFlux settings window: a 24-hour colour graph with draggable points, colour sliders and the schedule"></p>

**LibreFlux never looks up your location, and only connects to the internet when
you ask it to check for updates.**
Sunset times are worked out on your computer, from a fixed time or from a ZIP
code or coordinates you type in. Everything it needs, including the ZIP code
table, is built in.

Where the desktop has a night light of its own (**GNOME**, **KDE Plasma**, or
**Hyprland** with hyprsunset), LibreFlux drives it by default, so the desktop
does the actual colour change. Elsewhere, on **Windows**, and on any desktop
where you pick **Gamma**, it sets the display's colour itself, the way f.lux
does (see [Requirements](#requirements)).

## Install

### Linux

Download the latest release, add LibreFlux to your app launcher (with its
icon) and set it to start when you log in. This works on GNOME, KDE and other
desktops:

```sh
mkdir -p ~/.local/bin
curl -fL -o ~/.local/bin/LibreFlux.AppImage \
  https://github.com/think-ly/LibreFlux/releases/latest/download/LibreFlux-x86_64.AppImage
chmod +x ~/.local/bin/LibreFlux.AppImage
~/.local/bin/LibreFlux.AppImage install
```

Then open **LibreFlux** from your app launcher. To update, click
**Check updates** in its window, or run `libreflux update`.

AppImages need FUSE, which most desktops include. If it won't start, install
your distribution's `fuse3` (or `libfuse2`) package.

### Windows

Download `LibreFlux.exe` from the
[latest release](https://github.com/think-ly/LibreFlux/releases/latest) and run
it. It works from anywhere, and **Run on startup** in its window starts it
when you sign in. The .exe isn't signed, so Windows may warn about it the
first time: choose **More info**, then **Run anyway**. To update, click
**Check updates** in its window.

To add it to the Start menu and Installed apps as well, run this in PowerShell
from the folder you downloaded it to (it copies LibreFlux to
`%LOCALAPPDATA%\Programs\LibreFlux`):

```powershell
.\LibreFlux.exe install
```

LibreFlux adds a `libreflux` command for terminals when it starts: a small
script in `%LOCALAPPDATA%\Programs\LibreFlux\bin`, a folder it adds to your
own `PATH` (no administrator permission needed). It runs the installed copy if
there is one.

Windows limits how warm apps can make the screen. To allow the warmest
colours, click **Allow warmer colours** in the window (or run
`LibreFlux.exe unlock`), approve the administrator prompt, then restart
Windows. f.lux asks for the same change.

### macOS

Download `LibreFlux-macOS.dmg` from the
[latest release](https://github.com/think-ly/LibreFlux/releases/latest), open
it, and drag **LibreFlux** onto **Applications** in the window that appears.
Then eject the **LibreFlux** disk in Finder's sidebar. It runs on Apple silicon
and Intel Macs with macOS 11 or later.

The app isn't notarised by Apple, so macOS blocks it the first time. Open it,
choose **Done**, then go to **System Settings > Privacy & Security**, scroll
down and click **Open Anyway**.

LibreFlux lives in the menu bar, and **Run on startup** in its window starts it
when you log in. To update, click **Check updates** in its window and download
the new version the same way. When it starts, it adds a `libreflux` command for
terminals: a link in `~/.local/bin`, which it adds to your `PATH` in `~/.zshrc`
if nothing there mentions that folder yet. If you use Night Shift as well, the
two add up, so turn one of them off.

## Uninstall

### Linux

Quit LibreFlux (which puts your own Night Light settings back), remove it from
the app launcher and from startup, and delete the AppImage:

```sh
libreflux quit
libreflux uninstall
rm ~/.local/bin/LibreFlux.AppImage
```

`uninstall` also removes the `libreflux` command.

To also delete your LibreFlux settings:

```sh
rm -rf ~/.config/libreflux ~/.local/state/libreflux
```

### Windows

Quit LibreFlux from its tray icon, then delete `LibreFlux.exe`. If you
installed it, remove it from **Settings > Apps > Installed apps** instead (or
run `libreflux uninstall`, which also removes the `libreflux` command). Your
settings are in `%APPDATA%\libreflux`.

### macOS

Quit LibreFlux from its menu bar icon, turn off **Run on startup** first if
it's on (or run the command below), then move **LibreFlux** from Applications
to the Bin:

```sh
/Applications/LibreFlux.app/Contents/MacOS/libreflux uninstall
```

Your settings are in `~/Library/Application Support/libreflux`.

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
- **Method**: use the desktop's night light, or set the display's gamma
  directly like f.lux. With gamma, LibreFlux takes over from the desktop's
  night light and puts its settings back when it quits.
- The settings window opens in the screen corner next to the tray icon, based on
  where your panel is (GNOME top bar, Dash to Panel, KDE's panel, or the
  Windows taskbar). Only one
  can be open at a time.
- **Keep on top**: stays above other windows, in sync with the desktop's own
  "Always on Top" window menu item.
- **Auto-hide**: closes when you click on something else, like f.lux.
- **Run on startup**: starts when you log in.
- **Check updates**: downloads the new version from GitHub, if there is one, and
  restarts into it. It only checks when you click.
- Pause for an hour, until wake time, or until resumed.
- Quitting puts your original Night Light settings back.
- 12- or 24-hour times, following your desktop's clock setting by default.

### The tray icon

- **KDE Plasma**: click to open the settings window; right-click for a menu.
- **GNOME**: double-click to open the settings window; click once for a menu.
  (Ubuntu's AppIndicator extension decides this, not LibreFlux.)
- **Windows**: click to open the settings window; right-click for a menu.
- **macOS**: click the menu bar icon for the menu.

## Requirements

| Desktop | Night light (default) | Gamma |
|---|---|---|
| **GNOME** | GNOME Night Light | Display gamma, through GNOME's display API |
| **KDE Plasma 6** (or 5) | KDE Night Light | X11: display gamma (RandR). Wayland: a warm overlay over each screen, as KWin doesn't let apps set gamma |
| **Hyprland** | hyprsunset (install it; LibreFlux starts it if it isn't running). Without it, display gamma | Display gamma (`wlr-gamma-control`); stop hyprsunset first |
| **COSMIC** | Display gamma if the compositor offers it; otherwise a warm overlay over each screen | The same |
| **Sway, niri, river, labwc and other wlroots-style compositors** | Display gamma (`wlr-gamma-control`) | The same |
| **Other X11 desktops** | Display gamma (RandR) | The same |
| **Windows 10 and 11** | Display gamma (GDI gamma ramps), like f.lux | The same |
| **macOS 11 or later** | Display gamma (Core Graphics transfer tables), like f.lux | The same |

The overlay tints dark areas slightly, which true gamma changes don't. If
gamma can't be set, LibreFlux falls back to the night light; the window shows
which method is in use.

Desktops whose night light service is running are recognised even under other
names (for example Pantheon, which uses GNOME's).

On Linux the tray icon needs a panel that shows StatusNotifierItem icons (most
do, including KDE's, Waybar and the COSMIC panel); on GNOME that means the
AppIndicator extension (Ubuntu ships it enabled; elsewhere install
*AppIndicator and KStatusNotifierItem Support*). Without one, open LibreFlux
from the app launcher.

To force a particular method on Linux, set `LIBREFLUX_BACKEND` to `gnome`,
`kde`, `hyprland`, `gnome-gamma`, `wayland-gamma`, `overlay` or `x11-gamma`.

## Usage

```
libreflux               run in the background with a tray icon
libreflux settings      open the settings window
libreflux toggle        pause if running, resume if paused
libreflux pause [MIN]   pause for MIN minutes (default: until resumed)
libreflux resume        resume (and turn on or start LibreFlux if needed)
libreflux quit          quit LibreFlux (and close its window)
libreflux status        print the current colour temperature
libreflux update        update to the latest version, if there's a newer one
libreflux install       add LibreFlux to the app launcher and start it at login
libreflux uninstall     undo `install`
libreflux unlock        Windows only: allow warmer colours (asks for administrator permission)
```

LibreFlux sets up the `libreflux` command each time it starts, without
administrator permission: a link in `~/.local/bin` on Linux (AppImage) and
macOS (if nothing in your shell's startup files mentions that folder, it adds
it to your `PATH` in `~/.bashrc`, or `~/.zshrc` on macOS), and a script in a
folder on your `PATH` on Windows. Updates keep it pointing at the new
version. It works in terminals opened after that (on some Linux systems, only
once you've logged in again). On Windows and macOS, running it with no command
opens the settings window.
To bind a key, add a custom keyboard shortcut in your desktop's settings that
runs `LibreFlux.AppImage toggle`.

## Files

| Path | What |
|---|---|
| `~/.config/libreflux/config.toml` | Settings (plain TOML, safe to edit by hand) |
| `$XDG_RUNTIME_DIR/libreflux/` | Pause state and live previews (cleared at logout) |
| `~/.local/state/libreflux/{gnome,kde}-night-light-backup.toml` | Your original Night Light settings, restored on quit |
| `~/.local/bin/libreflux` | The `libreflux` command (a link to the AppImage, or to the app on macOS) |
| `%APPDATA%\libreflux\config.toml` | Settings on Windows |
| `%LOCALAPPDATA%\libreflux\` | Pause state and live previews on Windows |
| `%LOCALAPPDATA%\Programs\LibreFlux\bin\libreflux.cmd` | The `libreflux` command on Windows (its folder is added to your `PATH`) |
| `~/Library/Application Support/libreflux/config.toml` | Settings on macOS |
| `~/Library/Caches/libreflux/` | Pause state and live previews on macOS |
| `~/Library/LaunchAgents/io.github.think_ly.LibreFlux.plist` | Starts LibreFlux at login on macOS |

## Building

```sh
cargo build --release              # target/release/libreflux
./packaging/build-appimage.sh      # dist/LibreFlux-x86_64.AppImage
./packaging/build-windows.sh       # dist/LibreFlux.exe (cross-compiled)
./packaging/build-macos.sh         # dist/LibreFlux-macOS.dmg
```

The Windows build needs MinGW-w64 (`sudo apt install mingw-w64`) and the Rust
target (`rustup target add x86_64-pc-windows-gnu`). It can also be built on
Windows with `cargo build --release`.

The macOS build makes one app for Apple silicon and Intel Macs. It needs both
Rust targets (`rustup target add aarch64-apple-darwin x86_64-apple-darwin`),
and either a Mac with Xcode's command line tools (`xcode-select --install`), or
on Linux: [zig](https://ziglang.org/download/), `cargo install --locked
cargo-zigbuild apple-codesign`, xorriso (`sudo apt install xorriso`), and a
macOS SDK in `~/.local/share/macos-sdk` (or set `SDKROOT`). It makes a disk
image to drag the app from: a compressed one on a Mac, an uncompressed one on
Linux.

The AppImage script downloads `appimagetool` the first time it runs (to
`packaging/.tools/`). LibreFlux itself never uses the network.

## Licence

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT](LICENSE-MIT), at your option.
