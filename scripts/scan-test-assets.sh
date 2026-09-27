#!/usr/bin/env bash
# scan-test-assets.sh — 测试资产堆积扫描器（P1：非破坏性）
#
# 背景（docs/test-system-audit-20260928.md 差距清单 P1）：tests/_eb_tmp_persistent_*、
# tests/audit_archive/、deepseek_audit/ 等"测试资产"长期堆积，无常态清理。
#
# 本脚本**只列出、不删除**（个人/项目文件清理遵循"先报告、后确认"纪律）。
# 输出候选清单与体积，供人工按 SOP（docs/test-asset-cleanup-sop.md）决策。
#
# 用法：bash scripts/scan-test-assets.sh

set -u

echo "================================================================"
echo "PKS-DB 测试资产堆积扫描（非破坏性，仅列出）"
echo "================================================================"

SCAN_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

echo
echo "## 1. tests/_eb_tmp_persistent_* （疑似构建/测试临时产物）"
if ls -d "$SCAN_ROOT"/tests/_eb_tmp_persistent_* >/dev/null 2>&1; then
  for d in "$SCAN_ROOT"/tests/_eb_tmp_persistent_*; do
    n=$(find "$d" -type f 2>/dev/null | wc -l | tr -d ' ')
    echo "   - $d  (文件数: $n)"
  done
else
  echo "   （无）"
fi

echo
echo "## 2. tests/audit_archive/ （历史 bug 验证/审计归档）"
if [ -d "$SCAN_ROOT/tests/audit_archive" ]; then
  n=$(find "$SCAN_ROOT/tests/audit_archive" -type f 2>/dev/null | wc -l | tr -d ' ')
  sz=$(du -sh "$SCAN_ROOT/tests/audit_archive" 2>/dev/null | cut -f1)
  echo "   - 文件数: $n  体积: $sz"
  echo "   建议：历史 repro 收敛进 corpus/pks-native 或删除；仅保留仍在用的回归用例。"
else
  echo "   （无）"
fi

echo
echo "## 3. deepseek_audit/ （深度审核批次归档）"
if [ -d "$SCAN_ROOT/deepseek_audit" ]; then
  n=$(find "$SCAN_ROOT/deepseek_audit" -type f 2>/dev/null | wc -l | tr -d ' ')
  sz=$(du -sh "$SCAN_ROOT/deepseek_audit" 2>/dev/null | cut -f1)
  echo "   - 文件数: $n  体积: $sz"
  echo "   建议：批次结论已并入 docs/audit 与代码后，批次目录可归档/压缩，不进日常编译集。"
else
  echo "   （无）"
fi

echo
echo "## 4. 仓库内签入的 fuzz artifacts（真实 crash/oom 样本，应保留为回归证据）"
find "$SCAN_ROOT/fuzz/artifacts" -type f 2>/dev/null | sed 's#.*/artifacts/##;s#/.*##' | sort | uniq -c

echo
echo "================================================================"
echo "扫描完成。删除/收敛任何资产前，请先按 docs/test-asset-cleanup-sop.md 评估，"
echo "并保留仍在 CI 中引用的回归用例（grep 其文件名确认）。"
echo "================================================================"
