<div align="center">

<img src="brand/launcher/desktop/dark/zeta-256.png" width="96" height="96" alt="Zeta Logo" />

# Zeta

**Stop switching languages. Write code, comments, and Chinese in one continuous flow.**

An LLM-powered, offline-first bilingual Chinese/English IME built for developers on Linux Wayland and Windows x64.

<p>
  <a href="https://zetatype.com/">Website</a> ·
  <a href="README.md"><strong>English</strong></a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="https://github.com/lxbme/Zeta/actions/workflows/ci.yml">
    <img src="https://github.com/lxbme/Zeta/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
  <a href="https://github.com/lxbme/Zeta/releases">
    <img src="https://img.shields.io/github/v/release/lxbme/Zeta?include_prereleases&label=release" alt="Release" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" />
  </a>
  <img src="https://img.shields.io/badge/platform-Linux%20Wayland-orange.svg" alt="Linux Wayland" />
  <img src="https://img.shields.io/badge/platform-Windows%20x64-blue.svg" alt="Windows x64" />
  <img src="https://img.shields.io/badge/rust-2024%20edition-DEA584.svg" alt="Rust 2024" />
</p>

<p>
  <a href="#why-zeta">Why Zeta</a> ·
  <a href="#features">Features</a> ·
  <a href="#privacy-and-offline-first">Privacy</a> ·
  <a href="#how-it-works">Architecture</a> ·
  <a href="#compatibility">Compatibility</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#daily-usage">Shortcuts</a>
</p>

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.png" />
  <img alt="Zeta seamless bilingual code, comment, and chat typing showcase" src="docs/assets/hero-dark.png" width="100%" />
</picture>

</div>

---

## Why Zeta?

Bilingual developers switch input methods hundreds of times a day — toggling between terminal commands, code identifiers, `// comments`, Markdown notes, and chat messages containing inline code like `print("aaa")`.

Zeta flips the traditional IME model on its head with **English-Default Stream-and-Replace (`stream_replace`)**:

- Every keystroke passes through as native English (`<1ms`) with **zero popup interruption**.
- At `Space` or sentence punctuation, Zeta leaves code, commands, URLs, and English untouched — and **replaces Chinese or bilingual mixed spans in-place**.
- It tracks active windows and line syntax automatically, so it works consistently across terminals, editors, browsers, and chat apps **without a single IDE plugin**.

### See It in Action

| Context | What you type (never toggling IME) | What appears | How Zeta handles it |
| :--- | :--- | :--- | :--- |
| **Terminal / Code** | `git commit -m "fix bug"` / `std::vec::Vec` | `git commit -m "fix bug"` / `std::vec::Vec` | **L0** detects terminal & code syntax → `<1ms` raw pass-through, half-width punctuation |
| **Code Comment** | `// dayin aaa de zhi` *(after `print("aaa")`)* | `// 打印 aaa 的值` | Enters bilingual comment mode on `//`, preserves `aaa` from session hotwords |
| **Chat + Inline Code** | `yong print("aaa") shuchu` | `用 print("aaa") 输出` | Inline-expression state machine protects `print("aaa")` from full-width conversion |
| **Unspaced Mixed Input** | `xiufule zhege bug` / `shangchuandaoGithub` | `修复了这个 bug` / `上传到 Github` | **L1** mixed splitter preserves casing and adds optional CJK-Latin spacing |
| **Instant Recovery** | Press `Tab` or `Alt+Backspace` | Cycles homophones / reverts & flips language | 30-min session memory + gentle learning bias (never permanently locks mistakes) |

---

## Features

- **English-Default Stream-and-Replace (`stream_replace`)**
  Type continuously with native English latency and zero visual clutter. Need traditional composition for a specific app? Toggle `preedit_popup` globally or per-app via `stream_fallback_apps`.
- **Zero-Plugin Multi-Compositor Context Awareness**
  Auto-detects active windows on **Hyprland**, **Sway**, **Niri**, and wlroots compositors (`zwlr_foreign_toplevel_manager_v1`) to switch smoothly between code pass-through, comments, Markdown, and chat.
- **Standalone Pure-Rust Wayland Native IME (`zeta-wayland`)**
  Speaks `zwp_input_method_v2` directly with zero Fcitx5/IBus dependency. Features crisp fractional-scale macOS-style Cairo/Pango floating capsules, 5 built-in themes (`macos-light`, `macos-dark`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`), and a Waybar SNI system tray.
- **Self-Hosted Local AI + Optional Cloud Verifier**
  Works fully offline with `librime` (`rime-ice` + `wanxiang` N-gram) and an optional managed `llama-server` sidecar (built-in runtime & GGUF downloader with HuggingFace / `hf-mirror.com` support). Optionally attach an asynchronous sliding-window cloud semantic verifier (`suggest` or `auto_apply`).
- **Desktop Control Center (`zeta-gui`, Optional)**
  On-demand Tauri v2 settings app with a **3-step First-Run Onboarding Wizard**, AI provider & model manager, live **Theme Studio**, custom lexicon & correction memory editor, local latency telemetry dashboard, and one-click health diagnostics.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/capsule-themes-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/capsule-themes-light.png" />
    <img alt="Zeta native fractional-scale floating capsule themes and interactive states" src="docs/assets/capsule-themes-dark.png" width="100%" />
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/control-center-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/control-center-light.png" />
    <img alt="Zeta Desktop Control Center (zeta-gui)" src="docs/assets/control-center-dark.png" width="100%" />
  </picture>
</p>

---

## Privacy and Offline-First

> **Zeta is usable 100% offline.** Cloud models are disabled by default and strictly opt-in.

- **Native Password & PIN Bypass**: Honors Wayland `text-input` `Password` / `Pin` content purposes as a hard L0 pass-through — zero buffering, zero surrounding-text reads, zero LLM calls.
- **Per-App Cloud Deny List**: Password managers (`keepassxc`, `1password`, `bitwarden`) and terminals (`kitty`, `alacritty`, `foot`, `ghostty`, `wezterm`) are blocked from remote/cloud LLM requests by default (`[llm.privacy].cloud_deny_apps`).
- **Secret Pattern Guard**: Automatically blocks prompts matching API keys, tokens, or credentials (`sk-`, `ghp_`, `Bearer `, `password=`, `sudo `, SSH keys) from leaving localhost.
- **Zero-Plaintext Local Telemetry**: `zeta-cli stats` and the GUI dashboard track only latency percentiles, routing counts, and token/cost budgets — never what you typed.
- **Cloud Budget Circuit Breaker**: Built-in daily request and USD soft caps (default `1500 req/day`, `$0.50/day`) with automatic silent fallback to local L0+L1.

---

## How It Works

Zeta decouples real-time Wayland keystroke processing (**Input Plane**) from configuration, model management, and zero-plaintext observability (**Control Plane**) behind a single cross-platform daemon (`zeta-daemon`):

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-pipeline-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-pipeline-light.png" />
    <img alt="Zeta Input Plane and Control Plane architecture diagram" src="docs/assets/architecture-pipeline-dark.png" width="100%" />
  </picture>
</p>

| Layer | Latency | Execution | Responsibility | Offline |
| :--- | :---: | :---: | :--- | :---: |
| **L0 Router** | `< 1ms` | Local · Sync | Window/syntax state machine, code/URL/inline-expr pass-through, Password/PIN privacy bypass | ✅ |
| **L1 Fusion** | `< 15ms` | Local · Sync | `librime` (`rime-ice` + `wanxiang` N-gram), tech/English lexicons, mixed-split synthesis, session hotwords & gentle SQLite memory | ✅ |
| **L2 Fast Rerank** | `~20–35ms` | Local · Async | Managed `llama-server` sidecar (`qwen3-1.7b-q4` / `0.6b`) or Ollama; instant keystroke cancellation | ✅ |
| **L3 Semantic Verifier** | Idle pause | Cloud · Async | Sliding-window context verification (`suggest` with `Alt+Return` or `auto_apply`), strict candidate-pool anti-hallucination guards | Optional |

See [docs/architecture.md](docs/architecture.md) for the full IPC protocol, context state machine, and repository layout.

---

## Compatibility

| Environment | Status | Notes |
| :--- | :---: | :--- |
| **Hyprland** | ✅ Full | Native IPC window tracking + `zwp_input_method_v2` |
| **Sway** | ✅ Full | Native `SWAYSOCK` i3-IPC window tracking + `zwp_input_method_v2` |
| **Niri** | ✅ Full | Native `NIRI_SOCKET` event stream + `zwp_input_method_v2` |
| **Other wlroots compositors** | ✅ Supported | Auto-fallback via `zwlr_foreign_toplevel_manager_v1` |
| **KDE Plasma / GNOME Wayland** | 🟡 Experimental | Input method protocol support varies; dedicated window trackers deferred |
| **X11 / XWayland-only apps** | ❌ Not supported | Pure native Wayland (`zwp_input_method_v2`) by design |
| **Windows x64 (TSF)** | Available | The offline installer includes the native input method, Rime Ice and Control Center. |
| **macOS (InputMethodKit)** | 🗓️ Planned | CI tests shared components on macOS. Native input is planned. |

---

## Quick Start

### Windows x64

Download [`Zeta-Setup.exe`](https://github.com/lxbme/Zeta/releases/latest/download/Zeta-Setup.exe) and run it. The installer works offline and requires no separate Visual C++ runtime installation. When installation finishes, open Control Center to complete setup. Press `Win+Space` to select Zeta.

### Linux Wayland

On Linux, Zeta is split into two lightweight components so headless/minimal users never pull in WebKit:

- **`zeta-ime`** *(core, zero WebKit deps)*: `zeta-daemon`, `zeta-wayland`, `zeta-cli`, systemd user units, example configs.
- **`zeta-ime-gui`** *(optional)*: Tauri v2 Desktop Control Center (`zeta-gui`), `.desktop` launcher, icons.

#### Option 1: One-Line Installer (Recommended)

Automatically verifies system dependencies, downloads the latest `linux-x86_64` release with SHA-256 verification, initializes config, fetches Chinese dictionaries (`rime-ice` + `wanxiang`), and enables systemd user services:

```bash
curl -fsSL https://zetatype.com/install.sh | bash
```

Common options (pass via `| bash -s -- <flags>` or inspect [scripts/install.sh](scripts/install.sh) first):

```bash
# Headless / core only (zero WebKit dependency)
curl -fsSL https://zetatype.com/install.sh | bash -s -- --core-only

# Auto-install missing runtime libraries (pacman / apt / dnf / zypper)
curl -fsSL https://zetatype.com/install.sh | bash -s -- --install-deps

# Use a GitHub download mirror prefix, or uninstall later (keeps ~/.config/zeta & user data)
curl -fsSL https://zetatype.com/install.sh | bash -s -- --mirror https://ghfast.top
curl -fsSL https://zetatype.com/install.sh | bash -s -- --uninstall
```

> **Optional local AI**: launch `zeta-gui` for the 3-step Onboarding Wizard, pass `--with-llm` to `install.sh`, or run the `zeta-cli models` commands below.

#### Option 2: Manual Linux Release Tarball

Download the latest `v0.3.3` tarballs from [GitHub Releases](https://github.com/lxbme/Zeta/releases):

```bash
# 1. Core IME (installs to ~/.local by default; pass --prefix /usr/local for system-wide)
tar -xzf zeta-v0.3.3-linux-x86_64.tar.gz
./zeta-v0.3.3-linux-x86_64/install.sh

# 2. Optional: Desktop Control Center GUI
tar -xzf zeta-gui-v0.3.3-linux-x86_64.tar.gz
./zeta-gui-v0.3.3-linux-x86_64/install.sh
```

> **Runtime dependencies**: `librime`, `libxkbcommon`, `wayland`, `cairo`, `pango` (plus `webkit2gtk-4.1` and `gtk3` if installing `zeta-gui`). To uninstall later, run `./uninstall.sh` from the extracted tarball (your `~/.config/zeta` and user data are preserved).

#### Option 3: Arch Linux (`makepkg` Split Packages)

Split PKGBUILDs are maintained in [packaging/arch/](packaging/arch/) for both prebuilt binaries (`zeta-ime-bin` / `zeta-ime-gui-bin`) and source builds (`zeta-ime` / `zeta-ime-gui`):

> **AUR status**: Publishing to AUR is currently on hold while official AUR new-account registrations are paused. You can build and install the exact same packages locally with `makepkg`:

```bash
git clone https://github.com/lxbme/Zeta.git
cd Zeta/packaging/arch

# Fast: prebuilt binaries from GitHub Releases (x86_64)
makepkg -p PKGBUILD-bin -si

# Or compile from source (x86_64 / aarch64)
makepkg -si
```

#### Manual Enable & First-Run Setup (for Option 2 / 3)

1. **Stop competing Wayland IMEs** (`fcitx5` / `ibus`) so `zeta-wayland` can claim `zwp_input_method_v2`.
2. **Initialize config and start systemd user services**:
   ```bash
   zeta-cli init
   systemctl --user daemon-reload
   systemctl --user enable --now zeta-daemon.service zeta-wayland.service
   ```
3. **Complete dictionary & model setup** — launch **`zeta-gui`** for the guided 3-step Onboarding Wizard, or run via CLI:
   ```bash
   # Pull modern Chinese dictionary (rime-ice + wanxiang N-gram)
   zeta-cli init --fetch-dict
   systemctl --user restart zeta-daemon.service

   # Optional: install built-in llama-server runtime (auto Vulkan/CPU) & recommended local model
   zeta-cli models install-runtime
   zeta-cli models download qwen3-1.7b-q4
   zeta-cli models use managed --target qwen3-1.7b-q4 --persist
   ```
4. **Verify everything is healthy**:
   ```bash
   zeta-cli doctor
   ```

---

## Daily Usage

### Key Shortcuts

Shortcut settings in `~/.config/zeta/config.toml` reload automatically.

| Shortcut | Action |
| :--- | :--- |
| `Space` / Punctuation | In `stream_replace`, keeps English/code untouched and replaces Chinese/mixed spans in-place |
| `Space` in `preedit_popup` | Confirms the highlighted candidate. When you accept consecutive default English words, Zeta puts a space between them. The final confirmation adds no trailing space in ordinary prose. Command fragments such as `make test ` keep their spaces. |
| `Tab` | In `stream_replace`, open local phrase, word and character choices while typing full lowercase pinyin or just after conversion. Selecting a prefix keeps the remaining syllables available. In `preedit_popup`, Tab switches languages. |
| `Shift+Tab` | Open the same manual picker in `preedit_popup` or when the spelling matches an English word. |
| In the picker | Select with `1`–`9` or `Space`, page with `-` / `=`, undo one selection with `Backspace`, or cancel with `Esc`. Only the completed text reaches the editor. |
| `Alt+Backspace` | **Undo & Flip**: reverts the last replacement back to raw ASCII English (or flips language) and records gentle feedback |
| `Alt+Return` | Accepts an asynchronous L3 semantic correction suggestion in-place |
| `Enter` / `Return` | In `preedit_popup`, commits the current spelling exactly as typed. For a literal word followed by a space, type `he`, press `Enter`, then press `Space`. |

For names and rare characters, use `1`–`9` or `Space` to select each character, `-`/`=` to change pages, `Backspace` to go back one syllable, and `Esc` to return to the original pinyin. Use an apostrophe to separate syllables, as in `xi'an`. Zeta commits the whole word after the last selection and remembers it for 30 minutes in the current session.

### Useful CLI Commands

```bash
zeta-cli doctor                           # Health checklist (daemon, Rime, LLM, window tracker)
zeta-cli stats                            # Zero-plaintext latency P50/P99 & routing telemetry
zeta-cli mode stream --persist            # Switch live between stream and popup
zeta-cli semantic suggest --persist       # Switch L3 semantic verifier (suggest | auto | off)
zeta-cli theme preset macos-dark          # Switch capsule theme (macos-light, macos-dark, catppuccin-mocha, catppuccin-latte, tokyo-night)
zeta-cli models list                      # Inspect local GGUF catalog, runtime & active backend
zeta-cli memory list                      # Inspect learned corrections (forget <raw> / clear)
```

---

## Configuration and FAQ

<details>
<summary><strong>Building from Source</strong></summary>

```bash
# Arch Linux build deps (core): librime libxkbcommon wayland cairo pango
cargo test --workspace
cargo build --release --bin zeta-daemon --bin zeta-wayland --bin zeta-cli

# Optional Tauri v2 Control Center (Arch deps: webkit2gtk-4.1 gtk3 nodejs pnpm):
cd apps/zeta-gui
pnpm install --frozen-lockfile
pnpm tauri build --no-bundle
```

Run offline regression benchmarks (56 real-world cases):

```bash
zeta-cli bench -f benchmarks/cases.json
zeta-cli bench -f benchmarks/cases_phase2.json --stream
```

</details>

<details>
<summary><strong>Configuration & Data Paths</strong></summary>

| Path | Purpose |
| :--- | :--- |
| `~/.config/zeta/config.toml` | Main settings (shortcuts, app rules, L2/L3 LLM profiles, privacy guardrails) — see [config/zeta.example.toml](config/zeta.example.toml) |
| `~/.config/zeta/theme.toml` | Floating capsule colors, font, radius & timeouts — see [config/theme.example.toml](config/theme.example.toml) |
| `~/.config/zeta/user_words.txt` | Custom user vocabulary & domain phrases (hot-reloaded automatically) |
| `~/.local/share/zeta/` | Downloaded Rime dictionaries (`rime-ice`), managed `llama-server` runtime, GGUF models, SQLite memory & local stats |

Editing `config.toml`, `theme.toml`, or `user_words.txt` hot-reloads automatically within ~2 seconds (or immediately via `zeta-cli reload`).

</details>

<details>
<summary><strong>Troubleshooting & FAQ</strong></summary>

- **Zeta doesn't activate or type anything?**
  Only one client can bind `zwp_input_method_v2` at a time. Make sure `fcitx5` / `ibus` is stopped and not autostarted by your compositor, then run `zeta-cli doctor`.
- **Electron / Chromium / VS Code apps not receiving Wayland IME input?**
  Ensure apps run natively on Wayland (e.g. `--enable-features=UseOzonePlatform --ozone-platform=wayland --enable-wayland-ime` or `--wayland-text-input-version=3`). If a specific client has flaky in-place replacement timing, add its app class to `stream_fallback_apps` in `config.toml` to use `preedit_popup` for that app.
- **No GPU / low RAM laptop?**
  Zeta works great with L2 disabled (`zeta-cli models use off --persist`), or with the lightweight CPU-friendly `qwen3-0.6b-q4` (~462 MB) / `qwen2.5-0.5b-q4` (~398 MB) models.

### QQ on Arch Linux (`linuxqq`)

If Space leaves `nihao` in the chat editor even though Zeta detects the QQ window, check whether QQ is running under XWayland.

```bash
ps -C qq -o args= | grep -oE -- '--ozone-platform=[^ ]+' | sort -u
```

If the output shows `--ozone-platform=x11`, create or edit `~/.config/qq-flags.conf` (or `$XDG_CONFIG_HOME/qq-flags.conf` if set). The `linuxqq` launcher reads one flag per line. Replace conflicting flags and keep unrelated settings.

```text
--ozone-platform=wayland
--enable-wayland-ime
--wayland-text-input-version=3
```

Quit QQ completely from the system tray and relaunch it with `linuxqq`. Run the command again and check for `--ozone-platform=wayland`.

In `stream_replace` mode, type `nihao` and press Space in an empty chat draft. Chinese text such as `你好` should replace the pinyin. Clear the draft without sending it.

</details>

---

## Roadmap

- ✅ **Phase 1–2**: Cross-platform Rust core, `librime` + `rime-ice` + `wanxiang`, Stream-and-Replace mode, L2/L3 hybrid pipeline, privacy guardrails, 56-case regression suite.
- ✅ **Phase 3.1–3.3 (Linux)** — Pure Rust `zeta-wayland` frontend, fractional-scale themeable capsule, Waybar tray, multi-WM window trackers (Hyprland / Sway / Niri / wlroots), managed `llama-server` sidecar, Tauri v2 Control Center & onboarding wizard, split packaging & automated releases.
- **Phase 3.4 (Windows)** — Zeta 0.3.0 ships the native TSF input method, candidate panel and offline installer. CI also tests shared components on macOS.
- 🗓️ **Phase 4** — Once Windows input is stable, build the native macOS input method with Swift and `InputMethodKit`, reusing the Rust core and Control Center.

Full milestone breakdown in [docs/roadmap.md](docs/roadmap.md).

---

## Acknowledgments & License

Built on top of the open-source ecosystem including [librime](https://github.com/rime/librime), [rime-ice](https://github.com/iDvel/rime-ice), [wanxiang](https://github.com/amzxyz/RIME-LMDG), [llama.cpp](https://github.com/ggml-org/llama.cpp), and [Tauri](https://tauri.app/).

Released under the [MIT License](LICENSE).
