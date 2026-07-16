#!/bin/bash
# =============================================================================
# 铁律32：持久化完整性检查脚本
# 检测非原子写入、缺少WAL机制、schema版本校验
# =============================================================================

set -e

echo "🔒 执行铁律32：持久化完整性检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测非原子文件写入
# =============================================================================
echo "📋 检查1：非原子文件写入..."

# 检测模式1：std::fs::write直接写入目标路径
if grep -rn 'std::fs::write.*path\|std::fs::File::create.*path' src/ src/storage --include="*.rs" | \
   grep -v "\.tmp\|temp_path" | grep -v "//.*原子.*重命名\|///.*临时.*文件" | head -5; then
    echo "❌ 发现非原子文件写入违规："
    grep -rn 'std::fs::write.*path\|std::fs::File::create.*path' src/ src/storage --include="*.rs" | \
        grep -v "\.tmp\|temp_path" | grep -v "//.*原子.*重命名" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规（直接写入，崩溃时文件损坏）"
    echo "  std::fs::write(path, data)?;"
    echo ""
    echo "  // ✅ 合规（原子写入）"
    echo "  let temp_path = path.with_extension(\"tmp\");"
    echo "  std::fs::write(&temp_path, data)?;"
    echo "  std::fs::rename(&temp_path, path)?;"
    ((ERRORS_FOUND++))
else
    echo "✅ 文件写入原子性检查通过"
fi

# 检测模式2：没有使用rename的持久化函数
if grep -rn "fn.*save\|fn.*persist\|fn.*flush" src/storage src/engine --include="*.rs" | \
   grep -v "//.*临时.*文件\|///.*save.*helper" | \
   xargs -I {} sh -c 'grep -A5 "fn.*save\|fn.*persist" {} | grep -v "\.tmp\|with_extension.*tmp\|std::fs::rename" | head -1' | head -3; then
    echo "⚠️  发现持久化函数可能缺少原子重命名："
    echo "    建议使用write-to-temp+rename的原子写入模式"
    ((ERRORS_FOUND++))
else
    echo "✅ 持久化原子重命名检查通过"
fi

# =============================================================================
# 2. 检测WAL机制
# =============================================================================
echo "📋 检查2：WAL机制检查..."

# 检测模式1：关键数据操作没有WAL保护
CRITICAL_OPS=$(grep -rn "fn.*insert\|fn.*update\|fn.*delete" src/storage --include="*.rs" | \
   grep -v "//.*WAL\|///.*write.*ahead\|write_wal\|flush_wal" | \
   xargs -I {} sh -c 'grep -A20 "fn.*insert\|fn.*update\|fn.*delete" {} | grep -v "WAL\|wal\|journal" | \
   grep -E "std::fs::write.*path\|File::create" | head -1' | head -5)

if [ -n "$CRITICAL_OPS" ]; then
    echo "❌ 发现关键数据操作缺少WAL保护："
    echo "$CRITICAL_OPS"
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规（无WAL保护）"
    echo "  pub fn insert(&mut self, key: K, value: V) -> Result<(), E> {"
    echo "      self.data.insert(key, value.clone());"
    echo "      self.flush()"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（WAL保护）"
    echo "  pub fn insert(&mut self, key: K, value: V) -> Result<(), E> {"
    echo "      write_wal(WalEntry::Insert(key, &value))?;"  // 1. 先写WAL"
    echo "      self.data.insert(key, value.clone());"
    echo "      self.flush()?;                              // 2. 再刷盘"
    echo "      clear_wal()?;                                  // 3. 清理WAL"
    echo "      Ok(())"
    echo "  }"
    ((ERRORS_FOUND++))
else
    echo "✅ WAL机制检查通过"
fi

# 检测模式2：没有wal相关的导入或类型
if ! grep -r "WalEntry\|wal_entry\|WAL\|journal" src/storage/bitcask --include="*.rs" | \
   grep -v "//.*WAL.*注释\|///.*WAL.*说明" | grep -v "mod.*wal\|use.*wal" | head -1; then
    echo "⚠️  storage/bitcask模块可能缺少WAL机制"
    echo "    Bitcask存储引擎应该有WAL机制保证崩溃恢复"
    ((ERRORS_FOUND++))
else
    echo "✅ bitcask WAL机制检查通过"
fi

# =============================================================================
# 3. 检测schema版本校验
# =============================================================================
echo "📋 检查3：schema版本校验检查..."

# 检测模式：加载数据时没有版本检查
if grep -rn "fn.*load\|fn.*recover\|fn.*restore" src/storage --include="*.rs" | \
   xargs -I {} sh -c 'grep -A15 "fn.*load\|fn.*recover" {} | grep -v "schema.*version\|版本.*不.*匹配\|version.*check" | \
   grep -E "PaxTable::new\|Entity::new\|Table::new" | head -1' | head -3; then
    echo "⚠️  发现数据加载可能缺少schema版本校验："
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（无版本校验）"
    echo "  let table = PaxTable::new(&entity)?;"
    echo ""
    echo "  // ✅ 合规（严格版本校验）"
    echo "  if table.schema_version != entity.schema_version {"
    echo "      return Err(PksError::SchemaMismatch {"
    echo "          table: table.schema_version,"
    echo "          expected: entity.schema_version,"
    echo "      });"
    echo "  }"
    echo "  let table = PaxTable::new(&entity)?;"
    ((ERRORS_FOUND++))
else
    echo "✅ schema版本校验检查通过"
fi

# 检测模式2：实体schema变更时没有版本递增
if grep -rn "struct.*Entity\|struct.*Schema" src/engine src/entity --include="*.rs" | \
   xargs -I {} sh -c 'grep -A10 "struct.*Entity\|struct.*Schema" {} | grep -v "version: u32\|version: usize" | \
   head -1' | head -3; then
    echo "⚠️  发现Entity/Schema结构体可能缺少version字段"
    echo "    schema版本字段用于检测schema不匹配"
    ((ERRORS_FOUND++))
else
    echo "✅ Entity/Schema版本字段检查通过"
fi

# =============================================================================
# 4. 检测checkpoint实现
# =============================================================================
echo "📋 检查4：checkpoint实现检查..."

# 检测模式：有checkpoint相关代码但没有原子写入
if grep -rn "checkpoint\|check_point" src/storage --include="*.rs" | \
   xargs -I {} sh -c 'grep -A15 "checkpoint\|check_point" {} | grep -v "atomic.*write\|\.tmp\|std::fs::rename" | \
   head -1' | head -3; then
    echo "⚠️  发现checkpoint可能缺少原子写入："
    echo "    checkpoint应该使用write-to-temp+rename的原子写入模式"
    ((ERRORS_FOUND++))
else
    echo "✅ checkpoint原子写入检查通过"
fi

# =============================================================================
# 5. 检测崩溃恢复逻辑
# =============================================================================
echo "📋 检查5：崩溃恢复逻辑检查..."

# 检测模式：加载失败时没有回滚机制
if grep -rn "fn.*load.*\\|.*Err\\(.*\\).*\\{" src/storage src/engine --include="*.rs" | \
   xargs -I {} sh -c 'grep -A30 "fn.*load.*Err" {} | grep -v "rollback\|恢复.*失败.*回.*\|清理.*状态\|partial.*load" | \
   head -1' | head -3; then
    echo "⚠️  发现加载失败可能缺少回滚机制："
    echo "    加载失败时应该回滚到之前的一致状态"
    ((ERRORS_FOUND++))
else
    echo "✅ 崩溃恢复回滚机制检查通过"
fi

# =============================================================================
# 6. 检测写入顺序
# =============================================================================
echo "📋 检查6：写入顺序检查（remove写序倒置问题）..."

# 检测模式：先修改索引再写日志（Bitcask S1问题）
if grep -rn "index\\.remove\\|\\.delete\\(" src/storage/bitcask --include="*.rs" | \
   xargs -I {} sh -c 'grep -B3 -A10 "index\\.remove\\|\\.delete\\(" {} | \
   grep -A10 "index\\.remove\\|\\.delete\\(" {} | grep -E "append.*log\|write.*log\|\.wal\|journal" | \
   head -1' | head -3; then
    echo "❌ 发现remove写序倒置违规（先删索引再写日志）："
    echo "    如果append失败，索引已删除但日志未写，状态永久不一致"
    echo "    修复：先append日志，成功后再删除索引"
    ((ERRORS_FOUND++))
else
    echo "✅ remove写序检查通过"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律32检查通过：未发现持久化完整性违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "❌ 铁律32检查失败：发现 ${ERRORS_FOUND} 处持久化完整性违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律32）"
    exit 1
fi
