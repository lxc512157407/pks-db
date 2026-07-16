#!/bin/bash
# =============================================================================
# 铁律36：密钥泄露检查脚本（比顶级项目更严格）
# 检测硬编码密钥、API密钥、密码、私钥、token等敏感信息
# =============================================================================

set -e

echo "🔒 执行铁律36：密钥泄露检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测硬编码密钥模式
# =============================================================================
echo "📋 检查1：硬编码密钥模式检测..."

# 检测模式1：password = "xxx"
if grep -rn 'password\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example\|//.*placeholder\|///.*placeholder" | head -5; then
    echo "❌ 发现硬编码密码违规："
    grep -rn 'password\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  password: "hardcoded_password"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  password: std::env::var("DB_PASSWORD")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无硬编码密码"
fi

# 检测模式2：api_key = "xxx"
if grep -rn 'api_key\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5; then
    echo "❌ 发现硬编码API密钥违规："
    grep -rn 'api_key\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  api_key: "sk-1234567890abcdef"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  api_key: std::env::var("API_KEY")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无硬编码API密钥"
fi

# 检测模式3：secret = "xxx"
if grep -rn 'secret\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5; then
    echo "❌ 发现硬编码secret违规："
    grep -rn 'secret\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  secret: "my-secret-key"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  secret: std::env::var("SECRET_KEY")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无硬编码secret"
fi

# =============================================================================
# 2. 检测私钥文件模式
# =============================================================================
echo "📋 检查2：私钥文件检测..."

# 检测模式：.pem, .key, .p12文件
if find src/ -type f \( -name "*.pem" -o -name "*.key" -o -name "*.p12" -o -name "*.pfx" \) 2>/dev/null | head -5; then
    echo "❌ 发现私钥文件违规："
    find src/ -type f \( -name "*.pem" -o -name "*.key" -o -name "*.p12" \) 2>/dev/null | head -5
    echo ""
    echo "修复建议："
    echo "    移除私钥文件，使用环境变量或密钥管理服务"
    ((ERRORS_FOUND++))
else
    echo "✅ 无私钥文件"
fi

# 检测模式：-----BEGIN PRIVATE KEY-----
if grep -r "BEGIN.*PRIVATE KEY\|BEGIN.*RSA PRIVATE KEY" src/ --include="*.rs" | head -5; then
    echo "❌ 发现私钥内容违规："
    grep -rn "BEGIN.*PRIVATE KEY" src/ --include="*.rs" | head -5
    echo ""
    echo "修复建议："
    echo "    移除私钥内容，使用环境变量或密钥管理服务"
    ((ERRORS_FOUND++))
else
    echo "✅ 无私钥内容"
fi

# =============================================================================
# 3. 检测Token模式
# =============================================================================
echo "📋 检查3：Token检测..."

# 检测模式1：token = "xxx"
if grep -rn 'token\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5; then
    echo "❌ 发现硬编码token违规："
    grep -rn 'token\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  token: "ghp_1234567890abcdef"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  token: std::env::var("GITHUB_TOKEN")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无硬编码token"
fi

# 检测模式2：GitHub token模式
if grep -rn 'ghp_[a-zA-Z0-9]{36}\|gho_[a-zA-Z0-9]{36}\|ghu_[a-zA-Z0-9]{36}' src/ --include="*.rs" | head -5; then
    echo "❌ 发现GitHub token泄露违规："
    grep -rn 'ghp_[a-zA-Z0-9]{36}\|gho_[a-zA-Z0-9]{36}' src/ --include="*.rs" | head -5
    echo ""
    echo "修复建议："
    echo "    立即撤销泄露的token，使用环境变量"
    ((ERRORS_FOUND++))
else
    echo "✅ 无GitHub token泄露"
fi

# =============================================================================
# 4. 检测数据库连接字符串
# =============================================================================
echo "📋 检查4：数据库连接字符串检测..."

# 检测模式：postgres://, mysql://, mongodb://
if grep -rn 'postgres://\|mysql://\|mongodb://\|redis://' src/ --include="*.rs" | grep -v "//.*example\|///.*example\|localhost\|127.0.0.1" | head -5; then
    echo "❌ 发现数据库连接字符串泄露违规："
    grep -rn 'postgres://\|mysql://\|mongodb://\|redis://' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  url: "postgres://user:password@host/db"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  url: std::env::var("DATABASE_URL")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无数据库连接字符串泄露"
fi

# =============================================================================
# 5. 检测AWS/GCP/Azure密钥
# =============================================================================
echo "📋 检查5：云服务商密钥检测..."

# 检测AWS Access Key
if grep -rn 'AKIA[0-9A-Z]{16}' src/ --include="*.rs" | head -5; then
    echo "❌ 发现AWS Access Key泄露违规："
    grep -rn 'AKIA[0-9A-Z]{16}' src/ --include="*.rs" | head -5
    echo ""
    echo "修复建议："
    echo "    立即撤销泄露的Access Key，使用环境变量或IAM角色"
    ((ERRORS_FOUND++))
else
    echo "✅ 无AWS Access Key泄露"
fi

# 检测GCP Service Account
if grep -rn '"type":\s*"service_account"' src/ --include="*.rs" | head -5; then
    echo "❌ 发现GCP Service Account泄露违规："
    grep -rn '"type":\s*"service_account"' src/ --include="*.rs" | head -5
    echo ""
    echo "修复建议："
    echo "    移除Service Account密钥，使用Workload Identity Federation"
    ((ERRORS_FOUND++))
else
    echo "✅ 无GCP Service Account泄露"
fi

# =============================================================================
# 6. 检测JWT密钥
# =============================================================================
echo "📋 检查6：JWT密钥检测..."

# 检测JWT secret模式
if grep -rn 'jwt.*secret\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5; then
    echo "❌ 发现JWT密钥泄露违规："
    grep -rn 'jwt.*secret\s*=\s*"' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo '  jwt_secret: "my-jwt-secret-key"'
    echo ""
    echo "  // ✅ 合规（从环境变量读取）"
    echo '  jwt_secret: std::env::var("JWT_SECRET")?'
    ((ERRORS_FOUND++))
else
    echo "✅ 无JWT密钥泄露"
fi

# =============================================================================
# 7. 检测Base64编码的密钥
# =============================================================================
echo "📋 检查7：Base64编码密钥检测..."

# 检测长Base64字符串（可能是编码的密钥）
if grep -rn '"[A-Za-z0-9+/]{40,}={0,2}"' src/ --include="*.rs" | grep -v "//.*example\|///.*example\|const.*BASE64\|///.*test" | head -5; then
    echo "⚠️  发现可能Base64编码的密钥："
    grep -rn '"[A-Za-z0-9+/]{40,}={0,2}"' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "建议：确认这些长Base64字符串不是密钥"
    ((ERRORS_FOUND++))
else
    echo "✅ 无可疑Base64字符串"
fi

# =============================================================================
# 8. 检测UUID/GUID模式（可能是密钥ID）
# =============================================================================
echo "📋 检查8：UUID/GUID检测..."

# 检测API Key ID模式（sk-开头）
if grep -rn 'sk-[a-zA-Z0-9]{20,}' src/ --include="*.rs" | grep -v "//.*example\|///.*example" | head -5; then
    echo "⚠️  发现可能API Key ID："
    grep -rn 'sk-[a-zA-Z0-9]{20,}' src/ --include="*.rs" | grep -v "//.*example" | head -5
    echo ""
    echo "建议：确认这些不是真实的API Key"
    ((ERRORS_FOUND++))
else
    echo "✅ 无可疑API Key ID"
fi

# =============================================================================
# 9. 检测git历史中的密钥
# =============================================================================
echo "📋 检查9：Git历史密钥检测..."

# 检测git历史中的密钥（简化版，实际应该使用git-secrets）
if git log --all --full-history -S "password\s*=\s*\"" --source src/ 2>/dev/null | head -5; then
    echo "⚠️  Git历史中发现可能的密钥："
    echo "    建议使用 git-secrets 工具扫描历史"
    echo "    安装：brew install git-secrets"
    ((ERRORS_FOUND++))
else
    echo "✅ Git历史密钥检查通过"
fi

# =============================================================================
# 10. 检测配置文件中的密钥
# =============================================================================
echo "📋 检查10：配置文件密钥检测..."

# 检测配置文件中的敏感信息
if find . -name "*.toml" -o -name "*.yaml" -o -name "*.yml" -o -name "*.json" | \
   xargs grep -l 'password\|api_key\|secret\|token' 2>/dev/null | \
   grep -v "example\|placeholder\|test" | head -5; then
    echo "⚠️  配置文件中发现可能的敏感信息："
    find . -name "*.toml" -o -name "*.yaml" -o -name "*.yml" -o -name "*.json" | \
       xargs grep -l 'password\|api_key\|secret' 2>/dev/null | \
       grep -v "example" | head -5
    echo ""
    echo "建议：使用环境变量替代配置文件中的敏感信息"
    ((ERRORS_FOUND++))
else
    echo "✅ 配置文件密钥检查通过"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律36检查通过：未发现密钥泄露"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "❌ 铁律36检查失败：发现 ${ERRORS_FOUND} 处密钥泄露违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "🚨 紧急行动："
    echo "1. 立即撤销泄露的密钥/API密钥/token"
    echo "2. 旋转所有可能泄露的凭证"
    echo "3. 审查git历史，使用git-filter-branch或BFG Repo-Cleaner移除"
    echo "4. 配置git-secrets防止未来泄露"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律36）"
    exit 1
fi
