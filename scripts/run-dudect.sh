#!/bin/bash
# dudect 时序泄露检测本地预检脚本（Plan 14 S14.5）
#
# 在提交前本地运行 dudect 时序测试，防止引入时序泄露。
# CI 也会运行同样的检测（.github/workflows/ci.yml 的 dudect-timing job）。
#
# 注意：dudect bench 位于插件 crate plugins/sec-xinchuang（避免主 crate 循环依赖 D.4 问题 1），
#       通过 --manifest-path 运行，而非 --features sec-xinchuang。
#
# 前置条件：
#   - pks-plugin-sec-xinchuang crate 已创建（S14.7）
#   - bench 文件存在（sm4_timing.rs / sm2_timing.rs / sm2_sign_timing.rs）
#   - Python 3 可用（解析脚本依赖）
#
# 用法:
#   bash scripts/run-dudect.sh           # 运行全部 dudect bench（release 模式）
#   bash scripts/run-dudect.sh sm4       # 只运行 SM4 时序测试
#   bash scripts/run-dudect.sh sm2       # 只运行 SM2 时序测试
#   bash scripts/run-dudect.sh sign      # 只运行 SM2 签名时序测试
#   bash scripts/run-dudect.sh --check   # 只检查环境是否就绪（不运行 bench）
#
# 通过标准：|tau| < 0.20（学术界常量时间阈值，Reparaz et al. 2017）

set -euo pipefail

THRESHOLD=0.20
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
PLUGIN_MANIFEST="$PROJECT_ROOT/plugins/sec-xinchuang/Cargo.toml"
REPORT_DIR="$PROJECT_ROOT/target/dudect-reports"

cd "$PROJECT_ROOT"

# --- 环境检查 ---

check_environment() {
    local missing=0

    if ! command -v python3 &>/dev/null; then
        echo "ERROR: python3 未找到（解析脚本依赖）" >&2
        missing=1
    fi

    if ! command -v cargo &>/dev/null; then
        echo "ERROR: cargo 未找到" >&2
        missing=1
    fi

    if [ ! -f "$PLUGIN_MANIFEST" ]; then
        echo "ERROR: 插件 Cargo.toml 不存在: $PLUGIN_MANIFEST" >&2
        echo "       请确认 plugins/sec-xinchuang/ 目录存在" >&2
        missing=1
    fi

    return $missing
}

# --- 运行单个 bench 并解析 ---

run_bench() {
    local bench_name="$1"
    local report_file="$REPORT_DIR/${bench_name}_timing.txt"

    echo ""
    echo "=== 运行 $bench_name 时序测试（release 模式）==="

    if ! cargo bench --manifest-path "$PLUGIN_MANIFEST" --bench "$bench_name" --release \
        > "$report_file" 2>&1; then
        echo "ERROR: $bench_name bench 运行失败" >&2
        echo "       报告: $report_file" >&2
        return 1
    fi

    echo "--- 解析结果 ---"
    python3 "$SCRIPT_DIR/parse_dudect.py" "$report_file" --threshold "$THRESHOLD"
}

# --- 主逻辑 ---

mkdir -p "$REPORT_DIR"

# 只检查环境模式
if [ "${1:-}" = "--check" ]; then
    echo "检查 dudect 运行环境..."
    if check_environment; then
        echo "环境就绪"
        exit 0
    else
        echo "环境不完整（见上方 ERROR）"
        exit 1
    fi
fi

# 正常运行需要完整环境
if ! check_environment; then
    echo "ERROR: 环境不完整，运行 'bash scripts/run-dudect.sh --check' 查看详情" >&2
    exit 1
fi

TARGET="${1:-all}"
EXIT_CODE=0

case "$TARGET" in
    sm4)
        run_bench "sm4_timing" || EXIT_CODE=1
        ;;
    sm2)
        run_bench "sm2_timing" || EXIT_CODE=1
        ;;
    sign)
        run_bench "sm2_sign_timing" || EXIT_CODE=1
        ;;
    ops)
        run_bench "sm2_ops_timing" || EXIT_CODE=1
        ;;
    all)
        run_bench "sm4_timing" || EXIT_CODE=1
        run_bench "sm2_timing" || EXIT_CODE=1
        run_bench "sm2_sign_timing" || EXIT_CODE=1
        run_bench "sm2_ops_timing" || EXIT_CODE=1
        ;;
    *)
        echo "用法: bash scripts/run-dudect.sh [sm4|sm2|sign|all|--check]" >&2
        exit 1
        ;;
esac

echo ""
echo "报告目录: $REPORT_DIR"
if [ "$EXIT_CODE" -eq 0 ]; then
    echo "dudect 时序检测: 全部通过"
else
    echo "dudect 时序检测: 有测试超标（见上方 FAIL）" >&2
fi

exit $EXIT_CODE
