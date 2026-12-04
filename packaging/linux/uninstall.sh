#!/usr/bin/env bash
set -euo pipefail

MODE="user"
PREFIX=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) MODE="user"; shift ;;
    --system) MODE="system"; shift ;;
    --prefix) PREFIX="${2:?--prefix requires a directory}"; shift 2 ;;
    -h|--help)
      echo "Usage: ./packaging/linux/uninstall.sh [--user | --system | --prefix DIR]"
      exit 0
      ;;
    *) echo "Unknown option: $1" >&2; exit 1 ;;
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

rm -f "${BIN_DIR}/not_dynamic_island"
rm -f "${DATA_DIR}/applications/not-dynamic-island.desktop"
rm -f "${DATA_DIR}/metainfo/app.notdynamicisland.NotDynamicIsland.metainfo.xml"
rm -f "${DATA_DIR}/icons/hicolor/scalable/apps/not-dynamic-island.svg"
rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/not-dynamic-island.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${DATA_DIR}/applications" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "${DATA_DIR}/icons/hicolor" 2>/dev/null || true
fi

echo "Removed NotDynamicIsland from ${BIN_DIR} and ${DATA_DIR}."
