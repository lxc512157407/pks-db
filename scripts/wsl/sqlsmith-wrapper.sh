#!/bin/bash
# sqlsmith wrapper (plan41 W1 差距 5：常驻化运营；2026-09-05 构建完成)
# 构建实录：clone --depth 1 + cmake + make（依赖 cmake/libpq-dev/libpqxx-dev）
# 二进制：/opt/sqlsmith/build/sqlsmith（16aad4e）
# 用法：
#   生成模式（无 DB，夜巡默认）：sqlsmith-wrapper.sh --dry-run --seed=$RANDOM --max-queries 2000
#   对打模式（连 pks pgwire）：SQLSMITH_TARGET="host=127.0.0.1 port=5433 dbname=pksdb" sqlsmith-wrapper.sh --seed=$RANDOM
set -e

SQLSMITH_DIR="/opt/sqlsmith"
SQLSMITH_BIN="$SQLSMITH_DIR/build/sqlsmith"

# 自构建兜底（clone 网络不稳时 wrapper 可独立重建）
if [ ! -x "$SQLSMITH_BIN" ]; then
    echo "[sqlsmith] Building sqlsmith (first-time setup)..."
    if [ ! -d "$SQLSMITH_DIR/.git" ]; then
        git clone --depth 1 https://github.com/anse1/sqlsmith.git "$SQLSMITH_DIR"
    fi
    cd "$SQLSMITH_DIR"
    for pkg in cmake libpq-dev libpqxx-dev; do
        dpkg -l "$pkg" >/dev/null 2>&1 || sudo apt-get install -y "$pkg"
    done
    mkdir -p build && cd build
    cmake .. -DCMAKE_CXX_FLAGS="-w"
    make -j"$(nproc)"
    echo "[sqlsmith] Build complete: $SQLSMITH_BIN"
fi

# --target 可由 SQLSMITH_TARGET 环境变量注入（夜巡对打 pks pgwire 时用）
ARGS=("$@")
if [ -n "$SQLSMITH_TARGET" ]; then
    ARGS+=("--target=$SQLSMITH_TARGET")
fi

exec "$SQLSMITH_BIN" "${ARGS[@]}"
