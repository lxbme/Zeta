# Zeta Roadmap

Zeta is available on Linux Wayland. [Phase 3.4](#phase-34--windows-input-and-macos-ci) prioritizes native Windows input and adds macOS builds and tests in parallel. [Phase 4](#phase-4--native-macos-input) brings native input to macOS once the Windows frontend is stable.

## Phase 1 (Completed)
- Standalone Rust core (`zeta-core`, `zeta-rime`, `zeta-llm`, `zeta-daemon`, `zeta-cli`)
- `librime` C-ABI integration + tiered English/tech/phrase lexicon + case-boundary & DP mixed splitter
- Local RTX 4060 Ollama (`qwen3:1.7b` Rerank, ~33ms P50) + remote Ollama + OpenRouter + privacy guardrails
- Thin Fcitx5 C++ frontend (`libzeta.so`) running live on Arch Linux + Hyprland

---

## Phase 2 — Core Interaction Overhaul & Semantic Intelligence (Completed)

### Phase 2.1: Daily Usability Fixes (Completed — `ecba913`)
1. **Inline Code Expression State Machine**:
   - In `ChatWriting` / `MarkdownDoc` / `CommentBilingual`, typing an English identifier followed by `(`, `.`, `::`, `->`, `[` (e.g., `print("aaa")`, `foo.bar(1, 2)`, `std::vec::Vec`) enters a balanced inline code expression pass-through state.
   - Prevents `(` from interrupting composition or converting to full-width `（`, and keeps string arguments/numbers half-width until the expression closes (with chat-safe auto-exit on Chinese or unclosed length cap).
2. **Gentle, Non-Locking Memory Weights**:
   - Ordinary candidate selection does not permanently lock a word.
   - Explicit corrections (`Alt+Backspace` undo/flip, `Tab` language switch, `Return` raw English) write tiered soft bias (`+0.08` at count=1, `+0.16` at count=2, strong bias only at count≥3 with recency decay) and **no longer bypass L2** until reinforced.
   - CLI management: `zeta-cli memory list | forget <raw> | clear`.

### Phase 2.2: English-Default Stream-and-Replace Mode (`input_mode = "stream_replace"`) (Completed — `ecba913`..`b2edb4d`)
1. **Uninterrupted English-First Typing & Stability**:
   - Keystrokes commit directly as native English (`<1ms` pass-through, zero popup interruption).
   - `StreamBuffer` tracks the active word silently, recovers from spurious Electron/Wayland mid-word `reset()` via `surrounding_before`, blocks 1-letter auto-replacement, and triggers debounced L2 inference (`qwen3:1.7b`, ~33ms) in the background.
   - Fixed English stickiness: `SessionLexicon` no longer absorbs lowercase chat typos, backspace-retype of pure Chinese words demotes the deleted wrong word instead of forcing English, and known English words are protected from mixed-splitting.
2. **Boundary In-Place Replacement & Full-Input Candidate Picker**:
   - On `Space` or sentence punctuation (`,` `.` `?` `!` `;` `:`): English/code stays untouched; Chinese/bilingual mixed replaces the ASCII span in-place (`deleteSurroundingText` with `Backspace * N` fallback) and adapts trailing punctuation.
   - Expanded candidate pool to **27 items** (9/page with `-`/`=` and `PageUp`/`PageDown` pagination).
   - `Tab` (within post-replace window): cycles homophones in-place and opens a visible 9-item candidate bar (`1-9` direct select, `-`/`=` pagination, `Esc`/`Return` dismiss, typing auto-closes).
   - `Alt+Backspace`: reverts replacement back to original ASCII English (or flips language) and records gentle feedback.
   - Bare modifier keydowns (`Alt_L`, `Shift_L`, `Ctrl_L`, `Super_L`) are ignored so modifier chords never prematurely dismiss popups or semantic hints (`ab55583`).
3. **Per-App Compatibility Fallback**:
   - `stream_fallback_apps` allows any client with flaky `Backspace * N` timing to fall back cleanly to `preedit_popup`.

### Phase 2.2b: Modern Lexicon, Full-Phrase Completion & Async Semantic Verifier (Completed — `b996bd1`..`b2edb4d`)
1. **`rime-ice` + `wanxiang` N-gram Upgrade & Full-Input Candidate Completion**:
   - Deployed `rime-ice` + `wanxiang-lts-zh-hans.gram` (`librime-octagram`) for high first-candidate accuracy.
   - Upgraded `zeta-rime` (`highlight_candidate` + `get_candidate_preview`) to automatically complete Rime partial-prefix candidates (`一键` + `chehui` → `一键撤回`, `无感` + `fangan` → `无感方案`, `语义` + `yanzheng` → `语义验证`), preventing multi-character phrase truncation, filtering emoji prefixes, and demoting oversized autocomplete extensions (`b2edb4d`).
2. **30-Minute Session Correction Memory & Glossary**:
   - Manual homophone picks (`Tab` / `1-9`) and accepted semantic suggestions immediately boost the chosen word for 30 minutes within the session and feed the verifier's `Glossary` without polluting persistent SQLite memory.
3. **Asynchronous Sliding-Window Semantic Verifier (`[llm.semantic_verifier]`)**:
   - Decoupled from fast-path local L2 (`qwen3:1.7b`), running **`qwen/qwen3-235b-a22b-2507`** via OpenRouter (selected from a 10-model accuracy/latency/cost benchmark) after `idle_ms = 700` pause with full privacy guardrails.
   - Operates in **`suggest` mode** by default: displays non-blocking overlay hint (`语义建议: 原词 → 目标词 (Alt+Return 采纳)`), supports one-key **`Alt+Return`** in-place correction + `Alt+Backspace` undo; also supports configurable `auto_apply` mode.
   - Protected by 4 safety guards: strict candidate-pool membership (zero hallucinations), pure-CJK length-truncation rejection, `revision` lock, and `surrounding_before` suffix verification.
4. **Current Verification Baseline**:
   - `cargo test --workspace`: **32/32 passed**
   - Regression benchmarks (`rime_ice`): `cases.json` (**10/10**), `cases_phrases.json` (**18/18**), `cases_phase2.json --stream` (**8/8**) — **36/36 (100%)**, L1 sync P50 ~0.7–1.2ms.

### Phase 2.3: Productization Core & Unified Control Plane (Completed)
Architectural principle: **One Control Plane, Many Frontends** — all observability, diagnostics, hot reload, runtime switching, memory management, and asset initialization live behind a versioned RPC & library API (`crates/zeta-protocol` + `zeta-daemon`), shared identically by `zeta-cli` (with `--json`) and the Phase 3 Desktop GUI.

1. **Wave 1 — Shared Versioned Protocol, Native Password Bypass & Daemon Lifecycle**:
   - Extracted `crates/zeta-protocol` (`PROTOCOL_VERSION = 1`, typed control-plane RPCs: `ReloadConfig`, `GetStats`, `ResetStats`, `Doctor`, `GetConfig`, `UpdateRuntimeConfig`, `ListMemory`, `ForgetMemory`, `ClearMemory`, `CloseSession`).
   - Added Fcitx5 `CapabilityFlag::Password` (`is_password`) bypass in `frontends/fcitx5-zeta`, `zeta-daemon`, and `zeta-core`: hard L0 pass-through (`隐私直通`), zero buffering, zero surrounding-text read, zero LLM/cloud calls, tracked in privacy metrics.
   - Added `CloseSession` RPC + 30-min idle-session LRU reaper (`MAX_ACTIVE_SESSIONS = 64`) in `zeta-daemon`.
   - Abstracted `hyprland.rs` behind cross-platform `WindowTracker` trait (`HyprlandTracker`, `NoopWindowTracker`, ready for Sway/Niri/macOS/Windows).
2. **Wave 2 — Atomic Hot Reload, Local Telemetry & Cloud Cost Guardrails**:
   - Implemented atomic validate-then-swap hot reload for `config.toml`, `user_words.txt`, and `LlmClient` via `ReloadConfig` RPC, `SIGHUP`, and 2s mtime file watcher without dropping active sessions or 30-min session corrections; invalid configs preserve previous state and report `last_reload_error`.
   - Added live runtime toggles (`input_mode`, `semantic_verifier.enabled`, `semantic_verifier.apply_mode`, `llm.active_profile`) with optional atomic persistence back to `config.toml`.
   - Added zero-plaintext local telemetry (`zeta-core::telemetry::TelemetryStore`, persisted to `stats.json`): L0/L1/L2/semantic counts & P50/P99 latencies, semantic suggestion accept/ignore/undo rates, privacy block breakdown, and daily cloud request/token/USD soft circuit breaker (`daily_max_requests = 1500`, `daily_max_cost_usd = $0.50`).
3. **Wave 3 — Product Operations CLI (`--json`), Asset Bootstrapper, 56-Case Regression Suite & CI**:
   - Shipped `zeta-cli stats [--json] [--reset]`, `zeta-cli doctor [--json]`, `zeta-cli reload`, `zeta-cli mode <stream|popup> [--persist]`, `zeta-cli semantic <suggest|auto|off> [--persist]`, and `zeta-cli init [--check] [--json]`.
   - Expanded regression benchmarks to **56 real-world cases** (`cases.json` 10 + `cases_phrases.json` 18 + `cases_phase2.json` 8 + `cases_phase23_regression.json` 20) — **56/56 (100%)** and fixed `std::vec::Vec` multi-segment scope chain pass-through.
   - Added `.github/workflows/ci.yml` (`cargo test --workspace` + release build + offline regression gate); unit tests at **37/37 passed**.

---

## Phase 3 — Standalone Cross-Platform Productization (Completed for Linux)
Confirmed architecture:
- **Decoupled UI**: High-frequency cursor-following floating capsule lives inside each native IME frontend (zero WebView overhead, <1ms repaint); low-frequency desktop tray & settings/telemetry center lives in on-demand **Tauri v2** (`apps/zeta-gui`) consuming `zeta-protocol`.
- **Themeable Bubble**: Font, colors, radius, padding, and timeouts are externalized into `ThemeConfig` (`~/.config/zeta/theme.toml` + built-in presets), hot-reloaded live and editable from the Phase 3.2 GUI.
- **Linux frontend** uses the native Wayland input method protocol (`zwp_input_method_v2`).

### Phase 3.1: Standalone Linux Wayland Frontend (`frontends/zeta-wayland`) (Completed — `9679658`..`c4ffca1`)
1. **Theme System (`zeta-core::theme`)**:
   - `ThemeConfig` with RGBA hex palette, font family/size, capsule border radius/padding, `keycap_bg`/`keycap_border`, semantic/privacy accent colors, and built-in presets (`macos-light`, `macos-dark`, `catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `minimal-light`), hot-reloaded from `~/.config/zeta/theme.toml`.
2. **Zero-Polling Async Event Push (`zeta-protocol` + `zeta-daemon`)**:
   - Added `DaemonRequest::Subscribe { session_id }` so `zeta-wayland` (and future GUI) receives `AsyncUpdate` / `SemanticHint` / `AsyncCommit` instantaneously instead of 300ms polling.
3. **Pure Rust Wayland IME (`frontends/zeta-wayland`)**:
   - `zwp_input_method_v2` + `zwp_input_method_keyboard_grab_v2` + `zwp_virtual_keyboard_v1` + `xkbcommon` with exact key press/release pairing, key repeat, native `Password`/`Pin` purpose bypass, modifier-safe `Backspace * N` + `commit_string` replacement (eliminating Chromium/Electron `delete_surrounding_text` drops), and zero-jitter `Tab` preview candidate picking.
   - 1:1 macOS-style floating candidate & hint panel rendered at exact fractional Wayland scale (`wp_fractional_scale_v1` + `wp_viewporter`, unified Pango baseline alignment, matched measure/render Cairo context, live multi-page `‹ 1/3 ›` indicator, and clean unmap/rebuild to prevent Hyprland shadow ghosting).
   - Persistent FreeDesktop `StatusNotifierItem` (Waybar tray icon with quick mode/semantic menu & one-click Control Center launch).

### Phase 3.2: Managed Self-Hosted Local Model & Tauri v2 Control Center GUI (Completed)
1. **Managed `llama-server` Sidecar (`zeta-core::models` + `zeta-daemon::sidecar`)**:
   - Zero-dependency self-hosted local small LLM option (`active_profile = "managed_local"`) alongside existing Ollama & cloud endpoints: crash-isolated `llama-server` child process, Metal/Vulkan/CPU support, `cache_prompt: true`, idle sleep (`idle_sleep_secs = 900`), and automatic port/health supervision.
   - Hardware-tiered GGUF model catalog (`qwen3-1.7b-q4` Recommended, `qwen3-0.6b-q4` CPU/iGPU, `qwen2.5-0.5b-q4` ultra-light) with HuggingFace + domestic mirror (`hf-mirror.com`) async HTTP `Range` resumable downloads and live progress RPCs.
   - Extended `zeta-protocol` (`GetModels`, `DownloadModel`, `SelectLocalBackend`, `UpsertLlmProfile`, `DeleteLlmProfile`, `ProbeLlmProfile`, `GetTheme`, `UpdateTheme`, `GetUserWords`, `SaveUserWords`) and `zeta-cli` (`models list|download|use`, `theme show|preset`).
2. **Tauri v2 Desktop Control Center & System Tray (`apps/zeta-gui`)**:
   - On-demand cross-platform Tauri v2 + React 19 + Tailwind CSS v4 + Radix/shadcn UI + Recharts app (Linear/macOS Settings aesthetic), 100% driven by `zeta-protocol`:
     - Quick Setup & Input Preferences (presets, stream/popup toggle, semantic mode & shortcut cheat sheet)
     - AI Models & Providers: full **L3 cloud semantic verifier** configuration (mode, bound profile, idle delay, daily request/USD budget caps), unified **LLM Profile manager** (create/edit/delete `OpenAI-compat` / `Ollama` / `llama.cpp` endpoints, provider quick presets for OpenRouter/DeepSeek/DashScope/SiliconFlow/OpenAI/Ollama, masked API key preservation or env var auth, live connectivity & latency probe), and **L2 fast-path** self-hosted GGUF sidecar / external node / offline switching
     - Floating Capsule Theme Studio (live 1:1 visual preview + presets + sliders/color pickers writing `~/.config/zeta/theme.toml`)
     - Memory & Custom Lexicon Manager (`ListMemory`/`ForgetMemory`/`ClearMemory` + live `user_words.txt` editor)
     - Telemetry Dashboard (`GetStats` Recharts charts + cloud budget bar) & Health Diagnostics (`Doctor` live checklist & hot reload)
3. **Verification Baseline**:
   - `cargo test --workspace`: **45/45 passed**; `cd apps/zeta-gui && pnpm build` (`tsc && vite build`): 0 errors; `pnpm tauri build --no-bundle`: native 16MB Tauri v2 release binary (`~/.local/bin/zeta-gui`) built cleanly and live-verified on Hyprland against running `zeta-daemon` + `zeta-wayland` (`zeta-cli doctor` **7/7 HEALTHY**).

### Phase 3.3: Linux Productization & Cross-Platform Foundation (Completed)
This phase shipped the Linux packages and established Windows CI coverage for the shared Rust components and named pipe transport.

1. **Wave 1 — Cross-Platform Core Foundation, Legacy Cleanup & Windows CI (Completed)**:
   - Unified IPC transport abstraction in `zeta-protocol::ipc` (`Unix Domain Socket` on Unix, `Named Pipe` `\\.\pipe\zeta-daemon-<user>` on Windows) shared by `zeta-daemon`, `zeta-cli`, `zeta-wayland`, and `zeta-gui`.
   - Isolated Unix-only signals (`SIGHUP`) and normalized companion binary lookup (`find_companion_binary`: sibling dir → `PATH` → `~/.local/bin`); added `RIME_DIR` support in `zeta-rime/build.rs` and optional `default = ["rime"]` feature on `zeta-daemon`/`zeta-cli`.
   - Removed deprecated `frontends/fcitx5-zeta` and updated `zeta-cli init` to target `zeta-wayland`, optional `zeta-gui`, and `/usr/lib/systemd/user` + `~/.config/systemd/user`.
   - Added `windows-latest` CI verification job in `.github/workflows/ci.yml` covering `zeta-core`, `zeta-llm`, `zeta-protocol` Named Pipe roundtrip tests, `zeta-daemon`, `zeta-cli`, and `zeta-gui` Rust backend.
2. **Wave 2 — Multi-Compositor Wayland `WindowTracker` (Completed)**:
   - Extended `zeta-daemon::window` with auto-detected `Sway` (`SWAYSOCK` i3-ipc), `Niri` (`NIRI_SOCKET` JSON `EventStream`), and wlroots `zwlr_foreign_toplevel_manager_v1` fallback alongside `Hyprland` (KDE/GNOME deferred); reserved `#[cfg(windows)]` hook slot.
3. **Wave 3 — Guided Dict/Runtime Bootstrap & GUI Onboarding Wizard (Completed)**:
   - Smart Rime dictionary auto-detection (`~/.local/share/zeta/rime-ice` → `/usr/share/rime-data`) plus daemon-managed async installer (`GetAssets`, `InstallRimeDict`, `InstallLlamaRuntime`) shared by `zeta-cli init --fetch-dict`, `zeta-cli models install-runtime`, and `zeta-gui`.
   - Built-in `llama.cpp` prebuilt runtime downloader extracting `llama-server` + companion shared libraries into `~/.local/share/zeta/runtime/llama.cpp/` with automatic library-path injection (reusing system `PATH` when present).
   - 3-step first-run GUI Onboarding Wizard (`OnboardingWizard.tsx` + `onboarding_completed` flag) and one-click `llama-server` install in `ModelsView.tsx`.
4. **Wave 4 — AUR Split Packages, Release Tarball & Docs Refresh (Completed)**:
   - Split AUR `packaging/arch/PKGBUILD` & `PKGBUILD-bin` + `zeta-ime.install`: `zeta-ime` (core daemon + `zeta-wayland` + `zeta-cli` + systemd units, zero WebKit deps) and `zeta-ime-gui` (Tauri Control Center + `.desktop` + `hicolor` icons).
   - Generic Linux release tarball installer (`packaging/tarball/{install.sh,uninstall.sh}`) and `.github/workflows/release.yml` automated `v*` tag builds producing split tarballs + `SHA256SUMS`.
   - Refreshed `README.md` and `docs/architecture.md` to reflect the standalone Wayland + Control Center architecture.

### Phase 3.4 — Windows input and macOS CI

**Windows comes first.** Build a Text Services Framework (TSF) input method that connects to `zeta-daemon` over named pipes. Render the candidate panel with Direct2D and track window changes with `SetWinEventHook`.

- Verify Chinese and English input, candidate selection, in-place replacement and undo in Windows applications. Check that changing focus cancels pending edits and password fields bypass processing.
- Share the Rust engine, personal dictionary, speech recognition clients and Tauri Control Center across platforms. Define interfaces for text editing, window tracking, panel rendering and microphone capture so that Wayland and PipeWire dependencies stay in the Linux implementation.
- **In parallel**, add macOS ARM64 builds and tests to GitHub Actions. Test the Rust core and Unix socket IPC, then build the daemon, CLI and Control Center.

## Phase 4 — Native macOS input

Once the Windows input path is stable, reuse the shared components in a Swift `InputMethodKit` frontend. Connect to `zeta-daemon` over a Unix socket and use an `NSPanel` for the themed candidate and dictation UI.

- Register Zeta as a macOS input source. Verify composition, candidate selection, text insertion and undo in TextEdit, Safari and VS Code.
- Check shortcuts, focus changes, candidate placement across displays, microphone permissions and dictation from recording through final insertion.
- Verify that installation, upgrades and restarting macOS preserve the input source, settings and personal dictionary.
