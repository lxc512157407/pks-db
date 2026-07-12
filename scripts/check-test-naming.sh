#!/usr/bin/env bash
# 测试文件命名规范检查脚本（铁律 17）
#
# 检查 tests/ 目录下的测试文件是否符合命名规范
# 用法：./scripts/check-test-naming.sh

set -euo pipefail

# 切到 git 仓库根目录
ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT"

echo "=== 测试文件命名规范检查（铁律 17）==="

ERRORS=0
TOTAL=0

# 检查规则
check_file() {
    local file="$1"
    local basename=$(basename "$file")

    # 跳过归档目录
    if [[ "$file" == */archive/* ]]; then
        return
    fi

    TOTAL=$((TOTAL + 1))

    # 规则1: 必须使用 snake_case
    if [[ ! "$basename" =~ ^[a-z][a-z0-9_]*\.rs$ ]]; then
        echo "❌ 违反 snake_case: $basename"
        ERRORS=$((ERRORS + 1))
        return
    fi

    # 规则2: 禁止 _coverage_tests 冗余后缀
    if [[ "$basename" == *_coverage_tests.rs ]]; then
        echo "⚠️  冗余后缀: $basename (应为 ${basename%_coverage_tests.rs}_tests.rs)"
        ERRORS=$((ERRORS + 1))
        return
    fi

    # 规则3: 禁止 _cov 缩写
    if [[ "$basename" == *_cov_tests.rs ]]; then
        echo "⚠️  禁止缩写: $basename (应为 ${basename%_cov_tests.rs}_tests.rs)"
        ERRORS=$((ERRORS + 1))
        return
    fi

    # 规则4: 文件名长度 20-50 字符
    local len=${#basename}
    if [ $len -lt 20 ] || [ $len -gt 50 ]; then
        echo "⚠️  长度异常: $basename ($len 字符，应为 20-50)"
        ERRORS=$((ERRORS + 1))
        return
    fi

    # 规则5: 测试类型后缀必须准确
    if [[ "$basename" =~ .*(boundary|invariant|attack|concurrency|performance|regression|bug_verification|kat)_tests.rs ]]; then
        # 这些是允许的特殊类型
        return
    fi

    # 规则6: 必须以 _tests.rs 结尾（归档文件除外）
    if [[ ! "$basename" == *_tests.rs ]]; then
        echo "⚠️  后缀错误: $basename (应以 _tests.rs 结尾)"
        # 不计入错误，因为可能有特殊用途的文件
    fi
}

# 遍历 tests/ 目录下的所有 .rs 文件
find tests -name "*.rs" -type f -not -path "*/archive/*" | while read -r file; do
    check_file "$file"
done

echo ""
echo "=== 检查结果 ==="
echo "检查文件：$TOTAL 个"
echo "发现问题：$ERRORS 个"

if [ $ERRORS -eq 0 ]; then
    echo "✅ 所有测试文件命名符合规范（铁律 17）"
    exit 0
else
    echo "❌ 发现 $ERRORS 个命名规范问题"
    echo "请参考 .trae/rules/test_naming_conventions.md 修正命名"
    exit 1
fi
