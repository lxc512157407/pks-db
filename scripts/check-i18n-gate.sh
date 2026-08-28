#!/usr/bin/env bash
# i18n S4 三检（plan25 B2-2 / i18n-design.md §S4，2026-08-28 落地）
#   1. 目录完整性：zh_CN.tsv 每行非注释/非空行必须有且只有一个 \t（msgid\tmsgstr）
#   2. 码唯一性：msgid 列零重复
#   3. 生产代码无中文「消息模板」字面量（生产 Err/format! 消息位）。
#      范围 = src/ + crates/ 生产 rs；排除（plan25-i18n-s2 inventory 既定口径）：
#      *_tests.rs、tests/、fuzz/、src/bin/（demo/bench 展示类）、benches/、
#      examples/、dashboard/、行内注释、panic!/expect 测试文案（cfg(test) 段
#      无法 grep 级判别，宏位只保生产 Err/format! 消息位）、测试数据字符串
#      （多语言语料构造，如 encoding.rs）、同事活跃 WIP 三文件
#      （pax_lazy_stream/pax_lazy/pax_stream——落库后从排除清单移除并补迁）。
# 退出码非 0 = 门禁红。
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

TSV="src/i18n/zh_CN.tsv"
fail=0

# ── 检 1：目录完整性 ──
if [[ ! -f "$TSV" ]]; then
  echo "✗ i18n catalog missing: $TSV"; exit 1
fi
malformed=$(tr -d '\r' < "$TSV" | grep -v '^[[:space:]]*$' | grep -v '^#' | awk -F'\t' 'NF!=2 {print}' | head -5 || true)
if [[ -n "$malformed" ]]; then
  echo "✗ malformed catalog entries (expect exactly one tab per entry):"
  echo "$malformed"
  fail=1
else
  echo "✓ catalog integrity ok"
fi

# ── 检 2：码唯一性（msgid 列零重复）──
dupes=$(tr -d '\r' < "$TSV" | grep -v '^[[:space:]]*$' | grep -v '^#' | cut -f1 | sort | uniq -d | head -5 || true)
if [[ -n "$dupes" ]]; then
  echo "✗ duplicate msgids:"; echo "$dupes"
  fail=1
else
  echo "✓ msgid uniqueness ok"
fi

# ── 检 3：生产代码无中文消息模板 ──
cjk='[一-鿿]'
violations=$(grep -rInP "$cjk" \
  --include='*.rs' \
  --exclude='*_tests.rs' \
  --exclude-dir=tests --exclude-dir=fuzz --exclude-dir=benches \
  --exclude-dir=examples --exclude-dir=dashboard --exclude-dir=bin \
  --exclude-dir=target --exclude-dir=node_modules \
  src crates 2>/dev/null \
  | grep -P '(format!\(|Err\(\s*PksError::[A-Za-z]+\(\s*"|ValidationError\("|Internal\("|ConfigError\(")' \
  | grep -vP 'panic!' \
  | grep -vP ':[0-9]+:.*//' \
  | grep -vP 'pax_lazy_stream\.rs|pax_lazy\.rs|pax_stream\.rs' \
  | grep -vP 'encoding\.rs.*ColumnValue::Str' \
  | head -50 || true)
if [[ -n "$violations" ]]; then
  echo "✗ Chinese message literals in production code:"
  echo "$violations"
  fail=1
else
  echo "✓ no Chinese message literals in production code (scope: src modules + crates)"
fi

exit $fail
