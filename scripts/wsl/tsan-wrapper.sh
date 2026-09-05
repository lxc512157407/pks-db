#!/bin/bash
# TSan wrapper (plan41 W2-7, 差距 5 后半：常驻化运营)
# WSL 本地 TSan 档：Windows MSVC 无 TSan，夜巡在 WSL 侧跑（quality.yml CI 档的本地对照）。
# 用法（WSL 内，仓库根目录）：
#   bash scripts/wsl/tsan-wrapper.sh pks-engine        # 单模块
#   bash scripts/wsl/tsan-wrapper.sh pks-engine pks-distributed  # 多模块
# 说明：
#   - TSan 编译很慢（全依赖重编），单模块一轮约 10-20 分钟；
#   - halt_on_error=0：收集全部报告再人工分类假阳性（首轮摸底口径）；
#   - 报告落 target/tsan/ 下，夜巡后人工审。
set -e
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$REPO_ROOT"
mkdir -p target/tsan

MODULES=("$@")
if [ ${#MODULES[@]} -eq 0 ]; then
    MODULES=(pks-engine pks-distributed)
fi

for mod in "${MODULES[@]}"; do
    echo "[tsan] === $mod start: $(date +%H:%M:%S) ==="
    # -Zsanitizer=thread 修改 ABI，依赖需全量重编（独立 target 前缀防污染常规构建缓存）
    if RUSTFLAGS="-Zsanitizer=thread" TSAN_OPTIONS="halt_on_error=0" \
        cargo +nightly test --lib -p "$mod" --target x86_64-unknown-linux-gnu -- --test-threads=2 \
        > "target/tsan/${mod}-tsan.log" 2>&1; then
        echo "[tsan] $mod: PASS (exit 0), log: target/tsan/${mod}-tsan.log"
    else
        code=$?
        echo "[tsan] $mod: FAIL (exit $code) — TSan 报告或编译失败，见 target/tsan/${mod}-tsan.log"
        grep -c "WARNING: ThreadSanitizer" "target/tsan/${mod}-tsan.log" || true
    fi
done
echo "[tsan] done: $(date +%H:%M:%S)"
