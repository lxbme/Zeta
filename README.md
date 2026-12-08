# Zeta — LLM-Powered Bilingual Auto-Switching IME

Zeta is a standalone-first, cross-platform-core bilingual Chinese/English input method designed to eliminate manual language switching across **code editors**, **terminals**, and **chat/writing apps** without requiring editor plugins.

- **English-Default Stream-and-Replace (`stream_replace`)**: Keystrokes commit directly as native English (`<1ms` pass-through); on `Space` or sentence punctuation, Chinese/bilingual mixed spans replace in-place cleanly.
- **Standalone Native Wayland Frontend (`zeta-wayland`)**: Pure Rust `zwp_input_method_v2` IME with fractional-scale macOS-style Cairo/Pango floating capsules, Waybar SNI tray, and zero Fcitx5/IBus dependency.
- **Multi-Compositor Context Awareness**: Auto-detects **Hyprland**, **Sway**, **Niri**, and wlroots (`zwlr_foreign_toplevel_manager_v1`) active windows to automatically switch between coding pass-through, comments, Markdown, and chat modes.
- **Hybrid L0 / L1 / L2 / L3 Intelligence**:
  - **L0 (`<1ms`)**: Code/terminal/URL/inline-expression pass-through + native Password/PIN privacy bypass.
  - **L1 (`<15ms`)**: `librime` (`rime-ice` + `wanxiang` N-gram) + tiered English/tech/phrase lexicon + mixed-split synthesis + gentle SQLite memory.
  - **L2 (Local Fast Rerank)**: Managed self-hosted `llama-server` sidecar (built-in runtime & GGUF downloader) or local/remote Ollama.
  - **L3 (Async Semantic Verifier)**: Sliding-window cloud verifier (`suggest` or `auto_apply` mode) with privacy guardrails & daily USD budget caps.
- **Desktop Control Center (`zeta-gui`)**: Optional on-demand Tauri v2 settings app with a 3-step first-run onboarding wizard (dictionary pull, model/runtime setup, theme studio, telemetry & diagnostics).

See [docs/architecture.md](docs/architecture.md) and [docs/roadmap.md](docs/roadmap.md) for architecture and phase details.

---

## Installation (Linux Wayland)

### Option 1: Arch Linux (AUR Split Packages)

Zeta ships as two split packages in [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) (source) and [packaging/arch/PKGBUILD-bin](packaging/arch/PKGBUILD-bin) (prebuilt from GitHub Releases):

- **`zeta-ime`** (core, zero WebKit deps): `zeta-daemon`, `zeta-wayland`, `zeta-cli`, systemd user units, example configs.
- **`zeta-ime-gui`** (optional): Tauri v2 Desktop Control Center (`zeta-gui`), `.desktop` launcher, and icons.

```bash
# Build from local PKGBUILD (or install via your AUR helper once published):
cd packaging/arch
makepkg -si
```

### Option 2: Generic Linux Release Tarball

Download `zeta-v<version>-linux-x86_64.tar.gz` (and optionally `zeta-gui-v<version>-linux-x86_64.tar.gz`) from GitHub Releases:

```bash
tar -xzf zeta-v0.1.0-linux-x86_64.tar.gz
cd zeta-v0.1.0-linux-x86_64
./install.sh                  # installs to ~/.local (or --prefix /usr/local)

# Optional: install Desktop Control Center
tar -xzf zeta-gui-v0.1.0-linux-x86_64.tar.gz
cd zeta-gui-v0.1.0-linux-x86_64
./install.sh
```

### Enable & First-Run Setup

1. Stop any competing Wayland IME (`fcitx5` / `ibus`) so `zeta-wayland` can claim `zwp_input_method_v2`.
2. Initialize default config and enable the user services:
   ```bash
   zeta-cli init
   systemctl --user daemon-reload
   systemctl --user enable --now zeta-daemon.service zeta-wayland.service
   ```
3. Run the **First-Run Wizard** in `zeta-gui` (or via CLI):
   ```bash
   # Pull rime-ice + wanxiang N-gram dictionary bundle:
   zeta-cli init --fetch-dict
   systemctl --user restart zeta-daemon.service

   # Optional: install built-in llama-server runtime (auto Vulkan/CPU) & GGUF model:
   zeta-cli models install-runtime
   zeta-cli models download qwen3-1.7b-q4
   zeta-cli models use managed --target qwen3-1.7b-q4 --persist
   ```

---

## Building from Source

```bash
# System deps (Arch): librime libxkbcommon wayland cairo pango
cargo test --workspace
cargo build --release --bin zeta-daemon --bin zeta-wayland --bin zeta-cli

# Optional Tauri v2 Control Center (Arch deps: webkit2gtk-4.1 gtk3 nodejs pnpm):
cd apps/zeta-gui
pnpm install --frozen-lockfile
pnpm tauri build --no-bundle
```

### CLI Operations & Benchmarks

```bash
zeta-cli doctor                           # Health checklist (daemon, Rime, LLM, tracker)
zeta-cli stats                            # Local zero-plaintext latency & routing telemetry
zeta-cli mode stream --persist            # Switch between stream_replace / preedit_popup
zeta-cli semantic suggest --persist       # Switch semantic verifier (suggest / auto / off)
zeta-cli theme preset macos-dark          # Apply floating capsule theme preset
zeta-cli bench -f benchmarks/cases.json   # Run offline regression benchmarks
```

---

## Key Shortcuts (Configurable in `config.toml`)

- **`Space` / Sentence Punctuation**: In `stream_replace`, keeps English/code untouched and replaces Chinese/bilingual mixed spans in-place.
- **`Tab`**: Opens the 9-item homophone candidate picker (`1-9` select, `-`/`=` paginate) after a replacement, or toggles candidate language in popup mode.
- **`Alt+Backspace`**: Post-commit **Undo & Flip** (reverts replacement to original ASCII English or flips language and records gentle preference).
- **`Alt+Return`**: Accept an asynchronous L3 semantic correction suggestion in-place.
- **`Return`**: Commit raw English immediately in preedit popup mode.
