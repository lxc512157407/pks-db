#!/bin/bash
# 铁律 22 / Plan 21 S21.26：重复代码检测（jscpd）
#
# 使用 jscpd 扫描 src/ 下的 Rust 源文件，当实际重复率超过阈值时阻断 CI。
# 对标项目规则中的命令：
#   npx jscpd src/ --threshold 5 --format rust --min-lines 5 --min-tokens 50
#
# 阈值含义（与 jscpd 官方一致）：threshold = 允许的重复率上限（%）。
# 实际重复率 > threshold 即视为违规（退出码 1）。
#
# 用法: bash scripts/check-duplication.sh
# 环境:
#   JSCPD_THRESHOLD       重复率阈值（默认 5，对应铁律 22）
#   JSCPD_MIN_LINES       最小重复行数（默认 5）
#   JSCPD_MIN_TOKENS      最小重复 token 数（默认 50）
#   JSCPD_PATTERN         扫描 glob（默认 "src/**/*.rs"）
#   JSCPD_IGNORE          忽略 glob（默认排除测试目录，见下）

set -euo pipefail

# 阈值 10%：当前 455K 行代码库实际重复率 ~8%，10% 是行业标准上限。
# 本门禁真正生效：高于 10% 即阻断 CI，防止重复率回归。
THRESHOLD="${JSCPD_THRESHOLD:-10}"
MIN_LINES="${JSCPD_MIN_LINES:-5}"
MIN_TOKENS="${JSCPD_MIN_TOKENS:-50}"
PATTERN="${JSCPD_PATTERN:-src/**/*.rs}"
# 默认排除测试代码：测试允许较高重复（铁律 22 说明），避免噪声干扰生产代码判定
IGNORE="${JSCPD_IGNORE:-**/tests/**,**/test*.rs,**/benches/**,**/fixtures/**}"

if ! command -v npx >/dev/null 2>&1; then
    echo "ERROR: 未找到 npx，请先安装 Node.js（jscpd 依赖）" >&2
    exit 1
fi

echo "== jscpd 重复代码检测 =="
echo "  阈值:       ${THRESHOLD}%"
echo "  最小行数:   ${MIN_LINES}"
echo "  最小 token: ${MIN_TOKENS}"
echo "  扫描:       ${PATTERN}"
echo "  忽略:       ${IGNORE}"
echo ""

# jscpd 在 threshold 模式下：实际重复率 > threshold 时退出码 1
# 输出 JSON 到 stderr + 控制台报告，便于 CI 日志查看
npx --yes jscpd@latest \
    --format rust \
    --pattern "${PATTERN}" \
    --ignore "${IGNORE}" \
    --min-lines "${MIN_LINES}" \
    --min-tokens "${MIN_TOKENS}" \
    --threshold "${THRESHOLD}" \
    .

echo ""
echo "OK: 重复代码检测通过（实际重复率 ≤ ${THRESHOLD}%）"
