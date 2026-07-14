#!/bin/bash
# 铁律 2：文件长度检查（仅限源码文件，不包括测试文件）
# 核心逻辑文件 ≤ 400 行；纯数据结构/枚举文件 ≤ 600 行
# 用法: bash scripts/check-file-length.sh [目录]
# 默认检查 src/ 目录，可传入自定义目录用于测试

set -euo pipefail

TARGET_DIR="${1:-src}"
MAX_CORE=400
MAX_STRUCT=600
FAILED=0

# 判定是否为测试文件
is_test_file() {
    local file="$1"
    # 文件名以 _tests.rs, _test.rs, 或 *_boundary_tests.rs 等结尾的视为测试文件
    case "$file" in
        *_tests.rs|*_test.rs|*_boundary_tests.rs|*_comprehensive_*.rs|*_coverage_*.rs|*_bug_*.rs) return 0 ;;
        */tests/*.rs) return 0 ;;
        *) return 1 ;;
    esac
}

# 判定是否为纯数据结构文件（字段定义为主，几乎无逻辑）
is_struct_file() {
    local file="$1"
    # 文件名包含 config/subconfig/override/types/enums/mod 的视为数据结构文件
    case "$file" in
        */subconfigs.rs|*/override_types.rs|*/types.rs|*/enums.rs|*/protocol.rs) return 0 ;;
        *) return 1 ;;
    esac
}

echo "检查源码文件长度（测试文件已排除）..."
for file in $(find "$TARGET_DIR" -name '*.rs' -not -name '*.back'); do
    # 跳过测试文件
    if is_test_file "$file"; then
        continue
    fi

    lines=$(wc -l < "$file" | tr -d ' ')
    max=$MAX_CORE
    if is_struct_file "$file"; then
        max=$MAX_STRUCT
    fi
    if [ "$lines" -gt "$max" ]; then
        echo "FAIL: $file ($lines 行 > $max 上限)"
        FAILED=1
    fi
done

if [ "$FAILED" -eq 0 ]; then
    echo "✅ OK: 所有源码文件长度合规"
    echo "注：测试文件 (*_tests.rs) 已自动排除，不受长度限制"
else
    echo ""
    echo "❌ 铁律 2 违规：请拆分超长源码文件"
    echo "提示：考虑根据业务重要性优先拆分核心模块"
    exit 1
fi
