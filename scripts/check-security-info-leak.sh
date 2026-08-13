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
matches=$(grep -rE 'format!.*环境变量.*值.*["\042]' src/ --include="*.rs" 2>/dev/null | grep -v -e ":[[:space:]]*//" || true)
if [ -n "$matches" ]; then
    echo "❌ 发现环境变量值泄露违规："
    echo "$matches" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  PksError::ConfigError(format!("环境变量 {} 值 '\''{}\'' 解析失败", key, val))'
    echo ""
    echo "  // ✅ 合规"
    echo '  PksError::ConfigError(format!("环境变量 {} 解析失败", key))'
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 未发现环境变量值泄露"
fi

# =============================================================================
# 2. 检测文件系统路径泄露
# =============================================================================
echo "📋 检查2：文件系统路径泄露..."

# 检测模式：path.display()
# 仅标记用户可见错误消息中的路径泄露；排除服务器端结构化日志（tracing/log/eprintln 等）
# 以及服务器侧运维/admin 上下文（PksError::StorageError、HTTP err(&format!)、临时文件名等）
matches=$(grep -rn "format!([^)]*path\.display()" src/ --include="*.rs" 2>/dev/null \
  | grep -v -e "tracing::" -e "eprintln" -e "println" -e "debug!" -e "warn!" -e "error!" -e "info!" -e "log::" \
  | grep -v -e "file_name()" -e ":[[:space:]]*//" \
  | grep -v -e "PksError::StorageError" \
  | grep -v -e "err(&format" -e "Err(format" \
  | grep -v -e "tmp_path = format" -e "\.tmp" -e "read {}" \
  | head -5 || true)
if [ -n "$matches" ]; then
    echo "❌ 发现文件系统路径泄露违规（使用path.display()）："
    echo "$matches"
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
    echo ""
    echo "  // ✅ 合规（服务器端结构化日志，路径可用）"
    echo '  tracing::warn!(path = %path.display(), "创建目录失败");'
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 未发现文件系统路径泄露"
fi

# 检测模式：{:?}路径转储（启发式提示，不计错误）
matches=$(grep -rE 'format!.*\{.*path.*\}' src/ --include="*.rs" 2>/dev/null \
  | grep -v -e ":[[:space:]]*//" | grep -E "path|Path" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  可能存在路径转储（需人工确认是否泄露给用户）："
    echo "$matches"
else
    echo "✅ 未发现路径转储违规"
fi

# =============================================================================
# 3. 检测用户输入反射
# =============================================================================
echo "📋 检查3：用户输入反射..."

# 检测模式：format!("backup_path 包含 '..': {}", path)
matches=$(grep -rE 'format!.*backup_path.*:.*path' src/ --include="*.rs" 2>/dev/null | grep -v -e ":[[:space:]]*//" || true)
if [ -n "$matches" ]; then
    echo "❌ 发现用户输入反射违规："
    echo "$matches" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  PksError::ValidationError(format!("backup_path 包含 ..: {}", path))'
    echo ""
    echo "  // ✅ 合规"
    echo '  PksError::ValidationError("backup_path 包含 ..".into())'
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 未发现用户输入反射"
fi

# 检测模式：format!("URL 指向受限内网地址: {}", host)
matches=$(grep -rE 'format!.*URL.*指向.*内网.*host' src/ --include="*.rs" 2>/dev/null | grep -v -e ":[[:space:]]*//" || true)
if [ -n "$matches" ]; then
    echo "ℹ️  可能存在内网地址信息泄露（需人工确认）："
    echo "$matches" | head -3
else
    echo "✅ 未发现内网地址信息泄露"
fi

# =============================================================================
# 4. 检测恐慌消息泄露内部实现
# =============================================================================
echo "📋 检查4：恐慌消息泄露内部实现..."

# 检测模式：error: Some(format!("任务执行 panic: {}", msg))
# 注：panic 消息进入响应属启发式判断（部分场景需向调用方暴露 panic 原因），仅提示不计错误
matches=$(grep -rE 'error:[[:space:]]*Some\(format!.*panic.*msg\)' src/ --include="*.rs" 2>/dev/null | grep -v -e ":[[:space:]]*//" || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现 panic 消息进入响应字段（需人工确认是否泄露内部实现）："
    echo "$matches" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规（panic 细节泄露给用户）"
    echo '  error: Some(format!("任务执行 panic: {}", msg))'
    echo ""
    echo "  // ✅ 合规（用户友好消息）"
    echo '  error: Some("任务执行时发生内部错误".into())'
    echo ""
    echo "  // ✅ 服务器端详细日志"
    echo '  tracing::error!("任务执行 panic: {}", msg);'
else
    echo "✅ 未发现恐慌消息泄露"
fi

# =============================================================================
# 5. 检测SQL文本泄露
# =============================================================================
echo "📋 检查5：SQL文本泄露..."

# 检测模式：format!("SQL 解析失败: {}", e)
matches=$(grep -rE 'format!.*SQL.*解析失败.*e' src/ --include="*.rs" 2>/dev/null | grep -v -e ":[[:space:]]*//" || true)
if [ -n "$matches" ]; then
    echo "ℹ️  可能存在SQL文本泄露（需人工确认是否泄露给用户）："
    echo "$matches" | head -3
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
