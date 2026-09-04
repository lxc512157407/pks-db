#!/bin/bash
# Miri memory safety check wrapper (plan41 #20, 2026-09-02)
# CI 口径: cargo +nightly miri test --lib crypto:: + MIRIFLAGS="-Zmiri-disable-isolation"
# WSL 环境：Cargo target-dir 默认指向 Windows D:/pks-cache 会挂，必须覆盖到 WSL 本地
set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

# 强制 WSL 本地 target-dir（避开 .cargo/config.toml 的 Windows 路径）
export CARGO_TARGET_DIR="$HOME/.cargo/workspace-target"

mkdir -p "$CARGO_TARGET_DIR"

cd "$REPO_ROOT"

echo "=== Miri: crypto module ==="
# -Zmiri-disable-isolation: 允许 I/O（文件系统等），与 CI 行为一致
# --lib: 只跑 lib tests，不跑 integration tests
exec cargo +nightly miri test --lib crypto:: -p pks-crypto "$@"
