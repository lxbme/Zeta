# Zeta — LLM-Powered Bilingual Auto-Switching IME (Architecture)

## 1. Design Principles

1. **Standalone Accuracy First**: Zeta must work accurately across terminals, code editors, browsers, and chat apps **without requiring any editor/IDE plugins**. It combines compositor window classification (`Hyprland`, `Sway`, `Niri`, wlroots `zwlr_foreign_toplevel_manager_v1`), an internal line keystroke buffer, optional OS surrounding-text calibration, and session entity extraction.
2. **Zero-Latency Coding Pass-Through**: Code logic, inline code expressions (`print("aaa")`, `std::vec::Vec`), and shell commands bypass pinyin decoding and LLM inference synchronously (`< 1ms`), preserving native English typing feel and half-width punctuation.
3. **One Control Plane, Cross-Platform Core, Thin OS Frontends**: All intelligence, telemetry, hot reload, model/asset management, and session state live in a cross-platform Rust daemon (`zeta-daemon`) behind a versioned IPC protocol (`zeta-protocol`: Unix Domain Socket on Unix, Named Pipe on Windows). Native frontends (`zeta-wayland` on Linux, TSF on Windows, InputMethodKit on macOS) and the optional Tauri v2 Control Center (`apps/zeta-gui`) are thin IPC clients.
4. **Hybrid L0 / L1 / L2 / L3 Pipeline**:
   - **L0 (Sync, `<1ms`)**: Context routing, code/comment/inline-expr lexical state machine, native Password/PIN bypass, pass-through rules.
   - **L1 (Sync, `<15ms`)**: `librime` (`rime-ice` + `wanxiang` N-gram) + tiered English/tech/phrase lexicon + dynamic session hotwords + mixed-segment candidate synthesis + gentle SQLite memory.
   - **L2 (Async, Fast Local)**: Contextual LLM reranking via managed `llama-server` sidecar (built-in prebuilt runtime + GGUF catalog) or local/remote Ollama with instant keystroke cancellation.
   - **L3 (Async, Sliding-Window Semantic Verifier)**: Decoupled cloud verifier operating in `suggest` (`Alt+Return` accept) or `auto_apply` mode with candidate-pool guards, privacy filtering, and daily request/USD budget caps.
5. **Effortless Error Recovery**: Every commit retains its raw keystroke sequence so the user can trigger **Undo & Flip** (`Alt+Backspace`) or cycle homophones (`Tab`) and update session/persistent preference cleanly.

---

## 2. Repository Layout

```text
Zeta/
├── Cargo.toml
├── config/
│   ├── zeta.example.toml            # Sample configuration (shortcuts, backends, privacy)
│   └── theme.example.toml           # Floating capsule theme configuration
├── docs/
│   ├── architecture.md              # This specification
│   └── roadmap.md                   # Phased delivery roadmap
├── benchmarks/                      # 56-case real-world regression suite
├── crates/
│   ├── zeta-core/                   # L0 router, LineContextBuffer, L1 fusion, theme, telemetry, models, SQLite memory
│   ├── zeta-protocol/               # Versioned NDJSON RPC + cross-platform IPC (UDS / Windows Named Pipe)
│   ├── zeta-rime/                   # librime C-ABI FFI wrapper (supports pkg-config & RIME_DIR)
│   ├── zeta-llm/                    # Multi-provider L2/L3 client + privacy guardrails
│   ├── zeta-daemon/                 # Cross-platform IPC daemon, multi-WM WindowTracker, llama-server sidecar & asset installer
│   └── zeta-cli/                    # Ops CLI (init, doctor, stats, models, theme, sandbox, bench)
├── frontends/
│   └── zeta-wayland/                # Pure Rust standalone Wayland IME (zwp_input_method_v2, Cairo/Pango capsule, SNI tray)
├── apps/
│   └── zeta-gui/                    # Optional Tauri v2 + React 19 Desktop Control Center & Onboarding Wizard
└── packaging/
    ├── arch/                        # Split AUR PKGBUILD & PKGBUILD-bin (`zeta-ime` + `zeta-ime-gui`)
    ├── systemd/                     # systemd user service templates (`zeta-daemon`, `zeta-wayland`)
    ├── desktop/                     # FreeDesktop `.desktop` entry for `zeta-gui`
    └── tarball/                     # Generic Linux `install.sh` / `uninstall.sh`
```

---

## 3. Standalone Context State Machine (L0)

Because Wayland `text-input-v3` clients (terminals, Electron/VS Code, Neovim in terminal) frequently omit or return empty `surroundingText`, Zeta does **not** rely solely on surrounding text:

### 3.1 Context Signals
- **Window Class & Title** (from Fcitx5 `ic->program()` + Hyprland IPC `socket2.sock` `activewindowv2` / `hyprctl activewindow -j`):
  - `Terminal`: `kitty`, `alacritty`, `foot`, `ghostty`, `wezterm`, `konsole`, `gnome-terminal`
  - `CodeEditor`: `code`, `cursor`, `zed`, `neovim`, `vim`, `jetbrains-*`, `helix`, `sublime_text`
  - `MarkdownDoc`: window title ends with `.md`, `.mdx`, `.txt`, `.rst`, or Obsidian/Notion/Typora
  - `ChatWriting`: browsers, Telegram, Discord, Slack, WeChat, email, and fallback default
- **LineContextBuffer**:
  - Tracks every committed character and pass-through character Zeta observes on the current line (bounded ring buffer, reset on `Enter`, focus change, or significant cursor movement).
  - If the frontend provides non-empty `surroundingText`, the buffer reconciles against it.
- **SessionLexicon (Dynamic Hotwords)**:
  - Automatically extracts identifiers, string literals, and technical tokens from recent committed/passed-through text (e.g., from `print("aaa")` → `print`, `aaa`) with recency decay.
  - Feeds directly into L1 English/hybrid scoring so `print("aaa") // dayin aaa` preserves `aaa` instead of decoding `啊啊啊`.

### 3.2 Sub-Modes & Transitions
| App Category | Default Sub-Mode | Standalone Transitions |
| :--- | :--- | :--- |
| `Terminal` | `CodePassThrough` | Detects `nvim`/`vim` + `.md` in title → `BilingualAuto`; detects quoted message like `commit -m "` → `BilingualSoft`; `Enter` resets to `CodePassThrough`. |
| `CodeEditor` | `CodePassThrough` | Detects comment openers in LineContextBuffer (`// `, `/* `, `# `, `-- `, `/// `) → `CommentBilingual`; detects `.md`/`.txt` in title → `BilingualAuto`; `Enter` resets single-line comment to `CodePassThrough`. |
| `MarkdownDoc` / `ChatWriting` | `BilingualAuto` | Inline code backticks `` `...` `` or URLs (`http://`, `https://`) temporarily pass through half-width English until closing backtick/space. |

---

## 4. Hybrid Candidate Generation (L1) & LLM Modes (L2)

### 4.1 L1 Hybrid Fusion
Given raw ASCII buffer `raw` (e.g. `dayin`, `aaa`, `dayinaaa`, `const`, `woxielegepythonjiaoben`):
1. **Local SQLite Correction Memory**: Checks `(app_category, sub_mode, raw)` for prior user corrections (strong priority boost).
2. **Chinese Candidates (`PinyinEngine` / `librime`)**: Queries `librime` for segmented pinyin candidates.
3. **English / Token Candidates**: Scores `raw` against:
   - Built-in high-frequency English & programming vocabulary
   - `SessionLexicon` dynamic hotwords extracted from recent context
   - Code-shape heuristics (camelCase, `snake_case`, uppercase acronyms, digits, symbols)
4. **Mixed Split Synthesis**: For unspaced bilingual input (e.g. `dayinaaa`, `xiufubug`, `pythonjiaoben`), scans for valid English/hotword spans (`aaa`, `bug`, `python`) and queries `librime` on remaining pinyin spans (`dayin` → `打印`, `xiufu` → `修复`, `jiaoben` → `脚本`), synthesizing candidates like `打印 aaa`, `修复 bug`, `python 脚本`.

### 4.2 L2 Dual-Strategy LLM Layer
Both strategies share the same `LlmProvider` abstraction and can be benchmarked side-by-side via `zeta-cli bench`:
- **`rerank` (Default for low latency)**: Sends compact prefix context + numbered L1 candidates; LLM selects the best candidate index (or scores via local logprobs when supported). Zero hallucination risk.
- **`rewrite` (Optional / deep mixed conversion)**: Sends prefix context + raw keystroke sequence; LLM outputs the intended mixed Chinese/English string. Runs asynchronously after a short debounce; never blocks keystrokes.
- **In-flight Cancellation**: Every new keystroke cancels any pending L2 future via `tokio::sync::watch` / `AbortHandle`.

### 4.3 Multi-Backend & Privacy Guardrails
Supported providers in `config/zeta.toml`:
1. `local_llamacpp`: Local `llama-server` (RTX 4060 baseline, lowest latency, supports KV cache prefix reuse).
2. `ollama`: Local or remote LAN/VPS Ollama instance (`http://<host>:11434`).
3. `openai_compat`: OpenRouter (`https://openrouter.ai/api/v1`) or any OpenAI-compatible endpoint.

**Privacy Guardrails (enforced before any non-local request)**:
- `cloud_deny_apps`: App classes/titles that must **never** send context to remote/cloud providers (e.g., password managers, terminals by default for cloud APIs, configurable).
- `block_secret_patterns`: Regex/keyword filter blocking prompts containing potential secrets (`sk-`, `ghp_`, `Bearer `, `password=`, `sudo `, SSH keys, etc.) from leaving localhost.
- `max_context_chars`: Caps prefix context length sent to L2 (default 160 chars).
- Automatic silent fallback to L0+L1 when blocked, offline, or timed out.

---

## 5. Error Correction & Undo-and-Flip

1. **Pre-commit**:
   - `Enter`: Commit raw English text immediately and record preference.
   - `Tab`: Toggle top candidate between Chinese and English/alternate interpretation.
   - `1`–`9`: Select candidate by index.
2. **Post-commit Undo & Flip (Default: `Alt+Backspace`, configurable)**:
   - Daemon stores `LastCommit { committed_text, raw_input, chosen_lang, alternatives, app_class, sub_mode, timestamp }`.
   - Pressing `Alt+Backspace` within the undo window (default 10s):
     1. Frontend deletes `committed_text.chars().count()` characters (`deleteSurroundingText`, falling back to synthetic Backspace events if unsupported by client).
     2. Daemon picks the opposite-language alternative (or next ranked candidate) for `raw_input`.
     3. Frontend commits the replacement immediately.
     4. Daemon records `(app_category, sub_mode, raw_input -> replacement)` in SQLite.
3. **Implicit Retype Flip**:
   - If the user manually backspaces the entire `LastCommit` and immediately retypes the identical `raw_input`, Zeta automatically flips the language priority on the second attempt.

---

## 6. Daemon IPC Protocol (Cross-Platform Transport)

Transport (`zeta-protocol::ipc`):
- **Linux / macOS**: Unix Domain Socket at `$XDG_RUNTIME_DIR/zeta.sock` (newline-delimited JSON).
- **Windows**: Named Pipe at `\\.\pipe\zeta-daemon-<user>` (same newline-delimited JSON wire format).

Core requests:
- `focus_in { session_id, app_class, app_title }`
- `key_event { session_id, keyval, modifiers, surrounding_before?, surrounding_after? }`
- `set_context { session_id, app_class, app_title }`
- `ping` / `status`

Core responses:
- `pass_through` — Forward key directly to client (`< 1ms`)
- `update_preedit { preedit, cursor, candidates, selected_index, mode_badge, async_pending }`
- `commit { text, delete_before_chars, mode_badge }`
- `async_update { revision, candidates, selected_index }` (pushed or polled when L2 finishes)
