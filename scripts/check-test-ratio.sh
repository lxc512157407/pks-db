#!/bin/bash
# 铁律 16：src/ 内嵌测试比例检查
# 测试代码不得超过正式代码行数的 30%
# 用法: bash scripts/check-test-ratio.sh [目录]
# 默认检查 src/ 目录，可传入自定义目录用于测试
#
# 注意：#[cfg(test)] mod xxx; 是外部模块引用（测试已分离），
#       不算内嵌测试；只有 #[cfg(test)] mod xxx { ... } 才算内嵌测试。

set -euo pipefail

TARGET_DIR="${1:-src}"
MAX_RATIO=30
FAILED=0

for file in $(find "$TARGET_DIR" -name '*.rs' -not -name '*.back' -exec grep -l '#\[cfg(test)\]' {} \;); do
    total=$(wc -l < "$file" | tr -d ' ')

    # 找到 #[cfg(test)] 行号
    test_attr_line=$(grep -n '#\[cfg(test)\]' "$file" | head -1 | cut -d: -f1)
    if [ -z "$test_attr_line" ]; then
        continue
    fi

    # 检查 #[cfg(test)] 后面是 mod xxx { (内联块) 还是 mod xxx; (外部引用)
    next_line=$((test_attr_line + 1))
    mod_line=$(sed -n "${next_line}p" "$file")

    # 如果以 mod xxx; 结尾（分号），说明是外部模块引用，测试已分离
    if echo "$mod_line" | grep -q 'mod .*;'; then
        # 外部引用：#[cfg(test)] + mod xxx; 共 2 行，不算内嵌测试
        continue
    fi

    # 内联块 mod xxx { ... }：从 #[cfg(test)] 到文件末尾算测试代码
    test_lines=$((total - test_attr_line + 1))
    code_lines=$((test_attr_line - 1))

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
