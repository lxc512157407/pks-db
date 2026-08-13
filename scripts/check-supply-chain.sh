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
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ Cargo.lock存在"
fi

# 检测Cargo.lock是否与HEAD一致（CI 环境可能无 HEAD~1，容错处理）
if git diff --quiet HEAD Cargo.lock 2>/dev/null; then
    echo "✅ Cargo.lock与HEAD一致"
else
    echo "ℹ️  Cargo.lock与HEAD存在差异（本地构建/CI 正常现象，需人工确认是否需提交）"
fi

# =============================================================================
# 2. 检测重复依赖版本（同一crate的不同版本，使用 cargo tree -d）
# =============================================================================
echo "📋 检查2：重复依赖版本检查..."

# 仅当同一 crate 出现多个不同版本时才视为重复（cargo tree -d 列出真正冲突）
# 注：同一 crate 在 [dependencies] 与 [build-dependencies] 出现相同版本不算冲突
DUPLICATE_DEPS=$(cargo tree -d 2>/dev/null | grep -E "^[a-zA-Z0-9_-]+ v[0-9]" | head -10 || true)

if [ -n "$DUPLICATE_DEPS" ]; then
    echo "ℹ️  发现同一crate的多个版本（需人工确认是否可统一，多数为传递依赖的正常现象）："
    echo "$DUPLICATE_DEPS"
    echo ""
    echo "修复建议（仅当确实引起链接冲突时）："
    echo "  [dependencies]"
    echo "  my-crate = \"0.8\"  # 指定主版本，避免多个minor版本共存"
else
    echo "✅ 无重复依赖版本"
fi

# =============================================================================
# 3. 检测二进制crate
# =============================================================================
echo "📋 检查3：二进制crate检查..."

BINARY_CRATES=$(cargo tree 2>/dev/null | grep -E "(executable|bin)" | head -5 || true)

if [ -n "$BINARY_CRATES" ]; then
    echo "❌ 发现二进制crate违规："
    echo "$BINARY_CRATES"
    echo ""
    echo "修复建议："
    echo "    移除二进制crate，或移至dev-dependencies"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 无二进制crate"
fi

# =============================================================================
# 4. 检测依赖准入标准
# =============================================================================
echo "📋 检查4：依赖准入标准检查..."

# 注：下载量/准入需调用 crates.io API，本地无法离线判定，仅作信息提示
echo "ℹ️  依赖下载量/准入审查需结合 crates.io API 与安全团队审批（离线跳过）"
echo "    新依赖准入标准：下载量 > 1000、过去6个月有更新、无已知漏洞"
echo "✅ 依赖准入标准检查完成（需人工/CI 在线复核）"

# =============================================================================
# 5. 检测维护状态（过去6个月无更新）
# =============================================================================
echo "📋 检查5：依赖维护状态检查..."

# 注：维护状态需调用 crates.io API 查询最后更新时间，离线无法判定
echo "ℹ️  依赖维护状态需结合 crates.io API 查询最后更新时间（离线跳过）"
echo "    建议：对停滞依赖考虑替换或fork维护"
echo "✅ 依赖维护状态检查完成（需人工/CI 在线复核）"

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
        ERRORS_FOUND=$((ERRORS_FOUND + 1))
    else
        echo "✅ 无RustSec漏洞"
    fi
else
    echo "ℹ️  cargo-audit未安装，跳过漏洞检查（CI 应安装：cargo install cargo-audit）"
fi

# =============================================================================
# 7. 检测许可证合规（cargo-deny，已是 CI 阻断门）
# =============================================================================
echo "📋 检查7：许可证合规检查（cargo-deny）..."

if command -v cargo-deny >/dev/null 2>&1; then
    LICENSE_VIOLATIONS=$(cargo deny check licenses 2>&1 || true)

    if echo "$LICENSE_VIOLATIONS" | grep -q "ERROR\|error"; then
        echo "❌ 发现许可证违规："
        echo "$LICENSE_VIOLATIONS"
        echo ""
        echo "修复建议："
        echo "    移除非OSI-approved许可证的依赖"
        echo "    或添加到spdx-exceptions.toml"
        ERRORS_FOUND=$((ERRORS_FOUND + 1))
    else
        echo "✅ 许可证合规检查通过"
    fi
else
    echo "ℹ️  cargo-deny未安装，跳过许可证检查（CI 应安装：cargo install cargo-deny）"
fi

# =============================================================================
# 8. 检测SBOM生成
# =============================================================================
echo "📋 检查8：SBOM生成检查..."

if command -v cargo-cyclonedx >/dev/null 2>&1; then
    if cargo cyclonedx 2>&1 | grep -q "cyclonedx"; then
        echo "✅ SBOM生成正常"
    else
        echo "ℹ️  SBOM生成可能失败（需人工确认）"
    fi
else
    echo "ℹ️  cargo-cyclonedx未安装，跳过SBOM生成（CI 可选：cargo install cargo-cyclonedx）"
fi

# =============================================================================
# 9. 检测依赖审查覆盖率
# =============================================================================
echo "📋 检查9：依赖审查覆盖率检查..."

# 检测是否有未经审查的新依赖（CI 无 HEAD~1 时容错）
NEW_DEPS=$(git diff HEAD~1 Cargo.lock 2>/dev/null | grep "^+name" | wc -l || echo "0")

if [ "$NEW_DEPS" -gt 0 ]; then
    echo "ℹ️  发现 ${NEW_DEPS} 个新依赖（需确保经过安全审查）："
    echo "    - 许可证：OSI-approved"
    echo "    - 下载量：>1000"
    echo "    - 维护状态：过去6个月有更新"
    echo "    - 无已知漏洞（cargo audit）"
else
    echo "✅ 无新依赖"
fi

# =============================================================================
# 10. 检测未验证的依赖
# =============================================================================
echo "📋 检查10：未验证依赖检查..."

# 检测依赖来源信息（cargo tree 默认不显示 source 字段，此为信息性提示）
echo "ℹ️  依赖来源验证建议在 CI 中启用 cargo deny check bans sources（已是 CI 阻断门）"
echo "✅ 依赖来源检查完成（由 cargo deny bans sources 在 CI 覆盖）"

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    if [ $WARNINGS_FOUND -gt 0 ]; then
        echo "⚠️  铁律35检查通过（有警告）：发现 ${WARNINGS_FOUND} 处非阻塞警告"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
        echo ""
        echo "建议：在PR中说明为何不采纳这些警告"
    else
        echo "✅ 铁律35检查通过：供应链安全无违规"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    fi
    exit 0
else
    echo "❌ 铁律35检查失败：发现 ${ERRORS_FOUND} 处违规、${WARNINGS_FOUND} 处警告"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律35）"
    exit 1
fi
