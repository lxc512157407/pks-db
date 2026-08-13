#!/bin/bash
# 铁律 2：文件长度检查（仅限源码文件，不包括测试文件）
# 核心逻辑文件 ≤ 1000 行；纯数据结构/枚举文件 ≤ 1500 行
# 用法: bash scripts/check-file-length.sh [目录]
# 默认检查 src/ 目录，可传入自定义目录用于测试
#
# 本检查为建议性（advisory）：超标时输出 WARNING 但 EXIT=0，不阻断 CI。
# 超标文件应逐步拆分，Reviewer 可根据报告要求拆分后再合并。

set -eo pipefail

TARGET_DIR="${1:-src}"
MAX_CORE=1000
MAX_STRUCT=1500

# 判定是否为测试文件
is_test_file() {
    local file="$1"
    # 文件名以 _tests.rs, _test.rs, 或 *_boundary_tests.rs 等结尾的视为测试文件
    # 同时匹配文件名直接为 tests.rs 的（PaxBackend 等模块的内联测试文件）
    case "$file" in
        *_tests.rs|*_test.rs|*_boundary_tests.rs|*_comprehensive_*.rs|*_coverage_*.rs|*_bug_*.rs) return 0 ;;
        */tests/*.rs) return 0 ;;
        */tests.rs) return 0 ;;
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

over_count=0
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
        echo "WARNING: $file ($lines 行 > $max 上限)"
        over_count=$((over_count + 1))
    fi
done

if [ "$over_count" -eq 0 ]; then
    echo "✅ OK: 所有源码文件长度合规"
    echo "注：测试文件 (*_tests.rs) 已自动排除，不受长度限制"
else
    echo ""
    echo "提示：$over_count 个文件超过推荐长度，建议按业务重要性逐步拆分"
    echo "注：测试文件 (*_tests.rs) 已自动排除，不受长度限制"
fi
echo "=== 检查完成 ==="
