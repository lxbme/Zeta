#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"

usage() {
  cat <<'EOF'
Usage: ./install.sh [--prefix <dir>]

Installs Zeta IME release artifacts (core and/or GUI depending on tarball contents).
Defaults to --prefix ~/.local (no root required). Use --prefix /usr/local for system install.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage
      exit 1
      ;;
  esac
done

BINDIR="${PREFIX}/bin"
SHAREDIR="${PREFIX}/share"
if [[ "${PREFIX}" == "${HOME}/.local" ]]; then
  SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
else
  SYSTEMD_USER_DIR="${PREFIX}/lib/systemd/user"
fi

mkdir -p "${BINDIR}"

installed_core=0
installed_gui=0

for bin in zeta-daemon zeta-wayland zeta-cli; do
  if [[ -f "${SCRIPT_DIR}/bin/${bin}" ]]; then
    install -m755 "${SCRIPT_DIR}/bin/${bin}" "${BINDIR}/${bin}"
    installed_core=1
  fi
done

if [[ -f "${SCRIPT_DIR}/bin/zeta-gui" ]]; then
  install -m755 "${SCRIPT_DIR}/bin/zeta-gui" "${BINDIR}/zeta-gui"
  installed_gui=1
fi

if [[ "${installed_core}" -eq 1 ]]; then
  mkdir -p "${SYSTEMD_USER_DIR}" "${SHAREDIR}/zeta"
  for unit in zeta-daemon.service zeta-wayland.service; do
    if [[ -f "${SCRIPT_DIR}/systemd/${unit}" ]]; then
      sed "s|@BINDIR@|${BINDIR}|g" "${SCRIPT_DIR}/systemd/${unit}" \
        > "${SYSTEMD_USER_DIR}/${unit}"
      chmod 644 "${SYSTEMD_USER_DIR}/${unit}"
    fi
  done
  for cfg in config.example.toml theme.example.toml; do
    if [[ -f "${SCRIPT_DIR}/share/zeta/${cfg}" ]]; then
      install -m644 "${SCRIPT_DIR}/share/zeta/${cfg}" "${SHAREDIR}/zeta/${cfg}"
    fi
  done
fi

if [[ "${installed_gui}" -eq 1 ]]; then
  if [[ -f "${SCRIPT_DIR}/share/applications/dev.zeta.ime.desktop" ]]; then
    mkdir -p "${SHAREDIR}/applications"
    sed "s|^Exec=zeta-gui$|Exec=${BINDIR}/zeta-gui|" \
      "${SCRIPT_DIR}/share/applications/dev.zeta.ime.desktop" \
      > "${SHAREDIR}/applications/dev.zeta.ime.desktop"
    chmod 644 "${SHAREDIR}/applications/dev.zeta.ime.desktop"
  fi
  for sz in 32x32 128x128 256x256; do
    icon_src="${SCRIPT_DIR}/share/icons/hicolor/${sz}/apps/zeta.png"
    if [[ -f "${icon_src}" ]]; then
      mkdir -p "${SHAREDIR}/icons/hicolor/${sz}/apps"
      install -m644 "${icon_src}" "${SHAREDIR}/icons/hicolor/${sz}/apps/zeta.png"
    fi
  done
fi

if command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
  systemctl --user daemon-reload || true
fi

echo "==> Installed Zeta into ${PREFIX}"
if [[ "${installed_core}" -eq 1 ]]; then
  echo "    1. Ensure ${BINDIR} is in your PATH"
  echo "    2. Initialize user config:   ${BINDIR}/zeta-cli init"
  echo "    3. Enable user services:     systemctl --user enable --now zeta-daemon.service zeta-wayland.service"
  echo "    4. Pull rime-ice dictionary: ${BINDIR}/zeta-cli init --fetch-dict"
fi
if [[ "${installed_gui}" -eq 1 ]]; then
  echo "    Launch Control Center GUI:   ${BINDIR}/zeta-gui"
fi
