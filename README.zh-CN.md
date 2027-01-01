<div align="center">

<img src="brand/launcher/desktop/dark/zeta-256.png" width="96" height="96" alt="Zeta Logo" />

# Zeta

**告别反复切输入法。写代码、写注释、聊技术，一口气连续输入。**

面向开发者的 AI 驱动、离线优先中英双语自动切换输入法，支持 Linux Wayland 和 Windows x64。

<p>
  <a href="https://zetatype.com/">官网</a> ·
  <a href="README.md">English</a> ·
  <a href="README.zh-CN.md"><strong>简体中文</strong></a>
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
  <a href="#为什么选择-zeta">为什么选择 Zeta</a> ·
  <a href="#核心特性">核心特性</a> ·
  <a href="#隐私与离线优先">隐私保护</a> ·
  <a href="#工作原理">架构原理</a> ·
  <a href="#兼容性矩阵">兼容性</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#日常使用">快捷键</a>
</p>

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.png" />
  <img alt="Zeta 无感中英混输场景展示" src="docs/assets/hero-dark.png" width="100%" />
</picture>

</div>

---

## 为什么选择 Zeta

双语开发者每天要切上百次输入法——在终端命令、代码标识符、`// 中文注释`、Markdown 文档，以及夹杂着 `print("aaa")` 的技术聊天之间来回按切换键。

Zeta 用 **英文默认流式替换（`stream_replace`）** 重构了传统输入法交互：

- 按键默认以原生英文直通上屏（`<1ms`），**全程无候选框打断敲击节奏**。
- 在按下 `Space` 或句末标点时，代码、命令、URL 与纯英文保持原样，**中文及中英混排片段自动原地无感替换**。
- 自动感知当前活动窗口与行内语法状态，跨终端、代码编辑器、浏览器与聊天软件开箱即用，**不需要安装任何 IDE 插件**。

### 真实输入效果一览

| 使用场景 | 直接连续敲击（全程不切输入法） | 最终上屏结果 | Zeta 的处理方式 |
| :--- | :--- | :--- | :--- |
| **终端 / 代码逻辑** | `git commit -m "fix bug"` / `std::vec::Vec` | `git commit -m "fix bug"` / `std::vec::Vec` | **L0** 识别终端与代码语法 → `<1ms` 原样直通、半角标点 |
| **代码注释** | `// dayin aaa de zhi` *（前文写过 `print("aaa")`）* | `// 打印 aaa 的值` | 检测到 `//` 自动切入双语注释，并从会话热词中保留变量 `aaa` |
| **聊天夹杂行内代码** | `yong print("aaa") shuchu` | `用 print("aaa") 输出` | 行内表达式状态机保护 `print("aaa")` 不被误转成全角括号 |
| **无空格中英混输** | `xiufule zhege bug` / `shangchuandaoGithub` | `修复了这个 bug` / `上传到 Github` | **L1** 混合切分 + 保留大小写 + 可选中英自动加空格 |
| **一键纠错 / 撤回** | 按 `Tab` 或 `Alt+Backspace` | 原地切换同音词 / 撤回并翻转语言 | 30 分钟会话记忆 + 温和权重学习（绝不因一次误选锁死词库） |

---

## 核心特性

- **英文默认流式替换（`stream_replace`）**
  写代码零延迟、零弹窗干扰；若个别应用更适合传统选词，可全局切换 `preedit_popup` 或通过 `stream_fallback_apps` 按应用单独回退。
- **零插件多合成器上下文感知**
  自动识别 **Hyprland**、**Sway**、**Niri** 及通用 wlroots 合成器（`zwlr_foreign_toplevel_manager_v1`）的活动窗口，在代码直通、注释、Markdown 与聊天模式间自动流转。
- **纯 Rust 原生 Wayland 输入法（`zeta-wayland`）**
  直接实现 `zwp_input_method_v2`，完全脱离 Fcitx5 / IBus。采用 Cairo/Pango 分数缩放渲染 macOS 风格悬浮胶囊，内置 5 套主题（`macos-light`、`macos-dark`、`catppuccin-mocha`、`catppuccin-latte`、`tokyo-night`）与 Waybar SNI 系统托盘。
- **本地自托管小模型 + 可选云端语义校验**
  纯离线即可流畅使用（`librime` + `rime-ice` 雾凇拼音 + 万象 N-gram），并支持内置托管的 `llama-server`（一键安装运行环境与 GGUF 模型，内置 `hf-mirror.com` 国内镜像加速）。需要更高长句准确率时，可按需开启异步滑动窗口云端语义校验（`suggest` 轻提示 / `auto_apply`）。
- **桌面控制中心（`zeta-gui`，可选安装）**
  按需启动的 Tauri v2 图形控制台，提供 **3 步首次运行向导**、AI 模型与多 Provider 管理、悬浮胶囊实时 **主题工坊**、个人词库与纠错记忆管理、本地延迟遥测仪表盘与一键健康诊断。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/capsule-themes-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/capsule-themes-light.png" />
    <img alt="Zeta 原生分数缩放悬浮胶囊多主题与交互状态" src="docs/assets/capsule-themes-dark.png" width="100%" />
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/control-center-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/control-center-light.png" />
    <img alt="Zeta 桌面控制中心 (zeta-gui)" src="docs/assets/control-center-dark.png" width="100%" />
  </picture>
</p>

---

## 隐私与离线优先

> **Zeta 支持 100% 纯离线使用。** 云端语义校验默认关闭，仅在用户主动配置后启用。

- **原生密码框硬件级直通**：监听 Wayland `text-input` 的 `Password` / `Pin` 输入类型，触发 L0 硬直通——不缓存按键、不读取上下文、不触发任何本地或云端 LLM 请求。
- **敏感应用云端黑名单**：密码管理器（`keepassxc`、`1password`、`bitwarden`）与终端（`kitty`、`alacritty`、`foot`、`ghostty`、`wezterm`）默认禁止向任何远程/云端模型发送上下文（`[llm.privacy].cloud_deny_apps`）。
- **密钥与凭据正则拦截**：自动拦截包含 `sk-`、`ghp_`、`Bearer `、`password=`、`sudo `、SSH 密钥等敏感特征的请求，防止离开本机。
- **零明文本地遥测**：`zeta-cli stats` 与 GUI 仪表盘仅统计耗时 P50/P99、路由分布与 Token/费用预算，绝不记录输入明文。
- **云端费用熔断保护**：内置每日请求数与美元预算软上限（默认 `1500 次/天`、`$0.50/天`），超限后自动静默降级至本地 L0+L1。

---

## 工作原理

Zeta 将实时 Wayland 按键处理（**Input Plane 输入面**）与配置热重载、模型管理及零明文观测（**Control Plane 控制面**）彻底解耦，统一由跨平台守护进程（`zeta-daemon`）驱动：

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-pipeline-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-pipeline-light.png" />
    <img alt="Zeta 输入面与控制面双平面架构图" src="docs/assets/architecture-pipeline-dark.png" width="100%" />
  </picture>
</p>

| 层级 | 延迟 | 运行方式 | 核心职责 | 离线可用 |
| :--- | :---: | :---: | :--- | :---: |
| **L0 规则路由** | `< 1ms` | 本地 · 同步 | 窗口/语法状态机、代码/URL/行内表达式直通、密码框硬隔离 | ✅ |
| **L1 混合融合** | `< 15ms` | 本地 · 同步 | `librime`（雾凇拼音 + 万象 N-gram）、技术/英文词表、中英混分、会话热词与温和 SQLite 记忆 | ✅ |
| **L2 快速重排** | `~20–35ms` | 本地 · 异步 | 托管 `llama-server`（`qwen3-1.7b-q4` / `0.6b`）或 Ollama 重排；新按键即时取消在途请求 | ✅ |
| **L3 语义校验** | 停顿触发 | 云端 · 异步 | 滑动窗口长句校验（`Alt+Return` 一键采纳或自动回改），严格候选池防幻觉护栏 | 可选 |

完整 IPC 协议、上下文状态机与仓库结构见 [docs/architecture.md](docs/architecture.md)。

---

## 兼容性矩阵

| 环境 / 平台 | 支持状态 | 说明 |
| :--- | :---: | :--- |
| **Hyprland** | ✅ 完整支持 | 原生 IPC 窗口追踪 + `zwp_input_method_v2` |
| **Sway** | ✅ 完整支持 | 原生 `SWAYSOCK` i3-IPC 窗口追踪 + `zwp_input_method_v2` |
| **Niri** | ✅ 完整支持 | 原生 `NIRI_SOCKET` 事件流窗口追踪 + `zwp_input_method_v2` |
| **其他 wlroots 合成器** | ✅ 支持 | 自动回退至 `zwlr_foreign_toplevel_manager_v1` |
| **KDE Plasma / GNOME Wayland** | 🟡 实验性 | 依赖合成器输入法协议支持度，专属窗口追踪器待后续适配 |
| **X11 / 纯 XWayland 应用** | ❌ 不支持 | 架构设计为纯原生 Wayland（`zwp_input_method_v2`） |
| **Windows x64（TSF）** | 已发布 | 离线安装包内含原生输入法、雾凇拼音和控制中心。 |
| **macOS（InputMethodKit）** | 🗓️ 规划中 | CI 已在 macOS 上测试共享组件，原生输入法仍在规划中。 |

---

## 快速开始

### Windows x64

下载并运行 [`Zeta-Setup.exe`](https://github.com/lxbme/Zeta/releases/latest/download/Zeta-Setup.exe)。安装包支持离线安装，无需另装 Visual C++ 运行库。安装完成后，打开控制中心进行首次设置。按 `Win+Space` 即可切换到 Zeta。

### Linux Wayland

Linux 版将核心与 GUI 分开打包，极简终端用户无需安装 WebKit 依赖：

- **`zeta-ime`** *（核心包，零 WebKit 依赖）*：`zeta-daemon`、`zeta-wayland`、`zeta-cli`、systemd 用户服务与示例配置。
- **`zeta-ime-gui`** *（可选包）*：Tauri v2 桌面控制中心（`zeta-gui`）、桌面入口与图标。

#### 方式一：一键在线安装（推荐）

自动完成依赖检测、拉取最新 `linux-x86_64` 预编译包并校验 SHA-256、初始化配置、下载雾凇拼音与万象词库，以及启用 systemd 用户服务：

```bash
curl -fsSL https://zetatype.com/install.sh | bash
```

常用参数（通过 `| bash -s -- <参数>` 传入，亦可先阅读 [scripts/install.sh](scripts/install.sh) 源码）：

```bash
# 仅装核心输入法（零 WebKit 依赖）
curl -fsSL https://zetatype.com/install.sh | bash -s -- --core-only

# 自动通过系统包管理器（pacman / apt / dnf / zypper）补齐缺少的运行库
curl -fsSL https://zetatype.com/install.sh | bash -s -- --install-deps

# 国内下载镜像加速 / 一键卸载（保留 ~/.config/zeta 与用户数据）
curl -fsSL https://zetatype.com/install.sh | bash -s -- --mirror https://ghfast.top
curl -fsSL https://zetatype.com/install.sh | bash -s -- --uninstall
```

> **可选本地 AI**：装完后直接打开 `zeta-gui` 跟随 3 步向导配置，或在安装时传入 `--with-llm`，也可按下方 CLI 命令按需启用。

#### 方式二：手动下载 Linux 预编译发布包

从 [GitHub Releases](https://github.com/lxbme/Zeta/releases) 下载最新 `v0.3.3` 压缩包：

```bash
# 1. 安装核心输入法（默认安装到 ~/.local；传入 --prefix /usr/local 可全局安装）
tar -xzf zeta-v0.3.3-linux-x86_64.tar.gz
./zeta-v0.3.3-linux-x86_64/install.sh

# 2. 可选：安装桌面控制中心 GUI
tar -xzf zeta-gui-v0.3.3-linux-x86_64.tar.gz
./zeta-gui-v0.3.3-linux-x86_64/install.sh
```

> **运行依赖**：`librime`、`libxkbcommon`、`wayland`、`cairo`、`pango`（若安装 `zeta-gui`，还需 `webkit2gtk-4.1` 与 `gtk3`）。如需卸载，在解压目录执行 `./uninstall.sh`（会保留 `~/.config/zeta` 与用户数据）。

#### 方式三：Arch Linux（本地 `makepkg` 拆包安装）

仓库 [packaging/arch/](packaging/arch/) 已内置预编译包（`zeta-ime-bin` / `zeta-ime-gui-bin`）与源码包（`zeta-ime` / `zeta-ime-gui`）两套 PKGBUILD：

> **关于 AUR**：由于 AUR 官方目前暂停了新账户注册，暂无法推送至 AUR；你可以直接使用 `makepkg` 在本地构建并安装完全一致的包：

```bash
git clone https://github.com/lxbme/Zeta.git
cd Zeta/packaging/arch

# 推荐：直接打包 GitHub Releases 预编译二进制（秒装，x86_64）
makepkg -p PKGBUILD-bin -si

# 或从源码编译安装（x86_64 / aarch64）
makepkg -si
```

#### 手动启用与首次配置（适用于方式二 / 三）

1. **停止其他 Wayland 输入法**（如 `fcitx5` / `ibus`），确保 `zeta-wayland` 独占 `zwp_input_method_v2`。
2. **初始化配置并启动 systemd 用户服务**：
   ```bash
   zeta-cli init
   systemctl --user daemon-reload
   systemctl --user enable --now zeta-daemon.service zeta-wayland.service
   ```
3. **拉取词库与配置本地模型** —— 启动 **`zeta-gui`** 跟随 3 步开箱向导完成，或通过 CLI 执行：
   ```bash
   # 一键拉取现代中文词库（雾凇拼音 rime-ice + 万象 N-gram 语法模型）
   zeta-cli init --fetch-dict
   systemctl --user restart zeta-daemon.service

   # 可选：安装内置 llama-server 运行时（自动识别 Vulkan/CPU）与推荐本地模型
   zeta-cli models install-runtime
   zeta-cli models download qwen3-1.7b-q4
   zeta-cli models use managed --target qwen3-1.7b-q4 --persist
   ```
4. **运行体检确认状态健康**：
   ```bash
   zeta-cli doctor
   ```

---

## 日常使用

### 常用快捷键

`~/.config/zeta/config.toml` 中的快捷键设置会在保存后自动生效。

| 快捷键 | 功能说明 |
| :--- | :--- |
| `Space` / 句末标点 | 在 `stream_replace` 模式下保留英文/代码，原地替换中文或中英混排片段 |
| `preedit_popup` 模式下的空格 | 确认当前高亮候选。连续确认默认英文候选时，词与词之间保留空格，普通英文末尾的确认键不额外插入空格。`make test ` 等命令片段保留输入的空格。 |
| `Tab` | 在 `stream_replace` 模式下，输入小写全拼后或刚刚上屏时，打开本地候选栏。可选整句、词组或单字，选完一部分后继续选剩余拼音。在 `preedit_popup` 模式下切换候选语言。 |
| `Shift+Tab` | 在 `preedit_popup` 模式下，或拼音与英文单词重合时，打开同一套手动候选栏。 |
| 候选栏内 | `1`–`9` 或空格选字词，`-` / `=` 翻页，退格撤回上一步，`Esc` 取消。全部选完后才一次上屏。 |
| `Alt+Backspace` | **撤回并翻转**：将刚替换的文本还原为原始英文（或翻转语言），并记录温和偏好 |
| `Alt+Return` | 原地采纳异步 L3 语义校验给出的纠错建议 |
| `Enter` / `Return` | 在 `preedit_popup` 模式下将当前拼写原样上屏。如需输入 `he` 并在后面留一个空格，输入 `he` 后先按回车，再按空格。 |

输入人名或生僻字时，用 `1`–`9` 或空格选字，`-`/`=` 翻页，`Backspace` 回到上一个音节，`Esc` 退回原拼音。可用单引号指定音节分界，如 `xi'an`。选完最后一个字后，整词一次上屏，Zeta 会在当前会话中记住这次选择 30 分钟。

### 常用 CLI 运维命令

```bash
zeta-cli doctor                           # 系统与守护进程体检（daemon、Rime、LLM、窗口追踪）
zeta-cli stats                            # 查看本地零明文延迟 P50/P99 与路由遥测
zeta-cli mode stream --persist            # 热切换输入模式（stream / popup）
zeta-cli semantic suggest --persist       # 热切换 L3 语义校验（suggest / auto / off）
zeta-cli theme preset macos-dark          # 切换悬浮胶囊主题（macos-light / macos-dark / catppuccin-mocha / catppuccin-latte / tokyo-night）
zeta-cli models list                      # 查看本地 GGUF 模型目录、运行时与当前后端
zeta-cli memory list                      # 查看已学习的纠错记忆（支持 forget <raw> / clear）
```

---

## 配置与常见问题

<details>
<summary><strong>从源码构建与离线回归测试</strong></summary>

```bash
# Arch Linux 编译依赖（核心）：librime libxkbcommon wayland cairo pango
cargo test --workspace
cargo build --release --bin zeta-daemon --bin zeta-wayland --bin zeta-cli

# 可选 Tauri v2 控制中心（Arch 依赖：webkit2gtk-4.1 gtk3 nodejs pnpm）：
cd apps/zeta-gui
pnpm install --frozen-lockfile
pnpm tauri build --no-bundle
```

运行离线回归基准测试（56 组真实场景用例）：

```bash
zeta-cli bench -f benchmarks/cases.json
zeta-cli bench -f benchmarks/cases_phase2.json --stream
```

</details>

<details>
<summary><strong>配置文件与数据目录说明</strong></summary>

| 路径 | 用途 |
| :--- | :--- |
| `~/.config/zeta/config.toml` | 主配置（快捷键、应用分类、L2/L3 模型配置、隐私策略），参考 [config/zeta.example.toml](config/zeta.example.toml) |
| `~/.config/zeta/theme.toml` | 悬浮胶囊配色、字体、圆角与提示时长，参考 [config/theme.example.toml](config/theme.example.toml) |
| `~/.config/zeta/user_words.txt` | 个人词库与领域热词（修改后自动热重载） |
| `~/.local/share/zeta/` | 已拉取的 Rime 词库（`rime-ice`）、内置 `llama-server` 运行时、GGUF 模型、SQLite 记忆与本地统计 |

修改 `config.toml`、`theme.toml` 或 `user_words.txt` 后约 2 秒内自动原子热重载（也可执行 `zeta-cli reload` 立即生效）。

</details>

<details>
<summary><strong>常见问题排查（FAQ）</strong></summary>

- **启动后无法呼出输入法或没有任何响应？**
  Wayland 的 `zwp_input_method_v2` 同一时间只允许一个输入法绑定。请确认 `fcitx5` / `ibus` 已完全退出且未被合成器自启，然后运行 `zeta-cli doctor` 排查。
- **Electron / Chromium / VS Code 里无法正常输入？**
  请确保应用以原生 Wayland 模式启动（如添加 `--enable-features=UseOzonePlatform --ozone-platform=wayland --enable-wayland-ime` 或 `--wayland-text-input-version=3`）。若个别客户端在原地替换时存在抖动，可将其窗口类加入 `config.toml` 的 `stream_fallback_apps` 自动回退到 `preedit_popup`。
- **没有独显或内存较小的轻薄本能否流畅使用？**
  完全可以：既可关闭 L2 仅用纯本地 L0+L1（`zeta-cli models use off --persist`），也可选用轻量 CPU 友好模型 `qwen3-0.6b-q4`（约 462 MB）或 `qwen2.5-0.5b-q4`（约 398 MB）。

### Arch Linux 下的 QQ（`linuxqq`）

如果 Zeta 能识别 QQ 窗口，但在聊天框里输入 `nihao` 并按空格后仍然是拼音，先检查 QQ 是否运行在 XWayland 下。

```bash
ps -C qq -o args= | grep -oE -- '--ozone-platform=[^ ]+' | sort -u
```

如果输出包含 `--ozone-platform=x11`，新建或编辑 `~/.config/qq-flags.conf`（若已设置 `XDG_CONFIG_HOME`，则使用 `$XDG_CONFIG_HOME/qq-flags.conf`）。`linuxqq` 启动器按行读取参数。每行写一项，替换冲突参数，保留其他设置。

```text
--ozone-platform=wayland
--enable-wayland-ime
--wayland-text-input-version=3
```

从系统托盘彻底退出 QQ，再用 `linuxqq` 启动。重新运行上面的命令，确认输出为 `--ozone-platform=wayland`。

使用 `stream_replace` 模式，在空白聊天框里输入 `nihao` 并按空格，拼音应被替换成“你好”等中文。清空草稿即可，无需发送。

</details>

---

## 路线图

- ✅ **Phase 1–2**：跨平台 Rust 核心引擎、`librime` + 雾凇拼音 + 万象 N-gram、流式替换模式、L2/L3 混合管线、隐私护栏、56 组回归基准测试。
- ✅ **Phase 3.1–3.3（Linux 产品化）** 已完成纯 Rust `zeta-wayland` 原生前端、分数缩放主题化悬浮胶囊、Waybar 托盘、多合成器窗口追踪（Hyprland / Sway / Niri / wlroots）、托管 `llama-server`、Tauri v2 控制中心与开箱向导、拆包与自动发布。
- **Phase 3.4（Windows）** Zeta 0.3.0 已提供原生 TSF 输入法、候选窗和离线安装包。CI 也已在 macOS 上测试共享组件。
- 🗓️ **Phase 4** 待 Windows 端输入稳定后，使用 Swift 和 `InputMethodKit` 开发 macOS 原生输入法，复用 Rust 核心和控制中心。

完整里程碑记录见 [docs/roadmap.md](docs/roadmap.md)。

---

## 致谢与许可协议

本项目得益于以下优秀的开源项目：[librime](https://github.com/rime/librime)、[rime-ice（雾凇拼音）](https://github.com/iDvel/rime-ice)、[wanxiang（万象语言模型）](https://github.com/amzxyz/RIME-LMDG)、[llama.cpp](https://github.com/ggml-org/llama.cpp) 以及 [Tauri](https://tauri.app/)。

基于 [MIT License](LICENSE) 开源发布。
