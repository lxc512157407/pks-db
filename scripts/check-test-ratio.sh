#!/bin/bash
# 铁律 16：src/ 内嵌测试比例检查
# 测试代码不得超过正式代码行数的 30%
# 用法: bash scripts/check-test-ratio.sh

set -euo pipefail

MAX_RATIO=30
FAILED=0

for file in $(find src -name '*.rs' -not -name '*.back' -exec grep -l '#\[cfg(test)\]' {} \;); do
    total=$(wc -l < "$file" | tr -d ' ')

    # 找到 #[cfg(test)] 行号
    test_start=$(grep -n '#\[cfg(test)\]' "$file" | head -1 | cut -d: -f1)
    if [ -z "$test_start" ]; then
        continue
    fi

    test_lines=$((total - test_start + 1))
    code_lines=$((test_start - 1))

    if [ "$code_lines" -eq 0 ]; then
        ratio=100
    else
        ratio=$((test_lines * 100 / code_lines))
    fi

    if [ "$ratio" -gt "$MAX_RATIO" ]; then
        echo "FAIL: $file (测试 $test_lines 行 / 正式 $code_lines 行 = ${ratio}% > ${MAX_RATIO}%)"
        FAILED=1
    fi
done

if [ "$FAILED" -eq 0 ]; then
    echo "OK: 所有文件测试比例合规"
else
    echo ""
    echo "铁律 16 违规：测试代码超过正式代码 30%，请迁移到 tests/"
    exit 1
fi
