#!/bin/bash
# 铁律 29：测试闭环完整性检查
#
# 扫描 tests/test-willing.md，对标记为 "✅ 已完成" 的 crypto/* 与 protocol/* 模块
# 强制要求走完阶段 2 及以上（proptest 不变量 + KAT + 边界）。
# 仅完成阶段 1（覆盖率）的模块禁止标记 ✅ 已完成。
#
# 适配 test-willing.md 的两种表格结构：
#   1. 汇总表：`| <模块组> | <测试文件> | <测试数> | <覆盖内容> | 阶段 1-2 完成 |`
#   2. 单文件表：`| src/crypto/xxx.rs | ✅ 已完成 — 91.92% (...) | ... |`
#
# 判定规则（仅对 crypto/ 与 protocol/ 路径强制）：
#   - 含 "阶段 [2-4]" 字样                    → 通过
#   - 含加固证据（proptest / KAT / 不变量 / 边界）→ 容错通过（Warning）
#   - 仅含覆盖率数字、无任何加固证据            → Error，阻断 PR
#
# 用法: bash scripts/check-test-closure.sh [test-willing.md 路径]
# 默认: tests/test-willing.md
# 环境:
#   PKS_TEST_CLOSURE_WARN_ONLY=1   仅输出 Warning 不阻断（过渡期使用）

set -euo pipefail

MD_FILE="${1:-tests/test-willing.md}"
WARN_ONLY="${PKS_TEST_CLOSURE_WARN_ONLY:-0}"

if [ ! -f "$MD_FILE" ]; then
    echo "ERROR: 未找到 $MD_FILE" >&2
    exit 1
fi

echo "== 铁律 29 测试闭环完整性检查 =="
echo "  扫描文件: $MD_FILE"
echo "  模式:     $([ "$WARN_ONLY" = "1" ] && echo 'Warning（不阻断）' || echo 'Error（阻断 PR）')"
echo ""

VIOLATIONS=0
WARNINGS=0

# 仅扫描含 ✅ 已完成 的行
# 对每一行判断是否属于 crypto/ 或 protocol/ 路径
while IFS= read -r line; do
    # 跳过规则说明行（如 "禁止只走阶段 1 就标记 ✅ 已完成"）
    # 这类行是规则文档说明，不是模块状态记录
    case "$line" in
        *"禁止"*|*"必须"*|*"说明"*|*"原则"*|*"规则"*|*"详见"*) continue ;;
    esac

    # 判断该行是否关联 crypto/ 或 protocol/ 路径
    # 汇总表第一列可能是 "crypto 数学"、"protocol/filter" 等
    # 单文件表第一列是 "src/crypto/xxx.rs" 或 "src/protocol/xxx.rs"
    is_target=0
    case "$line" in
        *crypto/*|*"crypto "*|*"crypto	"*) is_target=1 ;;
        *protocol/*|*"protocol "*|*"protocol	"*) is_target=1 ;;
    esac

    [ "$is_target" -eq 0 ] && continue

    # 规则 1：含 "阶段 [2-4]" 字样 → 通过
    if echo "$line" | grep -qE '阶段 ?[2-4]'; then
        continue
    fi

    # 规则 2：含加固证据关键词 → 容错通过（Warning）
    # 加固证据：阶段 2 的典型产物（proptest 不变量 / KAT / 边界 / 错误路径 / rstest 参数化等）
    if echo "$line" | grep -qE 'proptest|KAT|不变量|边界|rstest|fuzz|变异|mutation|AAA|参数化|错误路径|失败路径|回归|往返'; then
        echo "⚠️  Warning: crypto/protocol 模块标记 ✅ 但未显式标注阶段，已含加固证据（容错通过）:"
        echo "    $line" | head -c 200
        echo ""
        WARNINGS=$((WARNINGS + 1))
        continue
    fi

    # 规则 3：仅覆盖率、无加固证据 → 违规
    echo "❌ 违规: crypto/protocol 模块标记 ✅ 已完成，但缺少阶段 2+ 加固证据（proptest/KAT/边界）:"
    echo "    $line" | head -c 200
    echo ""
    VIOLATIONS=$((VIOLATIONS + 1))
done < <(grep '✅ 已完成' "$MD_FILE")

echo ""
echo "== 检查结果 =="
echo "  Warning: $WARNINGS 条"
echo "  违规:    $VIOLATIONS 条"

if [ "$VIOLATIONS" -gt 0 ]; then
    if [ "$WARN_ONLY" = "1" ]; then
        echo ""
        echo "⚠️  发现 $VIOLATIONS 条违规，但 WARN_ONLY=1 模式不阻断 PR。"
        echo "    请尽快补齐阶段 2+ 加固（proptest 不变量 ≥3 + KAT + 边界）。"
    else
        echo ""
        echo "❌ 铁律 29 违规：crypto/protocol 模块未走完测试闭环。"
        echo "    只完成覆盖率（阶段 1）的模块应标记为「覆盖率达标，待加固」，"
        echo "    禁止标记 ✅ 已完成。"
        echo "    参考 .trae/rules/project_rules.md 铁律 29 详解。"
        exit 1
    fi
fi

echo "OK: 测试闭环完整性检查通过"
