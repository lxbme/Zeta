#!/usr/bin/env bash
set -euo pipefail

PREFIX="${HOME}/.local"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="$2"
      shift 2
      ;;
    -h|--help)
      echo "Usage: ./uninstall.sh [--prefix <dir>]"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

BINDIR="${PREFIX}/bin"
SHAREDIR="${PREFIX}/share"
TOUCH_SYSTEMD=0
if [[ "${PREFIX}" == "${HOME}/.local" ]]; then
  SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  TOUCH_SYSTEMD=1
elif [[ "${PREFIX}" == "/usr/local" ]]; then
  SYSTEMD_USER_DIR="${PREFIX}/lib/systemd/user"
  TOUCH_SYSTEMD=1
else
  SYSTEMD_USER_DIR="${PREFIX}/lib/systemd/user"
fi

if [[ "${TOUCH_SYSTEMD}" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
  systemctl --user disable --now zeta-wayland.service zeta-daemon.service 2>/dev/null || true
fi

rm -f \
  "${BINDIR}/zeta-daemon" \
  "${BINDIR}/zeta-wayland" \
  "${BINDIR}/zeta-cli" \
  "${BINDIR}/zeta-gui" \
  "${SYSTEMD_USER_DIR}/zeta-daemon.service" \
  "${SYSTEMD_USER_DIR}/zeta-wayland.service" \
  "${SHAREDIR}/applications/dev.zeta.ime.desktop" \
  "${SHAREDIR}/icons/hicolor/32x32/apps/zeta.png" \
  "${SHAREDIR}/icons/hicolor/128x128/apps/zeta.png" \
  "${SHAREDIR}/icons/hicolor/256x256/apps/zeta.png" \
  "${SHAREDIR}/zeta/config.example.toml" \
  "${SHAREDIR}/zeta/theme.example.toml"
rmdir "${SHAREDIR}/zeta" 2>/dev/null || true

if [[ "${TOUCH_SYSTEMD}" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
  systemctl --user daemon-reload || true
fi

echo "==> Uninstalled Zeta binaries and systemd units from ${PREFIX}."
echo "    User configuration (~/.config/zeta) and data (~/.local/share/zeta) were preserved."
