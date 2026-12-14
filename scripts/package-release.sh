#!/usr/bin/env bash
# Assemble split Linux x86_64 release tarballs (core + GUI) and SHA256SUMS.
# Usage: scripts/package-release.sh <tag> [out_dir]

set -euo pipefail

TAG="${1:?usage: $0 <tag> [out_dir]}"
OUT_DIR="${2:-dist-release}"

CORE_DIR="${OUT_DIR}/zeta-${TAG}-linux-x86_64"
GUI_DIR="${OUT_DIR}/zeta-gui-${TAG}-linux-x86_64"

rm -rf "${CORE_DIR}" "${GUI_DIR}"
mkdir -p "${OUT_DIR}"

# 1. Core tarball (`zeta-ime`)
mkdir -p "${CORE_DIR}/bin" "${CORE_DIR}/systemd" "${CORE_DIR}/share/zeta"
install -m755 target/release/zeta-daemon  "${CORE_DIR}/bin/zeta-daemon"
install -m755 target/release/zeta-wayland "${CORE_DIR}/bin/zeta-wayland"
install -m755 target/release/zeta-cli     "${CORE_DIR}/bin/zeta-cli"
install -m644 packaging/systemd/zeta-daemon.service  "${CORE_DIR}/systemd/zeta-daemon.service"
install -m644 packaging/systemd/zeta-wayland.service "${CORE_DIR}/systemd/zeta-wayland.service"
install -m644 config/zeta.example.toml  "${CORE_DIR}/share/zeta/config.example.toml"
install -m644 config/theme.example.toml "${CORE_DIR}/share/zeta/theme.example.toml"
install -m755 packaging/tarball/install.sh   "${CORE_DIR}/install.sh"
install -m755 packaging/tarball/uninstall.sh "${CORE_DIR}/uninstall.sh"

# 2. GUI tarball (`zeta-ime-gui`)
mkdir -p "${GUI_DIR}/bin" "${GUI_DIR}/share/applications" \
  "${GUI_DIR}/share/icons/hicolor/32x32/apps" \
  "${GUI_DIR}/share/icons/hicolor/128x128/apps" \
  "${GUI_DIR}/share/icons/hicolor/256x256/apps"
install -m755 apps/zeta-gui/src-tauri/target/release/zeta-gui "${GUI_DIR}/bin/zeta-gui"
install -m644 packaging/desktop/dev.zeta.ime.desktop \
  "${GUI_DIR}/share/applications/dev.zeta.ime.desktop"
install -m644 apps/zeta-gui/src-tauri/icons/32x32.png \
  "${GUI_DIR}/share/icons/hicolor/32x32/apps/zeta.png"
install -m644 apps/zeta-gui/src-tauri/icons/128x128.png \
  "${GUI_DIR}/share/icons/hicolor/128x128/apps/zeta.png"
install -m644 apps/zeta-gui/src-tauri/icons/icon.png \
  "${GUI_DIR}/share/icons/hicolor/256x256/apps/zeta.png"
install -m755 packaging/tarball/install.sh   "${GUI_DIR}/install.sh"
install -m755 packaging/tarball/uninstall.sh "${GUI_DIR}/uninstall.sh"

(
  cd "${OUT_DIR}"
  tar -czf "zeta-${TAG}-linux-x86_64.tar.gz" "zeta-${TAG}-linux-x86_64"
  tar -czf "zeta-gui-${TAG}-linux-x86_64.tar.gz" "zeta-gui-${TAG}-linux-x86_64"
  sha256sum "zeta-${TAG}-linux-x86_64.tar.gz" "zeta-gui-${TAG}-linux-x86_64.tar.gz" > SHA256SUMS
  cat SHA256SUMS
)
