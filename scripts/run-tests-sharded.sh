#!/usr/bin/env bash
# run-tests-sharded.sh — PKS-DB 测试分片运行器（P0：把"分 crate 跑"从 workaround 固化成正式策略）
#
# 背景（TEST_STANDARDS.md §5.1）：全量 `cargo test --lib` 过去在单进程内会触发
# segfault——根因是 `AuditLogManager` 缺 `impl Drop`，每实例的 `pks-audit-writer`
# 后台线程被 detach 并保活整套 storage，并发存活大量实例时累积撑爆分配器。
# **该根因已根治**（manager_gc.rs 现 `impl Drop` 同步 join 线程并释放 storage）。
# 因此 `--test-threads` 现已可安全提高，2 线程限制原本是在遮审计线程累积。
# CI 仍在 .github/workflows/workspace-tests.yml 按 crate 分片；本脚本是**本地等价物**。
# 注意：Windows 下 journal/vlog 临时文件 mmap + `delete_on_drop` 有独立清理 flake
# （os error 5，非 segfault），与线程数无关；如遇可重试或设更高超时。
#
# 用法：
#   scripts/run-tests-sharded.sh            # 跑全部（fast + slow，slow 用更长超时）
#   scripts/run-tests-sharded.sh fast       # 仅轻量 crate（秒级~百秒）
#   scripts/run-tests-sharded.sh slow       # 仅慢 I/O 大户（nightly 档）
#   PKS_TEST_THREADS=8 scripts/run-tests-sharded.sh   # 覆盖并发度（默认 2，现已可安全提高）
#
# 原则：
#   - 默认 --test-threads=2（保守基线；segfault 已无关，仅为减少 Windows 临时文件 flake 概率）
#   - 每个 crate 独立进程：测试隔离 + 内存边界，非 segfault 规避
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
