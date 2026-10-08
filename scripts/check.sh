#!/usr/bin/env bash
# check.sh — PKS-DB 测试/门禁单一可信入口（P1：回答"我改了 X,必须跑什么"）
#
# 原则：本脚本只做**编排**,不重造逻辑——每个 scope 委托给既有脚本/workflow 等价物。
# 本地与 CI 同源：CI 的 job 就是调这些同一批入口。
#
# 用法：
#   scripts/check.sh <scope>
#
# scope 一览（改了什么 → 跑什么）：
#   quick   语法/类型门（任何 Rust 改动的最低门槛）      → cargo check --lib
#   unit    轻量 crate lib 测试（PR 即时反馈档）         → run-tests-sharded.sh fast
#   slow    慢 I/O 大户 crate 测试（nightly 档）         → run-tests-sharded.sh slow
#   all     全部 crate 分片（fast + slow）               → run-tests-sharded.sh
#   integ   顶层 tests/ 集成测试（指定 target 或跑常用集）→ cargo test --test <t>
#   tla     TLA+ 规约（改 election/lease/membership/wal/txn 后必跑）→ run-tlaplus.sh
#   chaos   混沌/故障注入（周期 CI 语义,串行）           → chaos_nemesis_tests
#   audit   静态门禁全家桶（命名/注释密度/泄密/重复度等）
#
# 内存纪律（AGENTS.md Cargo 双门）：本脚本每个 scope 串行执行,不并发起 cargo;
# 起跑前置内存门由各被委托脚本/操作者负责（free ≥ 任务峰值 + 3~8GB 余量）。

set -euo pipefail
cd "$(dirname "$0")/.."

SCOPE="${1:-}"
usage() { sed -n '2,30p' "$0"; exit 1; }

THREADS="${PKS_TEST_THREADS:-2}"

run_integ() {
  # 用法: check.sh integ [test_target ...]（缺省跑常用核心集）
  if [ $# -gt 0 ]; then
    for t in "$@"; do
      cargo test --test "$t" -- --test-threads="$THREADS"
    done
  else
    for t in common_tests p0_core_tests dispatch_tests; do
      cargo test --test "$t" -- --test-threads="$THREADS"
    done
  fi
}

case "$SCOPE" in
  quick)
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" cargo check --lib
    ;;
  unit)
    exec scripts/run-tests-sharded.sh fast
    ;;
  slow)
    exec scripts/run-tests-sharded.sh slow
    ;;
  all)
    exec scripts/run-tests-sharded.sh
    ;;
  integ)
    shift || true
    run_integ "$@"
    ;;
  tla)
    exec bash scripts/run-tlaplus.sh
    ;;
  chaos)
    cargo test --features sql-full,nemesis-faults --test chaos_nemesis_tests -- --test-threads=1 --ignored
    ;;
  audit)
    for s in check-test-naming.sh check-comment-density.sh check-secrets.sh \
             check-duplication.sh check-unimplemented.sh check-root-cleanliness.sh \
             check-repo-registry.sh; do
      echo "== $s =="
      bash "scripts/$s"
    done
    ;;
  *)
    echo "未知 scope: '${SCOPE}'（或未提供）" >&2
    usage
    ;;
esac
