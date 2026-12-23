#!/usr/bin/env bash
# Check resolved dependencies, including target-specific and transitive ones.
set -euo pipefail
check_tree() {
    local target=$1 package=$2 forbidden=$3 tree
    shift 3
    tree=$(cargo tree --locked "$@" --target "$target" -p "$package" -e normal --prefix none)
    if grep -E "^($forbidden) " <<<"$tree"; then
        echo "Unexpected dependency of $package on $target" >&2
        return 1
    fi
}
engine='zeta-core|zeta-personal|zeta-rime|rusqlite|libsqlite3-sys'
desktop='wayland-client|xkbcommon|pango|pangocairo|cairo-rs'
for target in x86_64-unknown-linux-gnu x86_64-pc-windows-msvc aarch64-apple-darwin; do
    check_tree "$target" zeta-protocol "$engine|$desktop"
    check_tree "$target" zeta-client "$engine|$desktop|zeta-linux|zeta-frontend|zeta-assets|zeta-asr|zeta-llm" --all-features
    check_tree "$target" zeta-frontend "$engine|$desktop|zeta-protocol|zeta-linux|zeta-platform|zeta-assets|zeta-asr|zeta-llm|tokio|reqwest"
    check_tree "$target" zeta-platform "$engine|$desktop|zeta-linux"
    check_tree "$target" zeta-asr "$engine|$desktop|zeta-linux"
    check_tree "$target" zeta-assets "$engine|$desktop|zeta-linux"
done
check_tree x86_64-unknown-linux-gnu zeta-wayland "$engine"
check_tree x86_64-pc-windows-msvc zeta-tsf "$engine|$desktop|zeta-linux|zeta-windows|zeta-assets|zeta-asr|tokio|reqwest"
check_tree x86_64-pc-windows-msvc zeta-windows "$engine|$desktop|zeta-linux|zeta-client|zeta-frontend"
for target in x86_64-unknown-linux-gnu x86_64-pc-windows-msvc; do
    check_tree "$target" zeta-capsule "$engine|zeta-client|zeta-protocol|zeta-linux|zeta-windows|wayland-client|tokio|reqwest"
done

# Frontend decisions cannot open an IPC connection. Each application selects
# its client API independently, even when a workspace build unifies features.
direct() {
    cargo tree --locked --manifest-path "$1" "${@:2}" --depth 1 -e normal --prefix none --format '{p} [{f}]' | tail -n +2
}
shared=$(direct crates/zeta-frontend/Cargo.toml)
if [[ "$shared" != "zeta-types "* || "$shared" == *$'\n'* || "$shared" == *"config"* ]]; then
    echo "The shared frontend may depend only on zeta-types without config" >&2
    exit 1
fi
check_client() {
    local deps
    deps=$(direct "$1" "${@:3}")
    if grep -q '^zeta-protocol ' <<<"$deps" || ! grep -Eq "^zeta-client .*\\[$2\\]$" <<<"$deps"; then
        echo "$1 must use the $2 client API without direct protocol access" >&2
        exit 1
    fi
}
check_client frontends/zeta-wayland/Cargo.toml 'input,tray'
check_client frontends/zeta-tsf/Cargo.toml 'input' --target x86_64-pc-windows-msvc
check_client apps/zeta-gui/src-tauri/Cargo.toml 'control,tray'
