#!/bin/bash
# =============================================================================
# Changelog生成脚本（比顶级项目更详细）
# 基于Git commits自动生成changelog
# =============================================================================

set -e

VERSION="${1:-}"
LAST_VERSION="${2:-}"

if [ -z "$VERSION" ]; then
    echo "用法: $0 <新版本> [上一版本]"
    echo "示例: $0 v1.1.0 v1.0.0"
    exit 1
fi

echo "📝 生成 PKS-DB $VERSION Changelog..."

# =============================================================================
# 1. 获取Git日志（比顶级项目更详细）
# =============================================================================
echo "📋 步骤1：获取Git日志..."

if [ -z "$LAST_VERSION" ]; then
    # 自动获取上一版本
    LAST_VERSION=$(git describe --tags --abbrev=0 2>/dev/null | sed 's/v//')
    if [ -z "$LAST_VERSION" ]; then
        LAST_VERSION="v0.0.0"
    fi
fi

echo "从 $LAST_VERSION 到 $VERSION 的变更："

# 获取commits（比顶级项目更详细）
COMMITS=$(git log \
    ${LAST_VERSION}..HEAD \
    --pretty=format:"%H" \
    --reverse \
    2>/dev/null || echo "")

if [ -z "$COMMITS" ]; then
    echo "❌ 未找到任何commits"
    exit 1
fi

COMMIT_COUNT=$(echo "$COMMITS" | wc -l)
echo "找到 $COMMIT_COUNT 个commits"

# =============================================================================
# 2. 分类Commits（比顶级项目更详细分类）
# =============================================================================
echo "📋 步骤2：分类Commits..."

ADDED_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -E "^feat\(" || echo "")
FIX_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -E "^fix\(" || echo "")
CHANGED_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -E "^refactor\(|perf\(|style\(" || echo "")
DOC_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -E "^docs\(|chore\(" || echo "")
TEST_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -E "^test\(" || echo "")
OTHER_COMMITS=$(git log ${LAST_VERSION}..HEAD --pretty=format:"%h %s" --reverse | grep -vE "^feat\(|fix\(|refactor\(|perf\(|style\(|docs\(|chore\(|test\(" || echo "")

ADDED_COUNT=$(echo "$ADDED_COMMITS" | wc -l)
CHANGED_COUNT=$(echo "$CHANGED_COMMITS" | wc -l)
DOC_COUNT=$(echo "$DOC_COMMITS" | wc -l)
TEST_COUNT=$(echo "$TEST_COMMITS" | wc -l)
OTHER_COUNT=$(echo "$OTHER_COMMITS" | wc -l)

echo "新增功能: $ADDED_COUNT"
echo "改进优化: $CHANGED_COUNT"
echo "文档更新: $DOC_COUNT"
echo "测试更新: $TEST_COUNT"
echo "其他变更: $OTHER_COUNT"

# =============================================================================
# 3. 生成Changelog（比顶级项目更详细）
# =============================================================================
echo "📋 步骤3：生成Changelog..."

CHANGELOG_FILE="CHANGELOG.md"
CHANGELOG_TMP="CHANGELOG.md.tmp"

# 生成时间
RELEASE_DATE=$(date -u +"%Y-%m-%d")

# 创建新版本changelog
cat > "$CHANGELOG_TMP" <<EOF
# PKS-DB $VERSION

**发布日期**: $RELEASE_DATE
**上一版本**: $LAST_VERSION

---

## 🎉 新增功能（Added）

$(if [ -n "$ADDED_COMMITS" ]; then
    echo "$ADDED_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无新增功能"
fi)

## ✨ 改进优化（Changed）

$(if [ -n "$CHANGED_COMMITS" ]; then
    echo "$CHANGED_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无改进优化"
fi)

## 🐛 Bug修复（Fixed）

$(if [ -n "$FIX_COMMITS" ]; then
    echo "$FIX_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无Bug修复"
fi)

## 📝 文档更新（Documentation）

$(if [ -n "$DOC_COMMITS" ]; then
    echo "$DOC_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无文档更新"
fi)

## 🧪 测试更新（Tests）

$(if [ -n "$TEST_COMMITS" ]; then
    echo "$TEST_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无测试更新"
fi)

## 🔧 其他变更（Other Changes）

$(if [ -n "$OTHER_COMMITS" ]; then
    echo "$OTHER_COMMITS" | while read -r commit msg; do
        commit_hash=$(echo "$commit" | awk '{print $1}')
        commit_msg=$(echo "$commit" | cut -d' ' -f2-)
        echo "- $commit_msg ([\`$commit_hash\`](https://github.com/pks-db/pks-db/commit/$commit_hash))"
    done
else
    echo "无其他变更"
fi)

---

## 📊 统计（Statistics）

- **总变更数**: $COMMIT_COUNT
- **新增功能**: $ADDED_COUNT
- **改进优化**: $CHANGED_COUNT
- **Bug修复**: $FIX_COUNT
- **文档更新**: $DOC_COUNT
- **测试更新**: $TEST_COUNT
- **其他变更**: $OTHER_COUNT

---

## ⬇️ 升级指南（Upgrade Guide）

$(if [ -f "UPGRADE_GUIDE.md" ]; then
    echo "详见 [UPGRADE_GUIDE.md](UPGRADE_GUIDE.md)"
else
    echo "无破坏性变更，无需升级指南"
fi)

---

## 🐛 已知问题（Known Issues）

$(if [ -f "KNOWN_ISSUES.md" ]; then
    echo "详见 [KNOWN_ISSUES.md](KNOWN_ISSUES.md)"
else
    echo "无已知问题"
fi)

---

## 🔒 安全更新（Security Updates）

$(if grep -q "security" <<< "$ADDED_COMMITS"; then
    echo "本版本包含安全更新，建议立即升级。"
else
    echo "本版本无安全更新。"
fi)

---

**完整Changelog**: [CHANGELOG.md](CHANGELOG.md)

EOF

# =============================================================================
# 4. 更新主CHANGELOG（比顶级项目更详细）
# =============================================================================
echo "📋 步骤4：更新主CHANGELOG..."

if [ -f "$CHANGELOG_FILE" ]; then
    # 备份现有CHANGELOG
    cp "$CHANGELOG_FILE" "${CHANGELOG_FILE}.backup"

    # 在开头插入新版本changelog
    cat "$CHANGELOG_TMP" > "$CHANGELOG_FILE.new"
    echo "" >> "$CHANGELOG_FILE.new"
    echo "" >> "$CHANGELOG_FILE.new"
    cat "$CHANGELOG_FILE" >> "$CHANGELOG_FILE.new"

    # 替换文件
    mv "$CHANGELOG_FILE.new" "$CHANGELOG_FILE"

    echo "✅ 已更新CHANGELOG.md"
else
    echo "❌ CHANGELOG.md不存在"
    exit 1
fi

# =============================================================================
# 5. 生成Release Notes（比顶级项目更详细）
# =============================================================================
echo "📋 步骤5：生成Release Notes..."

RELEASE_NOTES_FILE="RELEASE_NOTES.md"

cat > "$RELEASE_NOTES_FILE" <<EOF
# PKS-DB $VERSION Release Notes

**发布日期**: $RELEASE_DATE
**版本类型**: $(echo "$VERSION" | grep -E "0\.0\.|alpha|beta|rc" && echo "预发布版本" || echo "稳定版本")

---

## 🎉 新增功能（Highlights）

$(if [ -n "$ADDED_COMMITS" ]; then
    echo "$ADDED_COMMITS" | head -5 | while read -r commit msg; do
        commit_msg=$(echo "$commit" | cut -d' ' -f2- | sed 's/^[a-z]*(\(.*\)): */\1/')
        echo "- $commit_msg"
    done
else
    echo "无新增功能"
fi)

---

## ✨ 重要改进（Important Changes）

$(if [ -n "$CHANGED_COMMITS" ]; then
    echo "$CHANGED_COMMITS" | head -5 | while read -r commit msg; do
        commit_msg=$(echo "$commit" | cut -d' ' -f2- | sed 's/^[a-z]*(\(.*\)): */\1/')
        echo "- $commit_msg"
    done
else
    echo "无重要改进"
fi)

---

## 🐛 重要修复（Critical Fixes）

$(if [ -n "$FIX_COMMITS" ]; then
    echo "$FIX_COMMITS" | head -3 | while read -r commit msg; do
        commit_msg=$(echo "$commit" | cut -d' ' -f2- | sed 's/^[a-z]*(\(.*\)): */\1/')
        echo "- $commit_msg"
    done
else
    echo "无重要修复"
fi)

---

## 📚 文档更新（Documentation Updates）

$(if [ -n "$DOC_COMMITS" ]; then
    echo "$DOC_COMMITS" | head -3 | while read -r commit msg; do
        commit_msg=$(echo "$commit" | cut -d' ' -f2- | sed 's/^[a-z]*(\(.*\)): */\1/')
        echo "- $commit_msg"
    done
else
    echo "无文档更新"
fi)

---

## 🔄 升级指南（Upgrade Instructions）

\`\`\`bash
# 使用cargo安装
cargo install pks-db --version $VERSION

# 或手动下载
wget https://github.com/pks-db/pks-db/releases/download/v$VERSION/pks-db-v$VERSION.tar.gz
tar -xzf pks-db-v$VERSION.tar.gz
cd pks-db-v$VERSION
cargo install --path .
\`\`\`

---

## 🔒 安全更新（Security Updates）

$(if grep -q "security" <<< "$ADDED_COMMITS"; then
    echo "⚠️ 本版本包含安全更新，建议立即升级。"
    echo ""
    echo "影响的安全漏洞："
    echo "$ADDED_COMMITS" | grep -i "security" | while read -r commit msg; do
        commit_msg=$(echo "$commit" | cut -d' ' -f2- | sed 's/^[a-z]*(\(.*\)): */\1/')
        echo "- $commit_msg"
    done
else
    echo "本版本无安全更新。"
fi)

---

## ⚠️ 破坏性变更（Breaking Changes）

$(if grep -q "!" <<< "$ADDED_COMMITS"; then
    echo "⚠️ 本版本包含破坏性变更，请仔细阅读升级指南。"
else
    echo "本版本无破坏性变更。"
fi)

---

## 📋 完整Changelog

[CHANGELOG.md](CHANGELOG.md)

EOF

echo "✅ 已生成RELEASE_NOTES.md"

# =============================================================================
# 6. 清理（比顶级项目更严格）
# =============================================================================
echo "📋 步骤6：清理..."

rm "$CHANGELOG_TMP"

echo "✅ Changelog生成完成！"
echo ""
echo "生成文件："
echo "  - CHANGELOG.md"
echo "  - RELEASE_NOTES.md"
echo ""
echo "请检查生成的changelog是否符合预期。"

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "✅ Changelog生成完成：PKS-DB $VERSION"
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo ""
echo "📊 变更统计："
echo "  - 总变更数: $COMMIT_COUNT"
echo "  - 新增功能: $ADDED_COUNT"
echo "  - 改进优化: $CHANGED_COUNT"
echo "  - Bug修复: $FIX_COUNT"
echo "  - 文档更新: $DOC_COUNT"
echo "  - 测试更新: $TEST_COUNT"
echo "  - 其他变更: $OTHER_COUNT"
echo ""
echo "📖 查看详细："
echo "  - cat CHANGELOG.md"
echo "  - cat RELEASE_NOTES.md"
echo ""
echo "📖 详细规则：docs/releases/release-strategy.md"
echo ""
echo "🚀 下一步："
echo "  1. 审查生成的changelog"
echo "  2. 更新CHANGELOG.md和RELEASE_NOTES.md"
echo "  3. 提交到GitHub"
echo "  4. 创建Git Tag: git tag v$VERSION"
echo "  5. 推送到GitHub: git push && git push --tags"
echo "  6. 发布到crates.io: cargo publish"
exit 0
