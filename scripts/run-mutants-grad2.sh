#!/usr/bin/env bash
# run-mutants-grad2.sh - mutation testing, second-tier targets (plan41 round 37, width 3)
#
# Grad 1 (pilot, run-mutants-pilot.sh) covered pks-sql-compat: 78.9% score,
# 663 mutants (2026-09-04). Grad 2 aims mutation testing at the *bug-dense*
# zone - files where SLT/DuckDB corpus sweeps actually found engine bugs, so
# each surviving mutant is a plausible regression anchor, not noise.
#
#   MUTANTS_TARGET=pks-common      ./scripts/run-mutants-grad2.sh   # *filter* (AllOf fix birthplace + filter parser)
#   MUTANTS_TARGET=pks-datafusion  ./scripts/run-mutants-grad2.sh   # router* + provider + scan + arrow_conv
#   MUTANTS_JOBS=4                 ./scripts/run-mutants-grad2.sh   # cap parallelism
#
# HARD PRECHECK (S5 three-layer root-cause lesson, 2026-09-03): a cfg-gated
# or compile-broken baseline produces the "all missed" illusion and wastes a
# full mutation run. Live example found 2026-09-13: pks-datafusion with
# --features sql-compat does NOT compile at HEAD (E0308 x2, colleague WIP) -
# the precheck refuses to start instead of emitting garbage data, and
# auto-unblocks once the feature chain compiles again.
#
# SCOPE MECHANISM NOTE (2026-09-13, replaced exclude-config approach): config
# `exclude_re` matches source file paths in **workspace-relative form**
# (`crates/pks-common/src/...`), so `^src/...` anchors silently exclude
# NOTHING (verified: 1868 mutants listed with an "exclude-everything" config).
# Command-line `-f/--file` include globs are matched the same way - use
# `*src/<name>.rs` shapes (leading `*` mandatory) or `*<substring>*`.
set -euo pipefail

TARGET="${MUTANTS_TARGET:-pks-common}"
JOBS_ARGS=()
if [[ -n "${MUTANTS_JOBS:-}" ]]; then
    JOBS_ARGS=(-j "${MUTANTS_JOBS}")
fi

# Per-target feature / test-filter / file-whitelist profile.
case "${TARGET}" in
    pks-common)
        # backend_utils/utils/filter.rs: FilterOp::AllOf fix birthplace (plan41 S7
        # round 4: DSQP multi-condition filters silently dropped / merged into
        # wrong Between bounds); protocol_types/filter/parser.rs: filter syntax.
        FEATURES=""
        TEST_FILTER=""
        FILES=(-f '*filter*')
        ;;
    pks-datafusion)
        # SLT-derived bug-dense zone (plan41 rounds 26-32):
        # router.rs QUALIFY dropped / DROP+CREATE stale schema;
        # router_utils.rs ORDER BY ordinal dropped / complex-statement misroute;
        # router_projection.rs DSQP projection order drift;
        # pks_provider.rs InList empty-delete; arrow_conv.rs Date/Timestamp ISO->null.
        # NOTE: router* modules are cfg(feature = "sql-compat") - precheck guards it.
        FEATURES="sql-compat"
        # TEST_FILTER 必须留空：FILES 白名单已限定 mutants 范围，这里再过滤测试会把
        # arrow_conv(20)/pks_provider(3) 等非 router 命名测试全部挡掉 → 80/105 测试
        # 不跑 → 这些文件 mutants 假性全 missed（2026-09-13 实测 657/894 missed 根因）。
        TEST_FILTER=""
        # ⚠️ glob 形态：cargo-mutants -f 匹配的是 workspace 相对路径（crates/.../src/...），
        # `*` 不跨 `/`，必须用 `**/xxx.rs` 形态匹配文件名的 basename。
        # DEBUG: *src/router.rs → 0, **/router.rs → 75 (cargo-mutants 27.1.0 实测)
        FILES=(-f '**/router.rs' -f '**/router_utils.rs' -f '**/router_projection.rs'
               -f '**/pks_provider.rs' -f '**/pks_scan_exec.rs' -f '**/arrow_conv.rs')
        ;;
    *)
        echo "unknown MUTANTS_TARGET=${TARGET} (expected pks-common | pks-datafusion)"; exit 2 ;;
esac

REPORT_DIR="benches/reports"
REPORT="${REPORT_DIR}/mutants_grad2_${TARGET}_$(date +%Y%m%d_%H%M%S).md"
mkdir -p "${REPORT_DIR}"

echo "=== run-mutants-grad2.sh ==="
echo "target=${TARGET} features=${FEATURES:-<default>} files=${FILES[*]}"

# ── HARD PRECHECK: baseline must compile AND the scoped mutants must exist ──
FEAT_ARGS=()
[[ -n "${FEATURES}" ]] && FEAT_ARGS=(--features "${FEATURES}")

echo "▶ precheck 1/3: baseline lib compiles..."
cargo test -p "${TARGET}" "${FEAT_ARGS[@]}" --lib --no-run
echo "▶ precheck 2/3: baseline tests runnable (filter: '${TEST_FILTER:-<all>}')..."
TEST_LIST=$(cargo test -p "${TARGET}" "${FEAT_ARGS[@]}" --lib ${TEST_FILTER:+${TEST_FILTER}} -- --list 2>/dev/null | grep -cE ': test$' || true)
if [[ "${TEST_LIST}" -eq 0 ]]; then
    echo "✗ PRECHECK FAILED: 0 tests under filter '${TEST_FILTER:-<all>}' for ${TARGET}."
    echo "  Refusing to run mutation testing on an empty baseline (all-missed illusion)."
    echo "  Check: cfg-gated tests? broken feature chain? (see S5 lessons, plan41 §10.1)"
    exit 3
fi
echo "✓ precheck passed: ${TEST_LIST} tests in baseline scope"
echo "▶ precheck 3/3: scoped mutant count (from repo root)..."
MUTANT_COUNT=$(cargo mutants --list -p "${TARGET}" "${FEAT_ARGS[@]}" "${FILES[@]}" 2>/dev/null | grep -c "replace\|delete" || true)
if [[ "${MUTANT_COUNT}" -eq 0 ]]; then
    echo "✗ PRECHECK FAILED: -f globs matched 0 mutants - glob shapes never match"
    echo "  workspace-relative paths (see SCOPE MECHANISM NOTE in header)."
    exit 3
fi
echo "✓ precheck passed: ${MUTANT_COUNT} mutants in scope"

# ── Mutation run ─────────────────────────────────────────────────────────────
# --gitignore true: worker copies must not drag tpch_data/target dirs (disk
#   blowout os error 112 twice, 2026-09-03). Exit 2 = some missed (normal).
# CARGO_TARGET_DIR guard (2026-09-13): 本机全局 CARGO_TARGET_DIR 指向主 target ——
# mutants scratch 继承它会把 mutant 编译产物写进主 target，且 cargo fingerprint
# 在并行 mutant job 间互相覆盖 → mutant 测试实际跑的是基线旧二进制（实测 log
# 铁证：每个 mutant 的 Running exe hash 全是基线的 aee9964fc1a12aa8 + 380 passed）
# → caught/missed 全部失真。修=专用持久 target（隔离主 target + 依赖缓存复用）。
# ⚠️ 专用 target 与 -j>1 不兼容：并行 job 的测试 exe 同名（metadata hash 不含源码
# 内容），A 跑测试时 exe 已被 B 重编译覆盖 → 结果随机互踩（实测 missed 38/42/30
# 三次全不同 + 手动应用 mutant 9 failed 而 mutants 判 missed 的铁证）。强制 -j 1。
MUTANTS_TARGET_DIR="${MUTANTS_TARGET_DIR:-D:/pks-cache/pks-db-mutants-target}"
if [[ -n "${MUTANTS_JOBS:-}" && "${MUTANTS_JOBS}" != "1" ]]; then
    echo "⚠️ MUTANTS_JOBS=${MUTANTS_JOBS} ignored: shared mutants target requires -j 1 (exe stomp race), forcing serial"
fi
JOBS_ARGS=(-j 1)
echo "▶ running cargo-mutants (file-whitelist scoped, target=${MUTANTS_TARGET_DIR}, serial)..."
set +e
(cd "crates/${TARGET}" && CARGO_TARGET_DIR="${MUTANTS_TARGET_DIR}" cargo mutants \
    ${FEATURES:+--features "${FEATURES}"} \
    --gitignore true \
    --timeout 120 \
    --build-timeout 900 \
    "${JOBS_ARGS[@]}" \
    "${FILES[@]}" \
    -- --lib ${TEST_FILTER}) 2>&1 | tee "${REPORT_DIR}/mutants_grad2_${TARGET}.log"
MUTANTS_EXIT=$?
set -e
echo "▶ cargo-mutants exit: ${MUTANTS_EXIT} (0=all caught, 2=some missed)"

# ── Report ───────────────────────────────────────────────────────────────────
SUMMARY_LINE=$(grep -aE '^[0-9]+ mutants tested in' "${REPORT_DIR}/mutants_grad2_${TARGET}.log" | tail -1 || true)
TOTAL=$(echo "${SUMMARY_LINE:-}" | grep -aoE '^[0-9]+' | head -1 || echo "?")
MISSED=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+ missed' | grep -aoE '[0-9]+' | head -1 || echo "?")
CAUGHT=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+ caught' | grep -aoE '[0-9]+' | head -1 || echo "?")
UNVIABLE=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+ unviable' | grep -aoE '[0-9]+' | head -1 || echo "?")

SCORE="?"
if [[ "${TOTAL:-?}" != "?" && "${CAUGHT:-?}" != "?" && "${TOTAL}" -gt 0 ]]; then
    SCORE=$(awk -v c="${CAUGHT}" -v t="${TOTAL}" 'BEGIN { printf "%.1f%%", c/t*100 }')
fi

{
    echo "# Mutation grad2 report - ${TARGET} ($(date '+%Y-%m-%d %H:%M:%S'))"
    echo ""
    echo "- scope: ${FILES[*]} (bug-dense zone, --file whitelist)"
    echo "- features: ${FEATURES:-<default>}, test filter: ${TEST_FILTER:-<all>}"
    echo "- baseline tests in scope: ${TEST_LIST}, scoped mutants: ${MUTANT_COUNT}"
    echo ""
    echo "## Summary"
    echo ""
    echo '| mutants | caught | missed | unviable | score |'
    echo '|---------|--------|--------|----------|-------|'
    echo "| ${TOTAL} | ${CAUGHT} | ${MISSED} | ${UNVIABLE} | ${SCORE} |"
    echo ""
    echo "## Missed mutants (each is a candidate regression anchor - write a test, do not widen the glob)"
    echo ""
    echo '```'
    grep -aE "MISSED" "${REPORT_DIR}/mutants_grad2_${TARGET}.log" | head -50 || true
    echo '```'
} > "${REPORT}"
echo "▶ report: ${REPORT}"

grep -aE "MISSED" "${REPORT_DIR}/mutants_grad2_${TARGET}.log" > "${REPORT_DIR}/mutants_grad2_${TARGET}_missed.txt" || true
echo "▶ missed list: ${REPORT_DIR}/mutants_grad2_${TARGET}_missed.txt"

exit 0
