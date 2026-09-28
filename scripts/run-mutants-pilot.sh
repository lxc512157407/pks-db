#!/usr/bin/env bash
# run-mutants-pilot.sh — 变异测试试点（plan41 S5）
#
# 目标：先跑 parser + filter 纯函数 crate，摸清单模块 mutation score + 耗时。
# 范围：crates/pks-sqlparser/src + crates/pks-common/src/filter*（无 IO/无 tokio）
#
# 用法：
#   ./scripts/run-mutants-pilot.sh
#   MUTANTS_TARGET=pks-sqlparser ./scripts/run-mutants-pilot.sh
#   MUTANTS_JOBS=4 ./scripts/run-mutants-pilot.sh   # 限核跑（与 soak 等长跑任务并行时用）
#
set -euo pipefail

TARGET="${MUTANTS_TARGET:-pks-sql-compat}"
# 可选特性（不同 crate 需不同 features 才能跑起其测试；缺省空=不带 --features）。
# 经验（2026-09-03）：pks-sql-compat 不带 sql-compat 时默认特性下 cargo test 实跑 0 条
# → baseline 恒过 → 656 全 missed。故每个 target 必须显式带上能激活其测试的 features。
FEATURES="${MUTANTS_FEATURES:-}"
# 可选限核：MUTANTS_JOBS=N → cargo mutants -j N（默认全核；机上有 soak 等长跑任务时限核跑）
JOBS_ARGS=()
if [[ -n "${MUTANTS_JOBS:-}" ]]; then
    JOBS_ARGS=(-j "${MUTANTS_JOBS}")
fi
REPORT_DIR="benches/reports"
REPORT="${REPORT_DIR}/mutants_pilot_$(date +%Y%m%d_%H%M%S).md"

echo "=== run-mutants-pilot.sh ==="
echo "target=${TARGET}"
echo "report=${REPORT}"

mkdir -p "${REPORT_DIR}"

# 1. 安装 cargo-mutants（如未安装）
if ! cargo mutants --version &>/dev/null; then
    echo "▶ 安装 cargo-mutants..."
    cargo install cargo-mutants
fi

# 2. 跑变异测试（限 30 分钟，避免 overnight）
echo "▶ 运行变异测试（target=${TARGET}, gitignore=true, features='${FEATURES:-<无>}'）..."
cd "crates/${TARGET}"
# --gitignore：不拷贝 gitignore 匹配文件（tpch_data/49G、target-*/等），否则每路
# worker 整份拷贝巨型目录，6 路并发曾两次打爆 D:/F: 盘（os error 112，2026-09-03）
# --features datafusion-integration：16 条 date/spatial 测试被该 cfg 门控，默认特性
# 下 cargo test 实跑 0 条 → 首两轮 656 全 missed 的根因（2026-09-03 实锤：带 features
# 后 17 tests running / 17 passed 验证通过）
# 退出码：0=全杀，2=存在 missed（正常业务结果）——set -e 会掐死报告段，此处放行。
set +e
# -- --lib：仅跑 lib 单测（sql-compat 下 35 条）。tests/ 下 census8/10/12 为外部会话
# WIP 孤儿（import 的 19 个 preprocess_* 未在 lib 导出/实现，E0432 编译失败，2026-09-03），
# 挂全量 cargo test 会连坐 baseline；待其补齐导出后撤掉本参数纳入积分。
FEATURES_ARGS=()
if [[ -n "${FEATURES}" ]]; then
    FEATURES_ARGS=(--features "${FEATURES}")
fi
cargo mutants --timeout 30 --gitignore true "${FEATURES_ARGS[@]}" "${JOBS_ARGS[@]}" -- --lib 2>&1 | tee "../../${REPORT_DIR}/mutants_pilot.log"
MUTANTS_EXIT=$?
set -e
echo "▶ cargo-mutants 退出码：${MUTANTS_EXIT}（0=全杀，2=存在 missed）"
cd ../..

# 3. 解析结果（cargo-mutants 输出格式：`N mutants tested in Xs: M missed, U unviable`）
# 注意：log 可能含 ANSI/控制字符，grep 需加 -a 当作文本处理。
SUMMARY_LINE=$(grep -aE '^[0-9]+ mutants tested in' "${REPORT_DIR}/mutants_pilot.log" | tail -1 || true)
TOTAL=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+' | head -1 || echo "?")
MISSED=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+ missed' | grep -aoE '[0-9]+' | head -1 || echo "?")
UNVIABLE=$(echo "${SUMMARY_LINE:-}" | grep -aoE '[0-9]+ unviable' | grep -aoE '[0-9]+' | head -1 || echo "?")
if [[ "${TOTAL:-?}" != "?" && "${MISSED:-?}" != "?" && "${TOTAL}" -gt 0 ]]; then
    KILLED=$(( TOTAL - MISSED - UNVIABLE ))
    SCORE=$(awk "BEGIN {printf \"%.1f\", 100.0 * ${KILLED} / ${TOTAL}}")
else
    KILLED="?"
    SCORE="?"
fi

# 4. 写报告（printf 替代 heredoc：heredoc 与 set -euo pipefail 组合在
#    命令替换失败时静默 abort，曾连续两轮吞掉报告产出（2026-09-01 手工补写绕过））
LOG_TAIL=$(tail -5 "${REPORT_DIR}/mutants_pilot.log" 2>/dev/null || echo "(日志尾行读取失败)")
REPORT_DATE=$(date +%Y-%m-%d\ %H:%M:%S)
{
    printf '# 变异测试试点报告\n\n'
    printf -- '- 日期：%s\n' "${REPORT_DATE}"
    printf -- '- Target：%s\n' "${TARGET}"
    printf -- '- Features：%s\n' "${FEATURES:-<无>}"
    printf -- '- 超时：30 分钟\n\n'
    printf '## 结果\n\n'
    printf -- '- 总变异体：%s\n' "${TOTAL}"
    printf -- '- 杀死数：%s\n' "${KILLED}"
    printf -- '- 未杀变异体（missed）：%s\n' "${MISSED}"
    printf -- '- 不可构建（unviable）：%s\n' "${UNVIABLE}"
    printf -- '- Mutation Score：%s%%\n\n' "${SCORE}"
    printf '## 结论\n\n'
    printf -- '- 若 Score < 80%%：需补充测试覆盖未杀死的等价变异体\n'
    printf -- '- 若 Score >= 80%%：测试套件质量可接受\n\n'
    printf '## 耗时台账\n\n'
    printf '```\n%s\n```\n' "${LOG_TAIL}"
} > "${REPORT}"

echo ""
echo "📄 报告已写入 ${REPORT}"
if [[ -s "${REPORT}" ]]; then
    echo "✅ 变异测试试点完成"
else
    echo "❌ 报告为空——解析阶段出错，检查 ${REPORT_DIR}/mutants_pilot.log"
    exit 1
fi
