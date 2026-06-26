#!/bin/bash
# 铁律 2：文件长度检查
# 核心逻辑文件 ≤ 400 行；纯数据结构/枚举文件 ≤ 600 行
# 用法: bash scripts/check-file-length.sh [目录]
# 默认检查 src/ 目录，可传入自定义目录用于测试

set -euo pipefail

TARGET_DIR="${1:-src}"
MAX_CORE=400
MAX_STRUCT=600
FAILED=0

# 判定是否为纯数据结构文件（字段定义为主，几乎无逻辑）
is_struct_file() {
    local file="$1"
    # 文件名包含 config/subconfig/override/types/enums/mod 的视为数据结构文件
    case "$file" in
        */subconfigs.rs|*/override_types.rs|*/types.rs|*/enums.rs|*/protocol.rs) return 0 ;;
        *) return 1 ;;
    esac
}

for file in $(find "$TARGET_DIR" -name '*.rs' -not -name '*.back'); do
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
    echo "OK: 所有文件长度合规"
else
    echo ""
    echo "铁律 2 违规：请拆分超长文件"
    exit 1
fi
