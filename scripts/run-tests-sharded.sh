#!/usr/bin/env bash
# run-tests-sharded.sh — PKS-DB 测试分片运行器（P0：把"分 crate 跑"从 workaround 固化成正式策略）
#
# 背景（TEST_STANDARDS.md flaky 登记表）：全量 `cargo test --lib` 在 1.1 万测试下
# 会触发已知 segfault（进程内引擎实例累积超过分配器上限）。CI 已在
# .github/workflows/workspace-tests.yml 按 crate 分片；本脚本是**本地等价物**，
# 让开发者在本地也能安全跑全量，无需记忆"哪些不能一起跑"。
#
# 用法：
#   scripts/run-tests-sharded.sh            # 跑全部（fast + slow，slow 用更长超时）
#   scripts/run-tests-sharded.sh fast       # 仅轻量 crate（秒级~百秒）
#   scripts/run-tests-sharded.sh slow       # 仅慢 I/O 大户（nightly 档）
#   PKS_TEST_THREADS=4 scripts/run-tests-sharded.sh   # 覆盖并发度（默认 2）
#
# 原则（与项目纪律一致）：
#   - 默认 --test-threads=2（AGENTS.md 既有纪律：分模块跑 + 限线程）
#   - 每个 crate 独立进程：避免单进程累积数百引擎实例触发 fail-fast
#   - fuzz crate 排除（依赖 nightly 工具链，归 fuzz.yml）

set -u

THREADS="${PKS_TEST_THREADS:-2}"

# 轻量 crate（PR 即时反馈档，与 workspace-tests.yml fast-crates 对齐）
FAST_CRATES=(
  pks-common pks-learned-index pks-auth pks-protocol pks-hooks pks-plugin-core
  pks-obs pks-fulltext pks-spatial pks-matview pks-ai pks-approx pks-config
  pks-loom-models
)

# 慢 I/O 大户 + 重 feature 面（nightly 档）
SLOW_CRATES=(
  "pks-bitcask:"
  "pks-storage:"
  "pks-mcp:"
  "pks-datafusion:"
  "pks-sql-compat:"
  "pks-executor:"
  "pks-engine:"
  "pks-distributed:"
  "pks-crypto:--features crypto-gm"
  "pks-graph:"
  "pks-pgwire:--features pg-wire"
  "pks-vector:--features vector-search"
  "pks-gpu:--features gpu"
  "pks-auth:--features crypto-gm"
)

run_crate() {
  local crate="$1"
  local features="${2:-}"
  echo "================================================================"
  echo ">> cargo test --lib -p $crate $features -- --test-threads=$THREADS"
  echo "================================================================"
  # shellcheck disable=SC2086
  if ! cargo test --lib -p "$crate" $features -- --test-threads="$THREADS"; then
    echo "!!! FAILED: $crate $features"
    return 1
  fi
  return 0
}

MODE="${1:-all}"
FAILED=0

if [ "$MODE" = "fast" ] || [ "$MODE" = "all" ]; then
  for c in "${FAST_CRATES[@]}"; do
    run_crate "$c" "" || FAILED=1
  done
fi

if [ "$MODE" = "slow" ] || [ "$MODE" = "all" ]; then
  for entry in "${SLOW_CRATES[@]}"; do
    # 形如 "crate:--features x"
    crate="${entry%%:*}"
    feats="${entry#*:}"
    [ "$feats" = "$crate" ] && feats=""
    run_crate "$crate" "$feats" || FAILED=1
  done
fi

if [ "$FAILED" -ne 0 ]; then
  echo "================================================================"
  echo "!!! 有 crate 测试失败，详见上方输出。"
  exit 1
fi

echo "================================================================"
echo ">> 全部分片测试通过。"
echo ">> 注意：本脚本只跑 crate lib 面；顶层 tests/ 集成与 e2e 归 ci.yml /"
echo ">> workspace-tests.yml（含 pgwire 驱动 e2e、SLT corpus gate 等）。"
exit 0
