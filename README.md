# Zeta — LLM-Powered Bilingual Auto-Switching IME (MVP)

Zeta is a standalone-first, cross-platform-core bilingual Chinese/English input method designed to eliminate manual language switching across **coding editors**, **terminals**, and **chat/writing apps** without relying on editor plugins.

See [docs/architecture.md](docs/architecture.md) for full architecture details.

## Quick Start

### 1. Build & Test Rust Core + Daemon + CLI

```bash
cargo test --workspace
cargo build --release --workspace
```

### 2. Run the Standalone Benchmark Suite (with `librime`)

```bash
cargo run --release --bin zeta-cli -- bench --file benchmarks/cases.json
```

To compare **Offline L0+L1** vs **L2 Rerank** vs **L2 Rewrite** against a live LLM backend (local `llama-server`, remote Ollama, or OpenRouter):

```bash
cp config/zeta.example.toml ~/.config/zeta/config.toml
# Edit ~/.config/zeta/config.toml with your profile URL/model
cargo run --release --bin zeta-cli -- -c ~/.config/zeta/config.toml bench --llm-profile local_llamacpp --compare-strategies
```

### 3. Try the Interactive Typing Sandbox

```bash
cargo run --bin zeta-cli -- sandbox --app-class code --app-title "main.py - Visual Studio Code"
```

### 4. Start `zeta-daemon`

```bash
cargo run --release --bin zeta-daemon -- -c ~/.config/zeta/config.toml
# Verify daemon & Hyprland active window detection:
cargo run --bin zeta-cli -- ping
```

### 5. Build & Install the Thin Fcitx5 Plugin (`fcitx5-zeta`)

```bash
cmake -S frontends/fcitx5-zeta -B frontends/fcitx5-zeta/build -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build frontends/fcitx5-zeta/build
# System install (so fcitx5 discovers zeta.so + zeta.conf + zeta-ime.conf):
sudo cmake --install frontends/fcitx5-zeta/build --prefix /usr
# Restart fcitx5 and add "Zeta" in fcitx5-configtool
```

## Key Shortcuts (Configurable in `config.toml`)

- **Post-commit Undo & Flip**: `Alt+Backspace` (deletes last commit, re-decodes raw keystrokes in opposite language, learns preference in SQLite)
- **Pre-commit Language Toggle**: `Tab`
- **Pre-commit Raw English**: `Return`
