# NotDynamicIsland for Linux

Pure-Rust Dynamic Island overlay ported from [Sarashinaa/NotDynamicIsland](https://github.com/Sarashinaa/NotDynamicIsland), built for low memory footprint, smooth spring physics, SDF liquid glass, and broad compatibility across Linux distributions, Wayland compositors, and X11 window managers.

## Supported Desktop Environments & Window Managers

`not_dynamic_island` automatically picks the best display backend at startup (or force X11 with `NDI_BACKEND=x11`):

| Environment / Compositor | Backend | Notes |
| --- | --- | --- |
| **Hyprland, Sway, Niri, River, Wayfire, LabWC, KDE Wayland, COSMIC** | Wayland `zwlr_layer_shell_v1` | Top-anchored overlay, click-through input region, masked `zwlr_screencopy` backdrop blur |
| **GNOME (Wayland) / Weston** | Wayland `xdg_shell` fallback | Runs automatically when `zwlr_layer_shell_v1` is unavailable |
| **i3, bspwm, dwm, awesomewm, Openbox, XFCE4, MATE, Cinnamon, KDE/GNOME X11** | Pure-Rust `x11rb` overlay | 32-bit ARGB visual (`picom`/compositor recommended for translucent glass), `RandR` multi-monitor, `XShape` click-through |

## Live Noctalia Palette Sync

Right-click the island → **Theme** (or click the top-left Sun/Moon pill toggle) to switch between:
- **Frosted Light**
- **Dark Obsidian**
- **Noctalia Live** — automatically reads and hot-reloads colors from:
  - `~/.config/noctalia/colors.json`
  - `~/.cache/noctalia/colors.json`
  - `~/.config/quickshell/noctalia-shell/colors.json`
  - `~/.local/share/color-schemes/Noctalia.colors`
  - `~/.config/matugen/colors.json`
  - `~/.config/gtk-4.0/colors.css` & `~/.config/gtk-3.0/colors.css`

## Installation (Any Distro)

### Build / Runtime Dependencies
Core binary only requires `libc`, `libm`, `libgcc_s`, and `libxkbcommon`. Optional CLI helpers power audio/snip/color-picker integration:

- **Arch Linux / CachyOS / EndeavourOS / Manjaro**:
  ```bash
  sudo pacman -S --needed rust pkgconf libxkbcommon noto-fonts fontconfig pipewire-pulse wireplumber grim slurp wl-clipboard
  ```
- **Ubuntu / Debian / Linux Mint / Pop!_OS**:
  ```bash
  sudo apt install -y cargo rustc pkg-config libxkbcommon-dev fontconfig fonts-noto pulseaudio-utils wireplumber xclip grim slurp wl-clipboard
  ```
- **Fedora / Nobara**:
  ```bash
  sudo dnf install -y cargo rust pkgconf-pkg-config libxkbcommon-devel fontconfig google-noto-sans-fonts pulseaudio-utils wireplumber xclip grim slurp wl-clipboard
  ```
- **openSUSE Tumbleweed / Leap**:
  ```bash
  sudo zypper install -y cargo rust pkgconf-pkg-config libxkbcommon-devel fontconfig noto-sans-fonts pulseaudio-utils wireplumber xclip grim slurp wl-clipboard
  ```

### Install Like RustWave (`~/.local` or System-Wide)
```bash
./packaging/linux/install.sh --user --autostart
# or system-wide:
sudo ./packaging/linux/install.sh --system
```

Uninstall cleanly:
```bash
./packaging/linux/uninstall.sh --user
```

## Keybindings & IPC
- Toggle AI Assistant in the running instance:
  ```bash
  not_dynamic_island --toggle-assistant
  ```
- **Hyprland** example (`~/.config/hypr/hyprland.conf`):
  ```ini
  exec-once = not_dynamic_island
  bind = SUPER, Space, exec, not_dynamic_island --toggle-assistant
  ```
- Optional CJK lyrics rendering: install your distro's Noto CJK package (`noto-fonts-cjk`, `fonts-noto-cjk`, or `google-noto-sans-cjk-fonts`).
