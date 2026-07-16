#!/bin/bash
# =============================================================================
# 铁律30：信息泄露防护检查脚本
# 检测环境变量值泄露、文件路径泄露、用户输入反射
# =============================================================================

set -e

echo "🔒 执行铁律30：信息泄露防护检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测环境变量值泄露
# =============================================================================
echo "📋 检查1：环境变量值泄露..."

# 检测模式：format!("环境变量 {} 值 '{}' 解析失败", key, val)
if grep -rE 'format!.*环境变量.*值.*["\042]' src/ --include="*.rs" | grep -v "//"; then
    echo "❌ 发现环境变量值泄露违规："
    grep -rnE 'format!.*环境变量.*值.*["\042]' src/ --include="*.rs" | grep -v "//" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  PksError::ConfigError(format!("环境变量 {} 值 '\''{}\'' 解析失败", key, val))'
    echo ""
    echo "  // ✅ 合规"
    echo '  PksError::ConfigError(format!("环境变量 {} 解析失败", key))'
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现环境变量值泄露"
fi

# =============================================================================
# 2. 检测文件系统路径泄露
# =============================================================================
echo "📋 检查2：文件系统路径泄露..."

# 检测模式：path.display()
if grep -r "path\.display()" src/ --include="*.rs" | grep -v "//" | grep -v "file_name()"; then
    echo "❌ 发现文件系统路径泄露违规（使用path.display()）："
    grep -rn "path\.display()" src/ --include="*.rs" | grep -v "//" | grep -v "file_name()" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  PksError::StorageError(format!("创建目录失败 {}", path.display()))'
    echo ""
    echo "  // ✅ 合规（完全移除路径）"
    echo '  PksError::StorageError(format!("创建目录失败"))'
    echo ""
    echo "  // ✅ 合规（只显示文件名）"
    echo '  PksError::StorageError(format!("创建目录失败: {}", path.file_name().unwrap_or_default()))'
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现文件系统路径泄露"
fi

# 检测模式：{:?}路径转储
if grep -rE 'format!.*\{.*path.*\}' src/ --include="*.rs" | grep -v "//" | grep -E "path|Path"; then
    echo "⚠️  可能存在路径转储违规："
    grep -rnE 'format!.*\{.*path.*\}' src/ --include="*.rs" | grep -v "//" | grep -E "path|Path" | head -3
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现路径转储违规"
fi

# =============================================================================
# 3. 检测用户输入反射
# =============================================================================
echo "📋 检查3：用户输入反射..."

# 检测模式：format!("backup_path 包含 '..': {}", path)
if grep -rE 'format!.*backup_path.*:.*path' src/ --include="*.rs" | grep -v "//"; then
    echo "❌ 发现用户输入反射违规："
    grep -rnE 'format!.*backup_path.*:.*path' src/ --include="*.rs" | grep -v "//" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  PksError::ValidationError(format!("backup_path 包含 '\'..\'': {}", path))'
    echo ""
    echo "  // ✅ 合规"
    echo '  PksError::ValidationError("backup_path 包含 '\'..\'\'".into())'
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现用户输入反射"
fi

# 检测模式：format!("URL 指向受限内网地址: {}", host)
if grep -rE 'format!.*URL.*指向.*内网.*host' src/ --include="*.rs" | grep -v "//"; then
    echo "⚠️  可能存在内网地址信息泄露："
    grep -rnE 'format!.*URL.*指向.*内网.*host' src/ --include="*.rs" | grep -v "//" | head -3
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现内网地址信息泄露"
fi

# =============================================================================
# 4. 检测恐慌消息泄露
# =============================================================================
echo "📋 检查4：恐慌消息泄露内部实现..."

# 检测模式：error: Some(format!("任务执行 panic: {}", msg))
if grep -rE 'error:\s*Some\(format!.*panic.*msg\)' src/ --include="*.rs" | grep -v "//"; then
    echo "❌ 发现恐慌消息泄露违规："
    grep -rnE 'error:\s*Some\(format!.*panic.*msg\)' src/ --include="*.rs" | grep -v "//" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  error: Some(format!("任务执行 panic: {}", msg))'
    echo ""
    echo "  // ✅ 合规（用户友好消息）"
    echo '  error: Some("任务执行时发生内部错误".into())'
    echo ""
    echo "  // ✅ 服务器端详细日志"
    echo "  tracing::error!(\"任务执行 panic: {}\", msg);"
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现恐慌消息泄露"
fi

# =============================================================================
# 5. 检测SQL文本泄露
# =============================================================================
echo "📋 检查5：SQL文本泄露..."

# 检测模式：format!("SQL 解析失败: {}", e)
if grep -rE 'format!.*SQL.*解析失败.*e' src/ --include="*.rs" | grep -v "//"; then
    echo "⚠️  可能存在SQL文本泄露："
    grep -rnE 'format!.*SQL.*解析失败.*e' src/ --include="*.rs" | grep -v "//" | head -3
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现SQL文本泄露"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律30检查通过：未发现信息泄露违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "❌ 铁律30检查失败：发现 ${ERRORS_FOUND} 处违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律30）"
    exit 1
fi
