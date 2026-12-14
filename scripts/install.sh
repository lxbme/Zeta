#!/usr/bin/env bash
# Zeta IME One-Line Installer for Linux Wayland
# https://zetatype.com  |  https://github.com/lxbme/Zeta
#
# Usage:
#   curl -fsSL https://zetatype.com/install.sh | bash
#   curl -fsSL https://zetatype.com/install.sh | bash -s -- [OPTIONS]
#   curl -fsSL https://zetatype.com/install-nightly.sh | bash

set -euo pipefail

ZETA_INSTALL_TMP_DIR=""
cleanup_tmp_dir() {
  if [[ -n "${ZETA_INSTALL_TMP_DIR:-}" && -d "${ZETA_INSTALL_TMP_DIR}" ]]; then
    rm -rf "${ZETA_INSTALL_TMP_DIR}"
  fi
}

main() {
  local ZETA_REPO="${ZETA_REPO:-lxbme/Zeta}"
  local ZETA_VERSION="${ZETA_VERSION:-}"
  local ZETA_PREFIX="${ZETA_PREFIX:-${HOME}/.local}"
  local ZETA_MIRROR="${ZETA_MIRROR:-}"

  local GUI_MODE="auto"       # auto | with | none
  local FETCH_DICT=1
  local FORCE_DICT=0
  local INSTALL_LLM=0
  local LLM_MODEL="${ZETA_LLM_MODEL:-qwen3-1.7b-q4}"
  local START_SERVICES=1
  local INSTALL_DEPS=0
  local DO_UNINSTALL=0
  local DRY_RUN=0

  local USE_COLOR=0
  if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
    USE_COLOR=1
  fi

  local C_RESET="" C_BOLD="" C_DIM="" C_BLUE="" C_GREEN="" C_YELLOW="" C_RED=""
  if [[ "${USE_COLOR}" -eq 1 ]]; then
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_DIM=$'\033[2m'
    C_BLUE=$'\033[34m'
    C_GREEN=$'\033[32m'
    C_YELLOW=$'\033[33m'
    C_RED=$'\033[31m'
  fi

  info() { printf '%s==>%s %s\n' "${C_BLUE}${C_BOLD}" "${C_RESET}" "$*"; }
  ok()   { printf '%s[OK]%s %s\n' "${C_GREEN}${C_BOLD}" "${C_RESET}" "$*"; }
  warn() { printf '%s[WARN]%s %s\n' "${C_YELLOW}${C_BOLD}" "${C_RESET}" "$*" >&2; }
  err()  { printf '%s[ERR]%s %s\n' "${C_RED}${C_BOLD}" "${C_RESET}" "$*" >&2; }
  die()  { err "$*"; exit 1; }

  usage() {
    cat <<'EOF'
Zeta IME Installer (Linux Wayland)

Usage:
  curl -fsSL https://zetatype.com/install.sh | bash
  curl -fsSL https://zetatype.com/install.sh | bash -s -- [OPTIONS]
  curl -fsSL https://zetatype.com/install-nightly.sh | bash

Options:
  --core-only, --no-gui   Install core IME only (zero WebKit dependency)
  --with-gui              Require installing zeta-gui Desktop Control Center
  --prefix <dir>          Install prefix (default: ~/.local; use /usr/local for system-wide)
  --version <tag>         Install a specific release tag (e.g. v0.1.1 or nightly; default: latest)
  --nightly               Install the latest daily nightly build from main (same as --version nightly)
  --mirror <url>          GitHub download mirror prefix (e.g. https://ghfast.top)
  --no-dict               Skip downloading rime-ice + wanxiang Chinese dictionaries
  --force-dict            Re-download dictionaries even if already present
  --with-llm              Also install managed llama-server runtime & local model
  --llm-model <id>        Model id for --with-llm (default: qwen3-1.7b-q4)
  --no-start              Install files without starting systemd user services
  --install-deps          Auto-install missing system libraries via sudo package manager
  --uninstall             Uninstall Zeta binaries, units, and desktop entries (keeps user data)
  --dry-run               Print planned actions and run environment checks without modifying files
  -h, --help              Show this help message

Environment variables:
  ZETA_VERSION            Same as --version
  ZETA_PREFIX             Same as --prefix
  ZETA_MIRROR             Same as --mirror
  ZETA_LLM_MODEL          Same as --llm-model
  ZETA_REPO               Override GitHub repository (default: lxbme/Zeta)
EOF
  }

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --core-only|--no-gui)
        GUI_MODE="none"
        shift
        ;;
      --with-gui)
        GUI_MODE="with"
        shift
        ;;
      --prefix)
        [[ $# -ge 2 ]] || die "--prefix requires a directory argument"
        ZETA_PREFIX="$2"
        shift 2
        ;;
      --version)
        [[ $# -ge 2 ]] || die "--version requires a tag argument (e.g. v0.1.1)"
        ZETA_VERSION="$2"
        shift 2
        ;;
      --nightly)
        ZETA_VERSION="nightly"
        shift
        ;;
      --mirror)
        [[ $# -ge 2 ]] || die "--mirror requires a URL prefix argument"
        ZETA_MIRROR="$2"
        shift 2
        ;;
      --no-dict)
        FETCH_DICT=0
        shift
        ;;
      --with-dict)
        FETCH_DICT=1
        shift
        ;;
      --force-dict)
        FETCH_DICT=1
        FORCE_DICT=1
        shift
        ;;
      --with-llm)
        INSTALL_LLM=1
        shift
        ;;
      --llm-model)
        [[ $# -ge 2 ]] || die "--llm-model requires a model id argument"
        LLM_MODEL="$2"
        shift 2
        ;;
      --no-start)
        START_SERVICES=0
        shift
        ;;
      --install-deps)
        INSTALL_DEPS=1
        shift
        ;;
      --uninstall)
        DO_UNINSTALL=1
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        err "Unknown option: $1"
        usage >&2
        exit 1
        ;;
    esac
  done

  # Normalize prefix (strip trailing slash unless root "/")
  if [[ "${ZETA_PREFIX}" != "/" ]]; then
    ZETA_PREFIX="${ZETA_PREFIX%/}"
  fi

  local BINDIR="${ZETA_PREFIX}/bin"
  local SHAREDIR="${ZETA_PREFIX}/share"
  local SYSTEMD_USER_DIR
  local TOUCH_SYSTEMD=0
  if [[ "${ZETA_PREFIX}" == "${HOME}/.local" ]]; then
    SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
    TOUCH_SYSTEMD=1
  elif [[ "${ZETA_PREFIX}" == "/usr/local" ]]; then
    SYSTEMD_USER_DIR="${ZETA_PREFIX}/lib/systemd/user"
    TOUCH_SYSTEMD=1
  else
    SYSTEMD_USER_DIR="${ZETA_PREFIX}/lib/systemd/user"
  fi

  # Determine whether writing into ZETA_PREFIX requires sudo
  local SUDO=""
  needs_sudo_for_prefix() {
    if [[ "${EUID}" -eq 0 ]]; then
      return 1
    fi
    local probe="${ZETA_PREFIX}"
    while [[ ! -e "${probe}" && "${probe}" != "/" ]]; do
      probe="$(dirname "${probe}")"
    done
    [[ ! -w "${probe}" ]]
  }

  run_as_install_owner() {
    if [[ -n "${SUDO}" ]]; then
      "${SUDO}" "$@"
    else
      "$@"
    fi
  }

  if needs_sudo_for_prefix; then
    if command -v sudo >/dev/null 2>&1; then
      SUDO="sudo"
    else
      die "Cannot write to ${ZETA_PREFIX} without root privileges (sudo not found)."
    fi
  fi

  # ---------------------------------------------------------------------------
  # Uninstall mode
  # ---------------------------------------------------------------------------
  if [[ "${DO_UNINSTALL}" -eq 1 ]]; then
    info "Uninstalling Zeta from ${ZETA_PREFIX}..."
    if [[ "${DRY_RUN}" -eq 1 ]]; then
      info "[dry-run] Would stop user services and remove Zeta files from ${ZETA_PREFIX}"
      exit 0
    fi
    if [[ "${TOUCH_SYSTEMD}" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
      systemctl --user disable --now zeta-wayland.service zeta-daemon.service 2>/dev/null || true
    fi
    run_as_install_owner rm -f \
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
    run_as_install_owner rmdir "${SHAREDIR}/zeta" 2>/dev/null || true
    if [[ "${TOUCH_SYSTEMD}" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
      systemctl --user daemon-reload 2>/dev/null || true
    fi
    ok "Uninstalled Zeta binaries, systemd units, and desktop entries from ${ZETA_PREFIX}."
    printf '    User configuration (~/.config/zeta) and data (~/.local/share/zeta) were preserved.\n'
    exit 0
  fi

  # ---------------------------------------------------------------------------
  # Step 1: Platform, architecture, session & tooling checks
  # ---------------------------------------------------------------------------
  info "Checking environment..."

  local OS ARCH
  OS="$(uname -s)"
  ARCH="$(uname -m)"

  if [[ "${OS}" != "Linux" ]]; then
    die "Zeta prebuilt installer currently supports Linux Wayland only (detected: ${OS}). Native Windows (TSF) and macOS (IMKit) shells are on the roadmap: https://github.com/${ZETA_REPO}/blob/main/docs/roadmap.md"
  fi

  case "${ARCH}" in
    x86_64|amd64)
      ARCH="x86_64"
      ;;
    aarch64|arm64)
      die "Prebuilt release tarballs currently ship for linux-x86_64 only (detected: ${ARCH}). On aarch64, build from source with \`cargo build --release\` or on Arch Linux run \`makepkg -si\` in packaging/arch/."
      ;;
    *)
      die "Unsupported CPU architecture: ${ARCH} (prebuilt binaries require x86_64)."
      ;;
  esac

  local DOWNLOADER=""
  if command -v curl >/dev/null 2>&1; then
    DOWNLOADER="curl"
  elif command -v wget >/dev/null 2>&1; then
    DOWNLOADER="wget"
  else
    die "Neither curl nor wget is installed. Please install curl and retry."
  fi

  command -v tar >/dev/null 2>&1 || die "tar is required but not found in PATH."
  command -v sha256sum >/dev/null 2>&1 || die "sha256sum is required but not found in PATH."

  if [[ -z "${WAYLAND_DISPLAY:-}" && "${XDG_SESSION_TYPE:-}" != "wayland" ]]; then
    warn "Wayland session not detected (WAYLAND_DISPLAY is empty, XDG_SESSION_TYPE=${XDG_SESSION_TYPE:-unknown})."
    warn "Zeta is a native Wayland IME (zwp_input_method_v2) and does not run under X11."
  fi

  # Check glibc version (prebuilt GitHub Releases are compiled on Ubuntu 24.04 / glibc 2.39)
  if command -v ldd >/dev/null 2>&1; then
    local glibc_ver=""
    glibc_ver="$(ldd --version 2>/dev/null | head -n1 | grep -Eo '[0-9]+\.[0-9]+$' || true)"
    if [[ -n "${glibc_ver}" ]]; then
      local glibc_major="${glibc_ver%%.*}"
      local glibc_minor="${glibc_ver#*.}"
      if (( glibc_major < 2 || (glibc_major == 2 && glibc_minor < 39) )); then
        warn "Detected glibc ${glibc_ver}; prebuilt binaries are built on Ubuntu 24.04 (glibc 2.39) and may fail to start on older distros. If so, build from source: https://github.com/${ZETA_REPO}#building-from-source"
      fi
    fi
  fi

  # Warn about conflicting system-wide install (e.g. Arch pacman zeta-ime)
  if [[ "${ZETA_PREFIX}" == "${HOME}/.local" && -x "/usr/bin/zeta-daemon" ]]; then
    warn "Detected existing system-wide /usr/bin/zeta-daemon (e.g. installed via pacman/makepkg)."
    warn "Installing into ~/.local may shadow or conflict with the system package."
    warn "On Arch Linux, prefer updating via \`makepkg -p PKGBUILD-bin -si\` in packaging/arch/."
  fi

  # ---------------------------------------------------------------------------
  # Step 2: Distro detection & shared library dependency check
  # ---------------------------------------------------------------------------
  local DISTRO_FAMILY="unknown"
  if [[ -r /etc/os-release ]]; then
    local os_id="" os_id_like=""
    # shellcheck disable=SC1091
    os_id="$(. /etc/os-release && printf '%s' "${ID:-}")"
    # shellcheck disable=SC1091
    os_id_like="$(. /etc/os-release && printf '%s' "${ID_LIKE:-}")"
    local os_tokens=" ${os_id} ${os_id_like} "
    if [[ "${os_tokens}" == *" arch "* || "${os_tokens}" == *" cachyos "* || "${os_tokens}" == *" endeavouros "* || "${os_tokens}" == *" manjaro "* ]]; then
      DISTRO_FAMILY="arch"
    elif [[ "${os_tokens}" == *" debian "* || "${os_tokens}" == *" ubuntu "* ]]; then
      DISTRO_FAMILY="debian"
    elif [[ "${os_tokens}" == *" fedora "* || "${os_tokens}" == *" rhel "* || "${os_tokens}" == *" centos "* ]]; then
      DISTRO_FAMILY="fedora"
    elif [[ "${os_tokens}" == *" suse "* || "${os_tokens}" == *" opensuse"* ]]; then
      DISTRO_FAMILY="suse"
    elif [[ "${os_tokens}" == *" nixos "* ]]; then
      DISTRO_FAMILY="nixos"
    fi
  fi

  local LDCONFIG_BIN=""
  if command -v ldconfig >/dev/null 2>&1; then
    LDCONFIG_BIN="ldconfig"
  elif [[ -x /sbin/ldconfig ]]; then
    LDCONFIG_BIN="/sbin/ldconfig"
  elif [[ -x /usr/sbin/ldconfig ]]; then
    LDCONFIG_BIN="/usr/sbin/ldconfig"
  fi

  local LDCONFIG_CACHE=""
  refresh_ldconfig_cache() {
    if [[ -n "${LDCONFIG_BIN}" ]]; then
      LDCONFIG_CACHE="$("${LDCONFIG_BIN}" -p 2>/dev/null || true)"
    else
      LDCONFIG_CACHE=""
    fi
  }

  has_shared_lib() {
    local soname="$1"
    if [[ -n "${LDCONFIG_CACHE}" ]]; then
      grep -Fq "${soname}" <<<"${LDCONFIG_CACHE}" && return 0
    fi
    local dir
    for dir in /usr/lib /usr/lib64 /usr/lib/x86_64-linux-gnu /lib/x86_64-linux-gnu /usr/local/lib; do
      if [[ -e "${dir}/${soname}" ]]; then
        return 0
      fi
    done
    return 1
  }

  distro_install_cmd() {
    local scope="$1" # core | gui | both
    case "${DISTRO_FAMILY}" in
      arch)
        case "${scope}" in
          core) printf 'sudo pacman -S --needed librime libxkbcommon wayland cairo pango' ;;
          gui)  printf 'sudo pacman -S --needed webkit2gtk-4.1 gtk3' ;;
          both) printf 'sudo pacman -S --needed librime libxkbcommon wayland cairo pango webkit2gtk-4.1 gtk3' ;;
        esac
        ;;
      debian)
        case "${scope}" in
          core) printf 'sudo apt-get update && sudo apt-get install -y librime1 libxkbcommon0 libwayland-client0 libcairo2 libpango-1.0-0' ;;
          gui)  printf 'sudo apt-get update && sudo apt-get install -y libwebkit2gtk-4.1-0 libgtk-3-0' ;;
          both) printf 'sudo apt-get update && sudo apt-get install -y librime1 libxkbcommon0 libwayland-client0 libcairo2 libpango-1.0-0 libwebkit2gtk-4.1-0 libgtk-3-0' ;;
        esac
        ;;
      fedora)
        case "${scope}" in
          core) printf 'sudo dnf install -y librime libxkbcommon wayland-libs cairo pango' ;;
          gui)  printf 'sudo dnf install -y webkit2gtk4.1 gtk3' ;;
          both) printf 'sudo dnf install -y librime libxkbcommon wayland-libs cairo pango webkit2gtk4.1 gtk3' ;;
        esac
        ;;
      suse)
        case "${scope}" in
          core) printf 'sudo zypper install -y librime1 libxkbcommon0 libwayland-client0 libcairo2 libpango-1_0-0' ;;
          gui)  printf 'sudo zypper install -y libwebkit2gtk-4_1-0 libgtk-3-0' ;;
          both) printf 'sudo zypper install -y librime1 libxkbcommon0 libwayland-client0 libcairo2 libpango-1_0-0 libwebkit2gtk-4_1-0 libgtk-3-0' ;;
        esac
        ;;
      *)
        printf ''
        ;;
    esac
  }

  install_distro_deps() {
    local scope="$1"
    local cmd=""
    cmd="$(distro_install_cmd "${scope}")"
    if [[ -z "${cmd}" ]]; then
      die "Automatic dependency installation is not supported for your distribution (${DISTRO_FAMILY}). Please install the missing libraries manually."
    fi
    info "Installing system runtime libraries (${scope}): ${cmd}"
    if [[ "${DRY_RUN}" -eq 1 ]]; then
      return 0
    fi
    if [[ "${EUID}" -eq 0 ]]; then
      # Strip leading "sudo " when already root
      bash -c "${cmd//sudo /}"
    else
      bash -c "${cmd}"
    fi
    refresh_ldconfig_cache
  }

  check_missing_libs() {
    local -n out_arr="$1"
    shift
    out_arr=()
    local lib
    for lib in "$@"; do
      if ! has_shared_lib "${lib}"; then
        out_arr+=("${lib}")
      fi
    done
  }

  refresh_ldconfig_cache

  local CORE_LIBS=(
    "librime.so.1"
    "libxkbcommon.so.0"
    "libwayland-client.so.0"
    "libcairo.so.2"
    "libpango-1.0.so.0"
  )
  local GUI_LIBS=(
    "libwebkit2gtk-4.1.so.0"
    "libgtk-3.so.0"
  )

  local MISSING_CORE=()
  local MISSING_GUI=()
  check_missing_libs MISSING_CORE "${CORE_LIBS[@]}"

  if [[ "${#MISSING_CORE[@]}" -gt 0 ]]; then
    if [[ "${INSTALL_DEPS}" -eq 1 ]]; then
      install_distro_deps "core"
      if [[ "${DRY_RUN}" -eq 0 ]]; then
        check_missing_libs MISSING_CORE "${CORE_LIBS[@]}"
      fi
    fi
  fi

  if [[ "${#MISSING_CORE[@]}" -gt 0 ]]; then
    err "Missing required core runtime libraries: ${MISSING_CORE[*]}"
    local hint_cmd
    hint_cmd="$(distro_install_cmd "core")"
    if [[ -n "${hint_cmd}" ]]; then
      printf '    Install them with:\n      %s\n' "${hint_cmd}" >&2
      printf '    Or re-run this installer with --install-deps.\n' >&2
    elif [[ "${DISTRO_FAMILY}" == "nixos" ]]; then
      printf '    On NixOS, dynamically linked release binaries require nix-ld or building via Nix.\n' >&2
    else
      printf '    Please install librime, libxkbcommon, wayland, cairo, and pango via your package manager.\n' >&2
    fi
    if [[ "${DRY_RUN}" -eq 0 ]]; then
      exit 1
    fi
  else
    ok "Core runtime libraries present (librime, wayland, xkbcommon, cairo, pango)."
  fi

  local INSTALL_GUI=0
  if [[ "${GUI_MODE}" == "none" ]]; then
    INSTALL_GUI=0
    info "Skipping zeta-gui (--core-only)."
  else
    check_missing_libs MISSING_GUI "${GUI_LIBS[@]}"
    if [[ "${#MISSING_GUI[@]}" -gt 0 && "${INSTALL_DEPS}" -eq 1 ]]; then
      install_distro_deps "gui"
      if [[ "${DRY_RUN}" -eq 0 ]]; then
        check_missing_libs MISSING_GUI "${GUI_LIBS[@]}"
      fi
    fi

    if [[ "${#MISSING_GUI[@]}" -eq 0 ]]; then
      INSTALL_GUI=1
      ok "GUI runtime libraries present (webkit2gtk-4.1, gtk3); will install zeta-gui."
    elif [[ "${GUI_MODE}" == "auto" ]]; then
      INSTALL_GUI=0
      warn "GUI runtime libraries missing (${MISSING_GUI[*]}). Falling back to core-only install."
      local gui_hint
      gui_hint="$(distro_install_cmd "gui")"
      if [[ -n "${gui_hint}" ]]; then
        warn "To add zeta-gui later, install deps and re-run with --with-gui:"
        printf '      %s\n' "${gui_hint}" >&2
      fi
    else
      err "Missing GUI runtime libraries required by --with-gui: ${MISSING_GUI[*]}"
      local gui_hint
      gui_hint="$(distro_install_cmd "gui")"
      if [[ -n "${gui_hint}" ]]; then
        printf '    Install them with:\n      %s\n' "${gui_hint}" >&2
        printf '    Or re-run with --install-deps --with-gui, or skip GUI via --core-only.\n' >&2
      fi
      if [[ "${DRY_RUN}" -eq 0 ]]; then
        exit 1
      fi
    fi
  fi

  # ---------------------------------------------------------------------------
  # Step 3: Resolve release version (rate-limit free via /releases/latest redirect)
  # ---------------------------------------------------------------------------
  apply_mirror() {
    local url="$1"
    if [[ -n "${ZETA_MIRROR}" ]]; then
      printf '%s/%s' "${ZETA_MIRROR%/}" "${url}"
    else
      printf '%s' "${url}"
    fi
  }

  http_download() {
    local url="$1"
    local dest="$2"
    if [[ "${DOWNLOADER}" == "curl" ]]; then
      if [[ -t 2 ]]; then
        curl -fSL --progress-bar --retry 3 --retry-delay 1 -o "${dest}" "${url}"
      else
        curl -fsSL --retry 3 --retry-delay 1 -o "${dest}" "${url}"
      fi
    else
      wget -q --tries=3 -O "${dest}" "${url}"
    fi
  }

  resolve_latest_version() {
    local latest_url="https://github.com/${ZETA_REPO}/releases/latest"
    local effective_url="" tag=""

    # 1. Try redirect header directly (avoids GitHub API 60 req/hr rate limit)
    if [[ "${DOWNLOADER}" == "curl" ]]; then
      effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "${latest_url}" 2>/dev/null || true)"
      if [[ -z "${effective_url}" && -n "${ZETA_MIRROR}" ]]; then
        effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$(apply_mirror "${latest_url}")" 2>/dev/null || true)"
      fi
    else
      effective_url="$(wget --spider -S --max-redirect=5 "${latest_url}" 2>&1 | awk '/^[[:space:]]*Location:/ { loc=$2 } END { print loc }' | tr -d '\r' || true)"
    fi

    if [[ "${effective_url}" == *"/releases/tag/"* ]]; then
      tag="${effective_url##*/releases/tag/}"
      tag="${tag%%[?#]*}"
      tag="${tag//$'\r'/}"
      tag="${tag//$'\n'/}"
    fi

    # 2. Fallback to GitHub Releases API if redirect inspection didn't yield a tag
    if [[ -z "${tag}" ]]; then
      local api_url="https://api.github.com/repos/${ZETA_REPO}/releases/latest"
      local api_body=""
      if [[ "${DOWNLOADER}" == "curl" ]]; then
        api_body="$(curl -fsSL "${api_url}" 2>/dev/null || true)"
      else
        api_body="$(wget -qO- "${api_url}" 2>/dev/null || true)"
      fi
      tag="$(printf '%s' "${api_body}" | grep -Eo '"tag_name"[[:space:]]*:[[:space:]]*"[^"]+"' | head -n1 | sed -E 's/.*"([^"]+)"$/\1/' || true)"
    fi

    if [[ -z "${tag}" || ! "${tag}" =~ ^v?[0-9A-Za-z._-]+$ ]]; then
      die "Failed to resolve the latest Zeta release version. Specify one manually with --version v0.1.1 or configure --mirror."
    fi
    printf '%s' "${tag}"
  }

  if [[ -z "${ZETA_VERSION}" ]]; then
    info "Resolving latest Zeta release..."
    ZETA_VERSION="$(resolve_latest_version)"
  elif [[ "${ZETA_VERSION}" =~ ^[0-9] ]]; then
    ZETA_VERSION="v${ZETA_VERSION}"
  fi
  if [[ "${ZETA_VERSION}" == "nightly" ]]; then
    warn "Installing Zeta nightly prerelease (daily build from main)."
    warn "Switch back to stable anytime: curl -fsSL https://zetatype.com/install.sh | bash"
  fi
  ok "Target release: ${ZETA_VERSION}"

  # ---------------------------------------------------------------------------
  # Dry-run summary exit
  # ---------------------------------------------------------------------------
  local CORE_TAR="zeta-${ZETA_VERSION}-linux-${ARCH}.tar.gz"
  local GUI_TAR="zeta-gui-${ZETA_VERSION}-linux-${ARCH}.tar.gz"
  local BASE_RELEASE_URL="https://github.com/${ZETA_REPO}/releases/download/${ZETA_VERSION}"

  if [[ "${DRY_RUN}" -eq 1 ]]; then
    info "Dry-run plan:"
    printf '  - Release:     %s (%s)\n' "${ZETA_VERSION}" "${ARCH}"
    printf '  - Prefix:      %s (systemd dir: %s)\n' "${ZETA_PREFIX}" "${SYSTEMD_USER_DIR}"
    printf '  - Core tarball:%s\n' " $(apply_mirror "${BASE_RELEASE_URL}/${CORE_TAR}")"
    if [[ "${INSTALL_GUI}" -eq 1 ]]; then
      printf '  - GUI tarball: %s\n' "$(apply_mirror "${BASE_RELEASE_URL}/${GUI_TAR}")"
    else
      printf '  - GUI tarball: skipped\n'
    fi
    printf '  - Init & dict: fetch_dict=%s (force=%s)\n' "${FETCH_DICT}" "${FORCE_DICT}"
    printf '  - Local LLM:   install_llm=%s (model=%s)\n' "${INSTALL_LLM}" "${LLM_MODEL}"
    printf '  - Services:    start_services=%s\n' "${START_SERVICES}"
    ok "Dry-run complete. No files were modified."
    exit 0
  fi

  # ---------------------------------------------------------------------------
  # Step 4: Download, verify SHA256SUMS, and install atomically
  # ---------------------------------------------------------------------------
  ZETA_INSTALL_TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/zeta-install.XXXXXX")"
  local TMP_DIR="${ZETA_INSTALL_TMP_DIR}"
  trap cleanup_tmp_dir EXIT

  info "Downloading release checksums & archives..."
  http_download "$(apply_mirror "${BASE_RELEASE_URL}/SHA256SUMS")" "${TMP_DIR}/SHA256SUMS"
  http_download "$(apply_mirror "${BASE_RELEASE_URL}/${CORE_TAR}")" "${TMP_DIR}/${CORE_TAR}"
  if [[ "${INSTALL_GUI}" -eq 1 ]]; then
    http_download "$(apply_mirror "${BASE_RELEASE_URL}/${GUI_TAR}")" "${TMP_DIR}/${GUI_TAR}"
  fi

  info "Verifying SHA-256 checksums..."
  local verify_list="${TMP_DIR}/SHA256SUMS.verify"
  : > "${verify_list}"
  local archives=("${CORE_TAR}")
  if [[ "${INSTALL_GUI}" -eq 1 ]]; then
    archives+=("${GUI_TAR}")
  fi
  local archive
  for archive in "${archives[@]}"; do
    local line=""
    line="$(grep -E "[[:space:]]\*?${archive}$" "${TMP_DIR}/SHA256SUMS" || true)"
    [[ -n "${line}" ]] || die "Checksum entry for ${archive} not found in SHA256SUMS."
    printf '%s\n' "${line}" >> "${verify_list}"
  done
  (cd "${TMP_DIR}" && sha256sum -c "${verify_list}")
  ok "SHA-256 verification passed."

  tar -xzf "${TMP_DIR}/${CORE_TAR}" -C "${TMP_DIR}"
  local CORE_DIR="${TMP_DIR}/zeta-${ZETA_VERSION}-linux-${ARCH}"
  [[ -d "${CORE_DIR}" ]] || die "Unexpected tarball structure: missing ${CORE_DIR}"

  local GUI_DIR=""
  if [[ "${INSTALL_GUI}" -eq 1 ]]; then
    tar -xzf "${TMP_DIR}/${GUI_TAR}" -C "${TMP_DIR}"
    GUI_DIR="${TMP_DIR}/zeta-gui-${ZETA_VERSION}-linux-${ARCH}"
    [[ -d "${GUI_DIR}" ]] || die "Unexpected GUI tarball structure: missing ${GUI_DIR}"
  fi

  # Detect running services for clean upgrade handling (only for active systemd prefixes)
  local HAS_SYSTEMD_USER=0
  local WAS_DAEMON_ACTIVE=0
  local WAS_WAYLAND_ACTIVE=0
  if [[ "${TOUCH_SYSTEMD}" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && [[ "${EUID}" -ne 0 ]]; then
    if systemctl --user show-environment >/dev/null 2>&1; then
      HAS_SYSTEMD_USER=1
      if systemctl --user is-active --quiet zeta-daemon.service; then
        WAS_DAEMON_ACTIVE=1
      fi
      if systemctl --user is-active --quiet zeta-wayland.service; then
        WAS_WAYLAND_ACTIVE=1
      fi
    fi
  fi

  info "Installing Zeta into ${ZETA_PREFIX}..."
  run_as_install_owner mkdir -p "${BINDIR}" "${SYSTEMD_USER_DIR}" "${SHAREDIR}/zeta"

  local bin
  for bin in zeta-daemon zeta-wayland zeta-cli; do
    run_as_install_owner install -m755 "${CORE_DIR}/bin/${bin}" "${BINDIR}/${bin}"
  done

  local unit
  for unit in zeta-daemon.service zeta-wayland.service; do
    if [[ -f "${CORE_DIR}/systemd/${unit}" ]]; then
      sed "s|@BINDIR@|${BINDIR}|g" "${CORE_DIR}/systemd/${unit}" > "${TMP_DIR}/${unit}"
      if [[ "${unit}" == "zeta-daemon.service" ]] && ! grep -q '^EnvironmentFile=' "${TMP_DIR}/${unit}"; then
        sed -i '/^\[Service\]$/a EnvironmentFile=-%h/.config/zeta/secrets.env' "${TMP_DIR}/${unit}"
      fi
      run_as_install_owner install -m644 "${TMP_DIR}/${unit}" "${SYSTEMD_USER_DIR}/${unit}"
    fi
  done

  local cfg
  for cfg in config.example.toml theme.example.toml; do
    if [[ -f "${CORE_DIR}/share/zeta/${cfg}" ]]; then
      run_as_install_owner install -m644 "${CORE_DIR}/share/zeta/${cfg}" "${SHAREDIR}/zeta/${cfg}"
    fi
  done

  if [[ "${INSTALL_GUI}" -eq 1 ]]; then
    run_as_install_owner install -m755 "${GUI_DIR}/bin/zeta-gui" "${BINDIR}/zeta-gui"
    if [[ -f "${GUI_DIR}/share/applications/dev.zeta.ime.desktop" ]]; then
      run_as_install_owner mkdir -p "${SHAREDIR}/applications"
      sed "s|^Exec=zeta-gui$|Exec=${BINDIR}/zeta-gui|" \
        "${GUI_DIR}/share/applications/dev.zeta.ime.desktop" > "${TMP_DIR}/dev.zeta.ime.desktop"
      run_as_install_owner install -m644 "${TMP_DIR}/dev.zeta.ime.desktop" \
        "${SHAREDIR}/applications/dev.zeta.ime.desktop"
    fi
    local sz icon_src
    for sz in 32x32 128x128 256x256; do
      icon_src="${GUI_DIR}/share/icons/hicolor/${sz}/apps/zeta.png"
      if [[ -f "${icon_src}" ]]; then
        run_as_install_owner mkdir -p "${SHAREDIR}/icons/hicolor/${sz}/apps"
        run_as_install_owner install -m644 "${icon_src}" "${SHAREDIR}/icons/hicolor/${sz}/apps/zeta.png"
      fi
    done
    if command -v update-desktop-database >/dev/null 2>&1; then
      run_as_install_owner update-desktop-database "${SHAREDIR}/applications" 2>/dev/null || true
    fi
  fi

  if [[ "${HAS_SYSTEMD_USER}" -eq 1 ]]; then
    systemctl --user daemon-reload || true
  fi
  ok "Installed Zeta ${ZETA_VERSION} into ${ZETA_PREFIX}."

  # ---------------------------------------------------------------------------
  # Step 5: PATH check
  # ---------------------------------------------------------------------------
  local PATH_MISSING=0
  case ":${PATH}:" in
    *":${BINDIR}:"*) ;;
    *)
      PATH_MISSING=1
      warn "${BINDIR} is not currently in your PATH."
      ;;
  esac

  # ---------------------------------------------------------------------------
  # Step 6: Initialize user configuration (idempotent)
  # ---------------------------------------------------------------------------
  if [[ "${EUID}" -eq 0 ]]; then
    warn "Running as root; skipping user-level init, dictionary download, and systemd --user setup."
    printf '    Switch to your normal user and run:\n'
    printf '      zeta-cli init\n'
    printf '      systemctl --user enable --now zeta-daemon.service zeta-wayland.service\n'
    printf '      zeta-cli init --fetch-dict && systemctl --user restart zeta-daemon.service\n'
    exit 0
  fi

  info "Initializing user configuration..."
  "${BINDIR}/zeta-cli" init

  # ---------------------------------------------------------------------------
  # Step 7: Detect competing Wayland IMEs, start services, fetch dictionary
  # ---------------------------------------------------------------------------
  local COMPETING_IMES=()
  if command -v pgrep >/dev/null 2>&1; then
    if pgrep -x fcitx5 >/dev/null 2>&1; then
      COMPETING_IMES+=("fcitx5")
    fi
    if pgrep -x ibus-daemon >/dev/null 2>&1; then
      COMPETING_IMES+=("ibus-daemon")
    fi
  fi

  local DAEMON_STARTED=0
  local WAYLAND_STARTED=0
  local NEED_DICT_FETCH=0

  if [[ "${FETCH_DICT}" -eq 1 ]]; then
    local rime_dir="${XDG_DATA_HOME:-${HOME}/.local/share}/zeta/rime-ice"
    if [[ "${FORCE_DICT}" -eq 1 || ! -f "${rime_dir}/rime_ice.schema.yaml" ]]; then
      NEED_DICT_FETCH=1
    else
      ok "Rime dictionary already present at ${rime_dir} (use --force-dict to re-download)."
    fi
  fi

  wait_for_daemon() {
    local attempts=0
    while (( attempts < 20 )); do
      if "${BINDIR}/zeta-cli" ping >/dev/null 2>&1; then
        return 0
      fi
      sleep 0.25
      attempts=$((attempts + 1))
    done
    return 1
  }

  if [[ "${HAS_SYSTEMD_USER}" -eq 1 && ( "${START_SERVICES}" -eq 1 || "${NEED_DICT_FETCH}" -eq 1 || "${INSTALL_LLM}" -eq 1 ) ]]; then
    if [[ "${START_SERVICES}" -eq 1 ]]; then
      if [[ "${WAS_DAEMON_ACTIVE}" -eq 1 ]]; then
        info "Restarting zeta-daemon.service to load updated binary..."
        systemctl --user restart zeta-daemon.service
      else
        info "Enabling and starting zeta-daemon.service..."
        systemctl --user enable --now zeta-daemon.service
      fi
    else
      info "Starting zeta-daemon.service temporarily for asset setup..."
      systemctl --user start zeta-daemon.service
    fi
    DAEMON_STARTED=1

    if ! wait_for_daemon; then
      warn "zeta-daemon did not respond to ping within 5s; check \`journalctl --user -u zeta-daemon.service\`."
    else
      if [[ "${NEED_DICT_FETCH}" -eq 1 ]]; then
        info "Downloading Chinese dictionaries (rime-ice + wanxiang N-gram)..."
        if "${BINDIR}/zeta-cli" init --fetch-dict; then
          ok "Dictionaries installed. Restarting zeta-daemon to load them..."
          systemctl --user restart zeta-daemon.service
          wait_for_daemon || true
        else
          warn "Dictionary download failed (you can retry later with \`${BINDIR}/zeta-cli init --fetch-dict\`)."
        fi
      fi

      if [[ "${INSTALL_LLM}" -eq 1 ]]; then
        info "Installing managed llama-server runtime and local model (${LLM_MODEL})..."
        if "${BINDIR}/zeta-cli" models install-runtime \
          && "${BINDIR}/zeta-cli" models download "${LLM_MODEL}" \
          && "${BINDIR}/zeta-cli" models use managed --target "${LLM_MODEL}" --persist; then
          ok "Local LLM (${LLM_MODEL}) configured."
        else
          warn "Local LLM setup did not complete; retry via \`zeta-gui\` or \`zeta-cli models\`."
        fi
      fi
    fi

    if [[ "${START_SERVICES}" -eq 1 ]]; then
      if [[ "${#COMPETING_IMES[@]}" -gt 0 ]]; then
        warn "Detected running competing IME(s): ${COMPETING_IMES[*]}"
        warn "Wayland zwp_input_method_v2 allows only one active IME at a time."
        warn "Skipped starting zeta-wayland.service to avoid protocol contention."
      elif [[ "${WAS_WAYLAND_ACTIVE}" -eq 1 ]]; then
        info "Restarting zeta-wayland.service to load updated binary..."
        systemctl --user restart zeta-wayland.service
        WAYLAND_STARTED=1
      else
        info "Enabling and starting zeta-wayland.service..."
        systemctl --user enable --now zeta-wayland.service
        WAYLAND_STARTED=1
      fi
    else
      # Restore stopped state if user asked for --no-start and daemon wasn't active before
      if [[ "${WAS_DAEMON_ACTIVE}" -eq 0 ]]; then
        systemctl --user stop zeta-daemon.service 2>/dev/null || true
        DAEMON_STARTED=0
      fi
    fi
  elif [[ "${TOUCH_SYSTEMD}" -eq 1 && "${HAS_SYSTEMD_USER}" -eq 0 ]]; then
    warn "systemd --user session is unavailable in this shell; skipped starting services and dictionary fetch."
    warn "Once inside your Wayland session, run:"
    printf '      systemctl --user daemon-reload\n'
    printf '      systemctl --user enable --now zeta-daemon.service zeta-wayland.service\n'
    printf '      %s/zeta-cli init --fetch-dict && systemctl --user restart zeta-daemon.service\n' "${BINDIR}"
  fi

  # ---------------------------------------------------------------------------
  # Step 8: Health check & next-step guidance
  # ---------------------------------------------------------------------------
  if [[ "${DAEMON_STARTED}" -eq 1 ]]; then
    info "Running health check (zeta-cli doctor)..."
    "${BINDIR}/zeta-cli" doctor || true
  fi

  printf '\n%s============================================================%s\n' "${C_DIM}" "${C_RESET}"
  ok "Zeta ${ZETA_VERSION} installation complete!"
  printf '%s============================================================%s\n' "${C_DIM}" "${C_RESET}"

  if [[ "${PATH_MISSING}" -eq 1 ]]; then
    printf '\n%sAdd Zeta to your PATH:%s\n' "${C_BOLD}" "${C_RESET}"
    case "${SHELL:-}" in
      */fish)
        printf '  fish_add_path "%s"\n' "${BINDIR}"
        ;;
      */zsh)
        # shellcheck disable=SC2016
        printf '  echo '\''export PATH="%s:$PATH"'\'' >> ~/.zshrc && source ~/.zshrc\n' "${BINDIR}"
        ;;
      *)
        # shellcheck disable=SC2016
        printf '  echo '\''export PATH="%s:$PATH"'\'' >> ~/.bashrc && source ~/.bashrc\n' "${BINDIR}"
        ;;
    esac
  fi

  if [[ "${#COMPETING_IMES[@]}" -gt 0 ]]; then
    printf '\n%sStop competing IME and activate Zeta Wayland frontend:%s\n' "${C_YELLOW}${C_BOLD}" "${C_RESET}"
    printf '  pkill %s   # (and disable its compositor autostart)\n' "${COMPETING_IMES[*]}"
    printf '  systemctl --user enable --now zeta-wayland.service\n'
  elif [[ "${WAYLAND_STARTED}" -eq 1 ]]; then
    printf '\n%sStatus:%s zeta-daemon & zeta-wayland are enabled and running.\n' "${C_GREEN}${C_BOLD}" "${C_RESET}"
  fi

  printf '\n%sNext steps:%s\n' "${C_BOLD}" "${C_RESET}"
  if [[ "${INSTALL_GUI}" -eq 1 ]]; then
    printf '  • Open the Desktop Control Center (3-step wizard, themes & local AI):\n'
    printf '      %s/zeta-gui\n' "${BINDIR}"
  fi
  if [[ "${INSTALL_LLM}" -eq 0 ]]; then
    printf '  • Optional: enable local L2 AI reranking (Qwen3 1.7B, offline):\n'
    printf '      zeta-cli models install-runtime\n'
    printf '      zeta-cli models download %s\n' "${LLM_MODEL}"
    printf '      zeta-cli models use managed --target %s --persist\n' "${LLM_MODEL}"
  fi
  if [[ "${ZETA_VERSION}" == "nightly" ]]; then
    printf '  • Update nightly or switch back to stable anytime:\n'
    printf '      curl -fsSL https://zetatype.com/install-nightly.sh | bash\n'
    printf '      curl -fsSL https://zetatype.com/install.sh | bash\n'
  fi
  printf '  • Uninstall anytime (keeps ~/.config/zeta & user data):\n'
  printf '      curl -fsSL https://zetatype.com/install.sh | bash -s -- --uninstall\n'
}

main "$@"
