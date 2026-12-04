#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

MODE="user"
PREFIX=""
DO_BUILD=1
CARGO_OFFLINE=0
ENABLE_AUTOSTART=0

usage() {
  cat <<'EOF'
Usage: ./packaging/linux/install.sh [OPTIONS]

Builds (if needed) and installs NotDynamicIsland plus its XDG desktop entry,
AppStream metadata, and icon across any Linux distribution (Arch, Ubuntu/Debian,
Fedora, openSUSE, Mint, Void, NixOS) and DE/WM (Hyprland, Sway, Niri, KDE,
GNOME, XFCE, i3, bspwm, dwm, etc.).

Options:
  --user            Install into ~/.local (default, no root required)
  --system          Install system-wide into /usr/local (run with sudo if needed)
  --prefix DIR      Install into custom prefix (DIR/bin, DIR/share)
  --autostart       Also install an XDG autostart entry in ~/.config/autostart
  --no-build        Skip cargo build and install an existing release/debug binary
  --offline         Pass --offline to cargo build
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) MODE="user"; shift ;;
    --system) MODE="system"; shift ;;
    --prefix) PREFIX="${2:?--prefix requires a directory}"; shift 2 ;;
    --autostart) ENABLE_AUTOSTART=1; shift ;;
    --no-build) DO_BUILD=0; shift ;;
    --offline) CARGO_OFFLINE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage; exit 1 ;;
  esac
done

if [[ -n "$PREFIX" ]]; then
  BIN_DIR="${PREFIX}/bin"
  DATA_DIR="${PREFIX}/share"
elif [[ "$MODE" == "system" ]]; then
  BIN_DIR="/usr/local/bin"
  DATA_DIR="/usr/local/share"
else
  BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
  DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
fi

cd "$REPO_ROOT"

if [[ "$DO_BUILD" -eq 1 ]]; then
  echo "==> Building NotDynamicIsland (release)..."
  CARGO_ARGS=(build --release)
  if [[ "$CARGO_OFFLINE" -eq 1 ]]; then
    CARGO_ARGS+=(--offline)
  fi
  cargo "${CARGO_ARGS[@]}"
  SRC_BIN="${REPO_ROOT}/target/release/not_dynamic_island"
else
  if [[ -x "${REPO_ROOT}/target/release/not_dynamic_island" ]]; then
    SRC_BIN="${REPO_ROOT}/target/release/not_dynamic_island"
  elif [[ -x "${REPO_ROOT}/target/debug/not_dynamic_island" ]]; then
    SRC_BIN="${REPO_ROOT}/target/debug/not_dynamic_island"
  else
    echo "Error: no compiled not_dynamic_island binary found under target/release or target/debug." >&2
    echo "Run without --no-build or run 'cargo build --release' first." >&2
    exit 1
  fi
fi

TARGET_BIN="${BIN_DIR}/not_dynamic_island"
APPS_DIR="${DATA_DIR}/applications"
META_DIR="${DATA_DIR}/metainfo"
ICON_DIR="${DATA_DIR}/icons/hicolor/scalable/apps"

echo "==> Installing binary to ${TARGET_BIN}"
install -Dm755 "$SRC_BIN" "$TARGET_BIN"

echo "==> Installing launcher entry to ${APPS_DIR}/not-dynamic-island.desktop"
mkdir -p "$APPS_DIR" "$META_DIR" "$ICON_DIR"
# Explicit resolved Exec path ensures launchers (KDE KRunner, Noctalia, GNOME, Fuzzel, Rofi)
# launch cleanly even if ~/.local/bin is outside systemd/session PATH.
sed "s|^Exec=not_dynamic_island$|Exec=${TARGET_BIN}|" \
  "${SCRIPT_DIR}/not-dynamic-island.desktop" > "${APPS_DIR}/not-dynamic-island.desktop"
chmod 644 "${APPS_DIR}/not-dynamic-island.desktop"

install -Dm644 \
  "${SCRIPT_DIR}/app.notdynamicisland.NotDynamicIsland.metainfo.xml" \
  "${META_DIR}/app.notdynamicisland.NotDynamicIsland.metainfo.xml"

install -Dm644 \
  "${REPO_ROOT}/assets/not-dynamic-island.svg" \
  "${ICON_DIR}/not-dynamic-island.svg"

if [[ "$ENABLE_AUTOSTART" -eq 1 ]]; then
  AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
  echo "==> Enabling XDG autostart at ${AUTOSTART_DIR}/not-dynamic-island.desktop"
  mkdir -p "$AUTOSTART_DIR"
  cp "${APPS_DIR}/not-dynamic-island.desktop" "${AUTOSTART_DIR}/not-dynamic-island.desktop"
fi

echo "==> Refreshing desktop & icon caches"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${DATA_DIR}/icons/hicolor" 2>/dev/null || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
  kbuildsycoca6 --noincremental 2>/dev/null || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
  kbuildsycoca5 --noincremental 2>/dev/null || true
fi

echo ""
echo "NotDynamicIsland installed successfully!"
echo "  Binary:   ${TARGET_BIN}"
echo "  Launcher: ${APPS_DIR}/not-dynamic-island.desktop"
if [[ ":${PATH}:" != *":${BIN_DIR}:"* ]]; then
  echo ""
  echo "Note: ${BIN_DIR} is not currently in your shell \$PATH."
  echo "GUI launchers work via the full Exec path, and for CLI use add:"
  echo "  export PATH=\"${BIN_DIR}:\$PATH\""
fi
