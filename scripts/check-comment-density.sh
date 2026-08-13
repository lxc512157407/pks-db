#!/bin/bash
# check-comment-density.sh - 铁律 21 注释密度检查脚本
#
# 用法：bash scripts/check-comment-density.sh [目录]
# 默认检查 src/ 目录
#
# 验收标准：
# - 密码学算法：每 3-5 行代码 1 条注释
# - 复杂业务逻辑：每 5-8 行代码 1 条段落注释
# - 简单 getter/setter：函数级 /// 即可
# - 测试函数：/// 说明验证意图
#
# CI 策略：密度低于阈值时输出 Warning（不阻断 PR）
# 但 cargo public-api 检测到的无注释 pub 函数为 Error（阻断）

set -euo pipefail

# 默认检查 src/ 目录
TARGET_DIR="${1:-src}"

# 临时文件存储结果
TEMP_FILE=$(mktemp)
trap 'rm -f "$TEMP_FILE"' EXIT

# 统计注释密度
# 规则：
# - 统计范围：仅统计非空、非纯符号的逻辑代码行
# - 不统计：空行、仅包含 } 的行、仅包含 ; 的行
# - 注释行定义：以 //、///、//!、/* 开头的行，或包含 */ 的行
# - 密度 = 注释行数 / 逻辑代码行数
# - 计算时不包含测试代码（#[cfg(test)] 块）

echo "=== 铁律 21 注释密度检查 ==="
echo "检查目录: $TARGET_DIR"
echo ""

# 找出所有 .rs 文件
find "$TARGET_DIR" -name "*.rs" -type f | while read -r file; do
    # 获取文件行数
    total_lines=$(wc -l < "$file" | tr -dc '0-9')

    # 统计注释行数（以 //、///、//!、/* 开头，或包含 */）
    # 用 awk 替代 grep -c 避免 grep 返回值导致 || echo 0 多行问题
    comment_lines=$(awk '
        /^\s*(\/\/|\/\/\/|\/\/!|\/\*)/ { count++; next }
        /\*\// { count++ }
        END { print count + 0 }
    ' "$file" | tr -dc '0-9')
    comment_lines=${comment_lines:-0}

    # 统计逻辑代码行数（排除空行、纯符号行）
    logic_lines=$(awk '
        BEGIN { count = 0; in_test = 0 }
        /^[[:space:]]*$/ { next }
        /^[[:space:]]*\}[[:space:]]*$/ { next }
        /^[[:space:]]*;[[:space:]]*$/ { next }
        /^[[:space:]]*#[[:space:]]*\[cfg\(test\)\]/ { in_test = 1; next }
        in_test { next }
        { count++ }
        END { print count + 0 }
    ' "$file" | tr -dc '0-9')
    logic_lines=${logic_lines:-0}

    # 计算密度（确保两个变量都是纯数字）
    if [ "$logic_lines" -gt 0 ] 2>/dev/null; then
        density=$((comment_lines * 100 / logic_lines))
    else
        density=0
    fi
    
    # 输出结果
    echo "$file: $total_lines 行, 注释 $comment_lines 行, 逻辑 $logic_lines 行, 密度 $density%" >> "$TEMP_FILE"
done

# 显示结果
cat "$TEMP_FILE"

# 检查是否有密度低于 10% 的文件（Warning 阈值）
low_density_files=$(grep -E '密度 [0-9]+%' "$TEMP_FILE" | awk -F'密度 ' '{print $2}' | sed 's/%//' | while read -r d; do
    if [ "$d" -lt 10 ]; then
        grep "密度 $d%" "$TEMP_FILE" | head -1
    fi
done)

if [ -n "$low_density_files" ]; then
    echo ""
    echo "⚠️  Warning: 以下文件注释密度低于 10%:"
    echo "$low_density_files"
    echo ""
    echo "注意: 此 Warning 不阻断 PR，但 Reviewer 有权以注释不足为由拒绝合并。"
    echo "请参考铁律 21 的注释分层规范补充注释。"
fi

echo ""
echo "=== 检查完成 ==="
exit 0