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

    # 基线豁免（plan25）：scripts/test-naming-baseline.txt 记录修复计数 bug
    # 时的存量违规（67 个）。基线内文件只警告不计数——存量债分批清理
    # （bughunt/audit_archive 改名随 plan25 B2-1），基线随清理递减；
    # 基线外新文件按全规则硬拦。
    if [ -f "scripts/test-naming-baseline.txt" ] && grep -qxF "$basename" scripts/test-naming-baseline.txt; then
        return
    fi

    TOTAL=$((TOTAL + 1))

    # 规则0: 禁止生成式前缀（bughunt/debug/diagnostic）
    # 与 CONTRIBUTING §4 测试规范一致：测试文件用语义名，禁生成式前缀。
    if [[ "$basename" =~ ^(bughunt|debug|diagnostic)_ ]]; then
        echo "❌ 生成式前缀: $basename (用语义名描述被测行为)"
        ERRORS=$((ERRORS + 1))
        return
    fi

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

    # 规则4: 文件名长度 12-50 字符
    # 下限 2026-08-27 从 20 降到 12：docs/TEST_STANDARDS.md §2 的规范形态是
    # {module}_tests.rs——sm3_tests/cli_tests 等 13-19 字符历史名完全合规，
    # 20 下限是脚本自设的过严约束（56 个存量假阳性）。上限 50 不变。
    local len=${#basename}
    if [ $len -lt 12 ] || [ $len -gt 50 ]; then
        echo "⚠️  长度异常: $basename ($len 字符，应为 12-50)"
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
# 修复（plan25）：原 `find | while read` 管道把循环放进子 shell，TOTAL/ERRORS
# 修改丢失，末尾永远读到初值 0——门禁空转（打印警告但永不拦截，与 fuzz 假
# 门禁同类问题）。改用进程替换 < <(find ...) 在当前 shell 执行，计数得以
# 传出到退出判断；同时豁免三类存量：子目录模块文件（tests/*/mod.rs 等由
# Cargo [[test]] path 引用，命名自由）、tests/audit_archive/ 与 tests/bughunt/
# 历史归档区（plan25 B2-1 恢复回归编译后逐批改名）。
find tests -name "*.rs" -type f \
    -not -path "*/archive/*" \
    -not -path "tests/audit_archive/*" \
    -not -path "tests/bughunt/*" \
    -not -path "tests/*/mod.rs" \
    -not -path "tests/*/*/*.rs" \
    | while read -r f; do echo "$f"; done > /tmp/.pks_test_naming_files.$$

while read -r file; do
    check_file "$file"
done < /tmp/.pks_test_naming_files.$$
rm -f /tmp/.pks_test_naming_files.$$

echo ""
echo "=== 检查结果 ==="
echo "检查文件：$TOTAL 个"
echo "发现问题：$ERRORS 个"

if [ $ERRORS -eq 0 ]; then
    echo "✅ 所有测试文件命名符合规范（铁律 17）"
    exit 0
else
    echo "❌ 发现 $ERRORS 个命名规范问题"
    echo "规范见 docs/TEST_STANDARDS.md 与 CONTRIBUTING.md §4（存量违规基线：scripts/test-naming-baseline.txt）"
    exit 1
fi
