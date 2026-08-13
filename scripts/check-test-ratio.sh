#!/bin/bash
# 铁律 16：src/ 内嵌测试比例检查
# 建议内嵌测试代码不超过正式代码行数的 50%
# 用法: bash scripts/check-test-ratio.sh [目录]
# 默认检查 src/ 目录，可传入自定义目录用于测试
#
# 本检查为建议性（advisory）：超标时输出 WARNING 但 EXIT=0，不阻断 CI。
# Rust 惯例鼓励在算法模块旁内联单元测试（#[cfg(test)] mod tests { ... }），
# 对于 crypto/vector/rtree 等算法密集模块内联测试是正确做法。
#
# 注意：#[cfg(test)] mod xxx; 是外部模块引用（测试已分离），
#       不算内嵌测试；只有 #[cfg(test)] mod xxx { ... } 才算内嵌测试。
# 注意：独立的测试文件 (*_tests.rs / *_bug_*.rs 等) 完全跳过检查。

set -eo pipefail

TARGET_DIR="${1:-src}"
MAX_RATIO=50
FAILED=0

# 判定是否为测试文件（这些文件本身就是测试，不在本检查范围）
is_test_file() {
    local file="$1"
    case "$file" in
        *_tests.rs|*_test.rs|*_boundary_tests.rs|*_comprehensive_*.rs|*_coverage_*.rs|*_bug_*.rs|*_kat_tests.rs|*_bug_hunting_tests.rs) return 0 ;;
        */tests/*.rs|*/tests.rs) return 0 ;;
        *) return 1 ;;
    esac
}

for file in $(find "$TARGET_DIR" -name '*.rs' -not -name '*.back' -exec grep -l '#\[cfg(test)\]' {} \;); do
    # 跳过独立测试文件
    if is_test_file "$file"; then
        continue
    fi

    total=$(wc -l < "$file" | tr -d ' ')

    # 找到 #[cfg(test)] 行号（用 grep -a 避免把含特殊字符的文件当二进制跳过）
    test_attr_line=$(grep -an '#\[cfg(test)\]' "$file" | head -1 | cut -d: -f1)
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
        echo "WARNING: $file (测试 $test_lines 行 / 正式 $code_lines 行 = ${ratio}% > ${MAX_RATIO}%)"
        FAILED=1
    fi
done

if [ "$FAILED" -eq 0 ]; then
    echo "OK: 所有文件测试比例合规 (≤ ${MAX_RATIO}%)"
else
    echo ""
    echo "提示：部分文件内嵌测试比例较高，建议考虑迁移到独立 tests/ 文件"
    echo "注：Rust 惯例允许算法模块旁内联单元测试，本检查为建议性，不阻断 CI"
fi
echo "=== 检查完成 ==="
