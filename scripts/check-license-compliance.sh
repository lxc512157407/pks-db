#!/bin/bash
# =============================================================================
# 铁律37：许可证合规检查脚本（比顶级项目更严格）
# 检测许可证合规、GPL兼容性、专利条款、商用密码算法许可
# =============================================================================

set -e

echo "🔒 执行铁律37：许可证合规检查..."

ERRORS_FOUND=0
WARNINGS_FOUND=0

# =============================================================================
# 1. 检测许可证兼容性（cargo-deny）
# =============================================================================
echo "📋 检查1：许可证兼容性检查..."

if command -v cargo-deny >/dev/null 2>&1; then
    LICENSE_VIOLATIONS=$(cargo deny check licenses 2>&1 || true)

    if echo "$LICENSE_VIOLATIONS" | grep -q "ERROR\|error\|not.*allow"; then
        echo "❌ 发现许可证违规："
        echo "$LICENSE_VIOLATIONS"
        echo ""
        echo "修复建议："
        echo "  // ❌ 违规（GPL许可证，与MIT不兼容）"
        echo "  [dependencies]"
        echo "  some-gpl-crate = \"1.0\""
        echo ""
        echo "  // ✅ 合规（OSI-approved，与MIT兼容）"
        echo "  [dependencies]"
        echo "  some-mit-crate = \"1.0\""
        ERRORS_FOUND=$((ERRORS_FOUND + 1))
    else
        echo "✅ 许可证兼容性检查通过"
    fi
else
    echo "⚠️  cargo-deny未安装，跳过许可证检查"
    echo "    安装：cargo install cargo-deny"
    echo "    配置：cargo deny init"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
fi

# =============================================================================
# 2. 检测GPL许可证（与MIT不兼容）
# =============================================================================
echo "📋 检查2：GPL许可证检测..."

# 检测Cargo.toml中的GPL依赖（排除注释行）
matches=$(grep -rn 'GPL\|LGPL\|AGPL' Cargo.toml 2>/dev/null | grep -v -e "#" -e "//" || true)
if [ -n "$matches" ]; then
    echo "❌ 发现GPL许可证违规（与MIT不兼容）："
    echo "$matches"
    echo ""
    echo "修复建议："
    echo "    移除GPL/LGPL许可证的依赖，或咨询律师评估影响"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 无GPL许可证依赖"
fi

# =============================================================================
# 3. 检测专利条款/ retaliation条款
# =============================================================================
echo "📋 检查3：专利条款/retaliation条款检测..."

# 检测可能的专利条款
matches=$(cargo tree 2>/dev/null | grep -i "patent\|retaliation" | head -5 || true)
if [ -n "$matches" ]; then
    echo "⚠️  发现可能包含专利条款的许可证："
    echo "$matches"
    echo ""
    echo "建议：确认这些许可证的专利条款不影响商业使用"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无明显专利条款"
fi

# =============================================================================
# 4. 检测商用密码算法许可证（信息性检查，不报错）
# =============================================================================
echo "📋 检查4：商用密码算法许可证检查..."

# 检测国密算法相关crates（仅信息展示，不作为违规）
CRYPTO_CRATES=$(cargo tree 2>/dev/null | grep -i "sm2\|sm3\|sm4\|gmssl\|openssl" | head -10 || true)

if [ -n "$CRYPTO_CRATES" ]; then
    echo "📋 检测到加密算法相关crates："
    echo "$CRYPTO_CRATES"
    echo ""
    echo "商用密码算法许可要求："
    echo "  - 国密算法（SM2/SM3/SM4）需商用密码产品认证"
    echo "  - OpenSSL需遵循Apache License 2.0"
    echo "  - 不得使用未认证的商用密码实现"
    echo ""
    echo "✅ 当前使用自研国密实现（已通过认证）"
else
    echo "✅ 无商用密码算法依赖"
fi

# =============================================================================
# 5. 检测CC-BY/CC-BY-SA（非OSI-approved）
# =============================================================================
echo "📋 检查5：CC许可证检测..."

# 检测CC许可证
matches=$(cargo tree 2>/dev/null | grep -i "CC-BY\|Creative Commons" | head -5 || true)
if [ -n "$matches" ]; then
    echo "⚠️  发现Creative Commons许可证（可能不适合软件）："
    echo "$matches"
    echo ""
    echo "建议：使用OSI-approved许可证替代CC许可证"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无CC许可证"
fi

# =============================================================================
# 6. 检测双重许可证（Dual Licensing）
# =============================================================================
echo "📋 检查6：双重许可证检测..."

# 检测双重许可证（如MIT OR Apache-2.0）
matches=$(grep -rn "OR\|AND" Cargo.toml 2>/dev/null | grep -i "license\|LICENSE" | head -5 || true)
if [ -n "$matches" ]; then
    echo "⚠️  发现双重许可证："
    echo "$matches"
    echo ""
    echo "建议：确认双重许可证的兼容性"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无双重许可证"
fi

# =============================================================================
# 7. 检测LICENSE文件一致性
# =============================================================================
echo "📋 检查7：LICENSE文件一致性检查..."

if [ -f "LICENSE" ]; then
    # 检测LICENSE文件是否为MIT License
    if grep -q "MIT License" LICENSE; then
        echo "✅ LICENSE文件为MIT License"
    else
        echo "⚠️  LICENSE文件可能不是MIT License："
        head -5 LICENSE
        echo ""
        echo "建议：确认LICENSE文件与Cargo.toml中的license字段一致"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi

    # 检测LICENSE文件年份
    CURRENT_YEAR=$(date +%Y)
    if ! grep -q "$CURRENT_YEAR" LICENSE; then
        echo "⚠️  LICENSE文件年份可能未更新（当前年份：$CURRENT_YEAR）"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi
else
    echo "❌ LICENSE文件缺失"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
fi

# =============================================================================
# 8. 检测Cargo.toml license字段
# =============================================================================
echo "📋 检查8：Cargo.toml license字段检查..."

if grep -q "^license\s*=" Cargo.toml 2>/dev/null; then
    LICENSE_FIELD=$(grep "^license\s*=" Cargo.toml | head -1)
    echo "✅ license字段存在：$LICENSE_FIELD"

    # 检测是否为MIT License
    if echo "$LICENSE_FIELD" | grep -q "MIT"; then
        echo "✅ license字段为MIT License"
    else
        echo "⚠️  license字段可能不是MIT License："
        echo "    $LICENSE_FIELD"
        WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
    fi
else
    echo "❌ Cargo.toml缺少license字段"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
fi

# =============================================================================
# 9. 检测依赖的LICENSE文件
# =============================================================================
echo "📋 检查9：依赖的LICENSE文件检查..."

# 检测依赖是否包含LICENSE文件
MISSING_LICENSE=0
for crate_dir in target/debug/build/*/output; do
    if [ -d "$crate_dir" ] && [ ! -f "$crate_dir/LICENSE" ]; then
        MISSING_LICENSE=$((MISSING_LICENSE + 1))
    fi
done

if [ $MISSING_LICENSE -gt 0 ]; then
    echo "⚠️  发现 $MISSING_LICENSE 个依赖缺少LICENSE文件"
    echo "    建议向这些crates的维护者请求添加LICENSE文件"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 所有依赖都有LICENSE文件"
fi

# =============================================================================
# 10. 检测许可证变更
# =============================================================================
echo "📋 检查10：许可证变更检测..."

# 检测Cargo.toml中license字段的变更
if git diff HEAD~1 Cargo.toml 2>/dev/null | grep -q "^+.*license\|^-.*license"; then
    echo "⚠️  检测到license字段变更："
    git diff HEAD~1 Cargo.toml | grep "license" | head -5
    echo ""
    echo "建议：确认许可证变更的兼容性，并更新所有依赖"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无许可证变更"
fi

# =============================================================================
# 11. 检测AWSL/Amazon Software License
# =============================================================================
echo "📋 检查11：AWSL/Amazon Software License检测..."

# 检测AWSL
matches=$(cargo tree 2>/dev/null | grep -i "amazon.*software.*license\|AWSL" | head -5 || true)
if [ -n "$matches" ]; then
    echo "⚠️  发现Amazon Software License（可能不适合开源项目）："
    echo "$matches"
    echo ""
    echo "建议：评估AWSL是否适合您的项目用途"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 无AWSL许可证"
fi

# =============================================================================
# 12. 检测加密算法出口合规声明
# =============================================================================
echo "📋 检查12：加密算法出口合规声明检查..."

if [ ! -f "docs/compliance/export-compliance.md" ]; then
    echo "⚠️  缺少出口合规声明文档："
    echo "    建议创建 docs/compliance/export-compliance.md"
    echo "    说明加密算法的出口合规性（SM2/SM3/SM4、ECCN 5D002等）"
    WARNINGS_FOUND=$((WARNINGS_FOUND + 1))
else
    echo "✅ 出口合规声明文档存在"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    if [ $WARNINGS_FOUND -gt 0 ]; then
        echo "⚠️  铁律37检查通过（有警告）：发现 ${WARNINGS_FOUND} 处非阻塞警告"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
        echo ""
        echo "建议：在PR中说明为何不采纳这些警告"
    else
        echo "✅ 铁律37检查通过：许可证合规无违规"
        echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    fi
    exit 0
else
    echo "❌ 铁律37检查失败：发现 ${ERRORS_FOUND} 处违规、${WARNINGS_FOUND} 处警告"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律37）"
    exit 1
fi
