#!/usr/bin/env bash
# run-mutants-grad3.sh - mutation testing, third tier (plan41 §11.23, 2026-09-15 night)
#
# Grad 3 targets the surfaces just hardened in rounds §11.18~§11.20 — mutation
# survivors here directly measure how strong the NEW property/failpoint tests
# actually are (a surviving mutant in transaction.rs idempotency = the 11-test
# contract suite has a hole).
#
#   MUTANTS_TARGET=pks-executor     ./scripts/run-mutants-grad3.sh   # transaction.rs (idempotent commit + P2x cleanup)
#   MUTANTS_TARGET=pks-distributed  ./scripts/run-mutants-grad3.sh   # replication/* (failpoint injections + registry semantics)
#
# Inherits all grad2 infrastructure lessons: hard 3-layer precheck (compile /
# tests runnable / mutant count), workspace-relative glob shapes (`**/x.rs`),
# dedicated persistent target dir, FORCED serial (-j 1, exe stomp race 2026-09-13).
#
# §11.48 防复发双保险：
#   ① 本脚本 "-- --lib" 后缀（§11.23 补记二：跳过 doctest + 集成 tests 面重链）
#   ② 仓库级 .cargo/mutants.toml 的 additional_cargo_test_args=["--lib"]——
#      手敲 cargo mutants 命令（不经本脚本）也自动继承 --lib。
#   教训：漏 --lib 会跑全部测试 target，撞上 feature 门控测试（如
#   column_chunk_secure_tests 依赖 crypto-gm）把 baseline 打红——2026-09-17
#   曾因此白烧两轮（00:41 前 023000/004124 两轮 baseline 失败重跑）。
set -euo pipefail

TARGET="${MUTANTS_TARGET:-pks-executor}"
JOBS_ARGS=(-j 1)  # shared mutants target: serial only (see grad2 header)

case "${TARGET}" in
    pks-executor)
        # §11.20 idempotent-commit contract (txn_finalized guard rework) +
        # P2x failed-commit cleanup + txn_flush_workspace injection.
        # §11.45：加 vector-search/fulltext 解锁 table_needs_aux_index 5 个门控变异
        FEATURES="vector-search,fulltext"
        TEST_FILTER=""
        FILES=(-f '**/transaction.rs')
        ;;
    pks-distributed)
        # §11.19 failpoint injections (follower_apply_entries /
        # install_snapshot_send / install_snapshot_restore) + registry
        # semantics proptest. failpoints feature REQUIRED: failpoint_tests
        # module (and the injections themselves) only exist under it.
        FEATURES="failpoints"
        TEST_FILTER=""
        FILES=(-f '**/replication/follower.rs' -f '**/replication/snapshot.rs')
        ;;
    pks-storage-wal)
        # §11.38 WAL group_commit family (LSN reseeding / pre-enqueue
        # validation / hot-tune sentinels / byte-formula batching).
        # 注意：TARGET 同时用作 crates/${TARGET} 目录名与 -p 包名，故此处
        # 别名展开为真实包名 pks-storage。
        FEATURES=""
        TEST_FILTER=""
        FILES=(-f '**/wal/group_commit.rs' -f '**/wal/group_commit_batch.rs' -f '**/wal/group_commit_io.rs' -f '**/wal/reader.rs' -f '**/wal/types.rs')
        TARGET=pks-storage
        ;;
    *)
        echo "unknown MUTANTS_TARGET=${TARGET} (expected pks-executor | pks-distributed | pks-storage-wal)"; exit 2 ;;
esac

REPORT_DIR="$(pwd)/benches/reports"
REPORT="${REPORT_DIR}/mutants_grad3_${TARGET}_$(date +%Y%m%d_%H%M%S).md"
mkdir -p "${REPORT_DIR}"

echo "=== run-mutants-grad3.sh ==="
echo "target=${TARGET} features=${FEATURES:-<default>} files=${FILES[*]}"

FEAT_ARGS=()
[[ -n "${FEATURES}" ]] && FEAT_ARGS=(--features "${FEATURES}")

echo "▶ precheck 1/3: baseline lib compiles..."
cargo test -p "${TARGET}" "${FEAT_ARGS[@]}" --lib --no-run
echo "▶ precheck 2/3: baseline tests runnable..."
TEST_LIST=$(cargo test -p "${TARGET}" "${FEAT_ARGS[@]}" --lib -- --list 2>/dev/null | grep -cE ': test$' || true)
if [[ "${TEST_LIST}" -eq 0 ]]; then
    echo "✗ PRECHECK FAILED: 0 tests for ${TARGET} (cfg-gated? broken chain? see §10.1)"
    exit 3
fi
echo "✓ precheck passed: ${TEST_LIST} tests in baseline scope"
echo "▶ precheck 3/3: scoped mutant count..."
MUTANT_COUNT=$(cargo mutants --list -p "${TARGET}" "${FEAT_ARGS[@]}" "${FILES[@]}" 2>/dev/null | grep -c "replace\|delete" || true)
if [[ "${MUTANT_COUNT}" -eq 0 ]]; then
    echo "✗ PRECHECK FAILED: -f globs matched 0 mutants (glob shapes note in grad2 header)"
    exit 3
fi
echo "✓ precheck passed: ${MUTANT_COUNT} mutants in scope"

MUTANTS_TARGET_DIR="${MUTANTS_TARGET_DIR:-D:/pks-cache/pks-db-mutants-target}"
echo "▶ running cargo-mutants (target=${MUTANTS_TARGET_DIR}, serial)..."
set +e
(cd "crates/${TARGET}" && CARGO_TARGET_DIR="${MUTANTS_TARGET_DIR}" cargo mutants \
    -p "${TARGET}" \
    ${FEATURES:+--features "${FEATURES}"} \
    --gitignore true \
    --timeout 900 \
    --build-timeout 900 \
    "${JOBS_ARGS[@]}" \
    "${FILES[@]}" \
    --output "${REPORT%.md}.json" \
    -- --lib) 2>&1 | tail -20
# -- --lib（§11.23 修正补记二）：①跳过 doctest——pre-existing 文档示例失效
#   （shard_router/background 等 4 个）会挂掉基线；②跳过集成 tests 面构建——
#   aggregate_proptest 等大 exe 每个 mutant 全量重链（executor profile 3.5h
#   无产出的主因）。杀手测试全在 lib 内嵌（§11.19 failpoint_tests 等）。
MUTANTS_EXIT=$?
set -e

echo "▶ writing report ${REPORT}"
{
  echo "# Mutation grad3 — ${TARGET} ($(date '+%Y-%m-%d %H:%M'))"
  echo
  echo "- scope: ${FILES[*]}"
  echo "- features: ${FEATURES:-default}"
  echo "- exit: ${MUTANTS_EXIT} (2 = survivors exist, normal)"
  echo
  echo '```'
  cargo mutants --list -p "${TARGET}" ${FEAT_ARGS[@]+"${FEAT_ARGS[@]}"} "${FILES[@]}" 2>/dev/null | head -3
  echo '```'
} > "${REPORT}"

echo "=== done: exit=${MUTANTS_EXIT}, report=${REPORT} ==="
exit 0
