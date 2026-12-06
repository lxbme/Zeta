# Zeta Roadmap — Phase 2 & Phase 3 (Toward Productization)

## Phase 1 (Completed)
- Standalone Rust core (`zeta-core`, `zeta-rime`, `zeta-llm`, `zeta-daemon`, `zeta-cli`)
- `librime` C-ABI integration + tiered English/tech/phrase lexicon + case-boundary & DP mixed splitter
- Local RTX 4060 Ollama (`qwen3:1.7b` Rerank, ~33ms P50) + remote Ollama + OpenRouter + privacy guardrails
- Thin Fcitx5 C++ frontend (`libzeta.so`) running live on Arch Linux + Hyprland

---

## Phase 2 — Core Interaction Overhaul (Current)

### Phase 2.1: Daily Usability Fixes
1. **Inline Code Expression State Machine**:
   - In `ChatWriting` / `MarkdownDoc` / `CommentBilingual`, typing an English identifier followed by `(`, `.`, `::`, `->`, `[` (e.g., `print("aaa")`, `foo.bar(1, 2)`, `std::vec::Vec`) enters a balanced inline code expression pass-through state.
   - Prevents `(` from interrupting composition or converting to full-width `（`, and keeps string arguments/numbers half-width until the expression closes.
2. **Gentle, Non-Locking Memory Weights**:
   - Ordinary candidate selection does not permanently lock a word.
   - Explicit corrections (`Alt+Backspace` undo/flip, `Tab` language switch, `Return` raw English) write tiered soft bias (`+0.08` at count=1, `+0.16` at count=2, strong `+0.32` only at count≥3 with recency decay) and **no longer bypass L2** until reinforced.
   - CLI management: `zeta-cli memory list | forget <raw> | clear`.

### Phase 2.2: English-Default Stream-and-Replace Mode (`input_mode = "stream_replace"`)
1. **Uninterrupted English-First Typing**:
   - Keystrokes commit directly as native English (`<1ms` pass-through, zero popup interruption).
   - `StreamBuffer` tracks the active word silently and triggers debounced L2 inference (`qwen3:1.7b`, ~33ms) in the background before the user reaches word end.
2. **Boundary In-Place Replacement**:
   - On `Space` or sentence punctuation (`,` `.` `?` `!` `;` `:`):
     - If classified as English or code expression → left untouched.
     - If classified as Chinese or bilingual mixed → replaces the just-typed ASCII span in-place (`deleteSurroundingText` with `Backspace * N` fallback) and adapts trailing punctuation.
3. **Post-Replace Micro-Corrections**:
   - `Alt+Backspace`: immediately reverts the replacement back to original ASCII English (or flips language) and records gentle correction feedback.
   - `Tab` (within short post-replace window): cycles alternative homophones in-place (e.g., `你好` → `拟好` → `nihao`) without requiring a traditional popup.
4. **Per-App Compatibility Fallback**:
   - `stream_fallback_apps` allows any client with flaky `Backspace * N` timing to fall back cleanly to `preedit_popup`.

### Phase 2.3: Observability & Hot Reload
- Config & user lexicon hot reload without restarting `zeta-daemon`
- `zeta-cli stats` for L0/L1/L2 hit rates, latency distributions, and correction rate
- 50+ regression benchmark suite

---

## Phase 3 — Standalone Cross-Platform Productization
1. **Standalone Linux Frontend (`frontends/zeta-wayland`)**:
   - Native Rust Wayland `zwp_input_method_v2` + `zwp_virtual_keyboard_v1` + `wlr-layer-shell` minimal 1-line micro-bubble UI, completely removing Fcitx5 dependency.
   - Single-package distribution (Arch `PKGBUILD` / AUR).
2. **Desktop Tray & Settings GUI**:
   - Live mode indicator (`EN` / `中` / `AI` / Privacy shield), one-click mode toggle, LLM backend selector, lexicon & memory editor.
3. **Cross-Platform Frontends (Reusing Rust Core)**:
   - macOS: Swift `InputMethodKit` shell + MLX/Ollama
   - Windows: `TSF` shell + llama.cpp/Ollama
