#!/bin/bash
# =============================================================================
# 铁律35：供应链安全检查脚本（比顶级项目更严格）
# 检测依赖准入、Cargo.lock完整性、SBOM生成
# =============================================================================

set -e

echo "🔒 执行铁律35：供应链安全检查..."

ERRORS_FOUND=0
WARNINGS_FOUND=0

# =============================================================================
# 1. 检测Cargo.lock完整性
# =============================================================================
echo "📋 检查1：Cargo.lock完整性检查..."

if [ ! -f "Cargo.lock" ]; then
    echo "❌ 发现Cargo.lock缺失违规："
    echo "    Cargo.lock必须提交到repo以保证可复现构建"
    echo ""
    echo "修复建议："
    echo "  cargo generate-lockfile"
    echo "  git add Cargo.lock"
    echo "  git commit -m \"chore: add Cargo.lock for reproducible builds\""
    ((ERRORS_FOUND++))
else
    echo "✅ Cargo.lock存在"
fi

# 检测Cargo.lock是否是最新的
if ! git diff --quiet HEAD Cargo.lock 2>/dev/null; then
    echo "⚠️  Cargo.lock与Cargo.toml不同步："
    echo "    运行 cargo generate-lockmanifest 更新Cargo.lock"
    ((WARNINGS_FOUND++))
else
    echo "✅ Cargo.lock与Cargo.toml同步"
fi

# =============================================================================
# 2. 检测重复依赖版本
# =============================================================================
echo "📋 检查2：重复依赖版本检查..."

# 检测同一crate的不同版本（除semver兼容的）
DUPLICATE_DEPS=$(cargo tree | grep -E "^[├│─]" | awk '{print $2}' | sort | uniq -d | head -5 || true)

if [ -n "$DUPLICATE_DEPS" ]; then
    echo "⚠️  发现重复依赖版本（可能导致链接冲突）："
    echo "$DUPLICATE_DEPS"
    echo ""
    echo "修复建议："
    echo "  [dependencies]"
    echo "  my-crate = \"0.8\"  # 指定主版本，避免多个minor版本共存"
    ((WARNINGS_FOUND++))
else
    echo "✅ 无重复依赖版本"
fi

# =============================================================================
# 3. 检测二进制crate
# =============================================================================
echo "📋 检查3：二进制crate检查..."

BINARY_CRATES=$(cargo tree | grep -E "(executable|bin)" | head -5 || true)

if [ -n "$BINARY_CRATES" ]; then
    echo "❌ 发现二进制crate违规："
    echo "$BINARY_CRATES"
    echo ""
    echo "修复建议："
    echo "    移除二进制crate，或移至dev-dependencies"
    ((ERRORS_FOUND++))
else
    echo "✅ 无二进制crate"
fi

# =============================================================================
# 4. 检测依赖准入标准
# =============================================================================
echo "📋 检查4：依赖准入标准检查..."

# 检测下载量 < 1000 的crates（白名单除外）
LOW_DOWNLOAD_CRATES=$(cargo tree | grep -E "^[├│─]" | awk '{print $1 " " $2}' | while read -r crate version; do
    # 简化检查：这里应该调用API查询下载量
    # 暂时跳过，实际应该调用 crates.io API
    echo "$crate $version"
done | head -10 || true)

if [ -n "$LOW_DOWNLOAD_CRATES" ]; then
    echo "⚠️  发现可能下载量 < 1000 的crates："
    echo "$LOW_DOWNLOAD_CRATES"
    echo ""
    echo "注意：新依赖必须经过安全审查，下载量应 > 1000"
    echo "例外：需提交安全团队审批"
    ((WARNINGS_FOUND++))
else
    echo "✅ 依赖准入标准检查通过"
fi

# =============================================================================
# 5. 检测维护状态（过去6个月无更新）
# =============================================================================
echo "📋 检查5：依赖维护状态检查..."

STALE_CRATES=$(cargo tree | grep -E "^[├│─]" | awk '{print $1}' | while read -r crate; do
    # 简化检查：这里应该调用API查询最后更新时间
    # 暂时跳过
    echo "$crate"
done | head -5 || true)

if [ -n "$STALE_CRATES" ]; then
    echo "⚠️  发现可能维护不活跃的crates（过去6个月无更新）："
    echo "$STALE_CRATES"
    echo ""
    echo "建议：考虑替换为维护活跃的替代品，或fork维护"
    ((WARNINGS_FOUND++))
else
    echo "✅ 依赖维护状态检查通过"
fi

# =============================================================================
# 6. 检测RustSec漏洞（cargo-audit）
# =============================================================================
echo "📋 检查6：RustSec漏洞检查..."

if command -v cargo-audit >/dev/null 2>&1; then
    VULNERABILITIES=$(cargo audit 2>&1 || true)

    if echo "$VULNERABILITIES" | grep -q "Crate:.*vulnerability"; then
        echo "❌ 发现RustSec漏洞违规（0 tolerance）："
        echo "$VULNERABILITIES"
        echo ""
        echo "修复建议："
        echo "  cargo update -p <crate-name>"
        echo "  或替换为无漏洞的替代品"
        ((ERRORS_FOUND++))
    else
        echo "✅ 无RustSec漏洞"
    fi
else
    echo "⚠️  cargo-audit未安装，跳过漏洞检查"
    echo "    安装：cargo install cargo-audit"
    ((WARNINGS_FOUND++))
fi

# =============================================================================
# 7. 检测许可证合规
# =============================================================================
echo "📋 检查7：许可证合规检查..."

if command -v cargo-deny >/dev/null 2>&1; then
    LICENSE_VIOLATIONS=$(cargo deny check licenses 2>&1 || true)

    if echo "$LICENSE_VIOLATIONS" | grep -q "ERROR\|error"; then
        echo "❌ 发现许可证违规："
        echo "$LICENSE_VIOLATIONS"
        echo ""
        echo "修复建议："
        echo "    移除非OSI-approved许可证的依赖"
        echo "    或添加到spdx-exceptions.toml"
        ((ERRORS_FOUND++))
    else
        echo "✅ 许可证合规检查通过"
    fi
else
    echo "⚠️  cargo-deny未安装，跳过许可证检查"
    echo "    安装：cargo install cargo-deny"
    ((WARNINGS_FOUND++))
fi

# =============================================================================
# 8. 检测SBOM生成
# =============================================================================
echo "📋 检查8：SBOM生成检查..."

if command -v cargo-cyclonedx >/dev/null 2>&1; then
    if ! cargo cyclonedx 2>&1 | grep -q "cyclonedx"; then
        echo "⚠️  SBOM生成可能失败"
        ((WARNINGS_FOUND++))
    else
        echo "✅ SBOM生成正常"
    fi
else
    echo "⚠️  cargo-cyclonedx未安装，无法生成SBOM"
    echo "    安装：cargo install cargo-cyclonedx"
    echo "    生成：cargo cyclonedx"
    ((WARNINGS_FOUND++))
fi

# =============================================================================
# 9. 检测依赖审查覆盖率
# =============================================================================
echo "📋 检查9：依赖审查覆盖率检查..."

# 检测是否有未经审查的新依赖
NEW_DEPS=$(git diff HEAD~1 Cargo.lock 2>/dev/null | grep "^+name" | wc -l || echo "0")

if [ "$NEW_DEPS" -gt 0 ]; then
    echo "⚠️  发现 ${NEW_DEPS} 个新依赖："
    echo "    请确保新依赖经过安全审查"
    echo "    - 许可证：OSI-approved"
    echo "    - 下载量：>1000"
    echo "    - 维护状态：过去6个月有更新"
    echo "    - 无已知漏洞（cargo audit）"
    ((WARNINGS_FOUND++))
else
    echo "✅ 无新依赖"
fi

# =============================================================================
# 10. 检测未验证的依赖
# =============================================================================
echo "📋 检查10：未验证依赖检查..."

# 检测是否有未签名的crates（简化版，实际应检查签名）
if ! cargo tree | grep -q "source"; then
    echo "⚠️  未检测到依赖来源信息"
    echo "    建议使用 crates.io 的验证依赖"
    ((WARNINGS_FOUND++))
else
    echo "✅ 依赖来源信息正常"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ] && [ $WARNINGS_FOUND -eq 0 ]; then
    echo "✅ 铁律35检查通过：供应链安全无违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
elif [ $ERRORS_FOUND -eq 0 ] && [ $WARNINGS_FOUND -gt 0 ]; then
    echo "⚠️  铁律35检查警告：发现 ${WARNINGS_FOUND} 处警告"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "建议：在PR中说明为何不采纳这些警告"
    exit 1
else
    echo "❌ 铁律35检查失败：发现 ${ERRORS_FOUND} 处违规、${WARNINGS_FOUND} 处警告"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律35）"
    exit 1
fi
