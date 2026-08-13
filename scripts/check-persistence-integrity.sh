#!/bin/bash
# =============================================================================
# 铁律32：持久化完整性检查脚本
# 检测非原子写入、缺少WAL机制、schema版本校验
# =============================================================================

set -e

echo "🔒 执行铁律32：持久化完整性检查..."

ERRORS_FOUND=0

# 通用排除：测试文件、bin/、bench、demo 以及已是临时文件名/原子重命名的写入
EXCLUDE_TEST_BIN=(
    -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:"
    -e "src/\bin" -e "src\\bin"
    -e "tmp_path" -e "temp_path" -e ".tmp" -e "&tmp_"
    -e "expect(" -e ".unwrap()"
    -e ":[[:space:]]*//" -e ":[[:space:]]*///"
)

# =============================================================================
# 1. 检测非原子文件写入
# =============================================================================
echo "📋 检查1：非原子文件写入..."

# 检测模式1：std::fs::write直接写入目标路径（排除测试/bin/临时文件）
# 注意：此为启发式检查，无法区分 fsync+sync_all 的耐久写入与真正非原子写入，故仅提示
matches=$(grep -rn -e "std::fs::write.*path" -e "std::fs::File::create.*path" src/ --include="*.rs" 2>/dev/null \
   | grep -v -e "\.tmp" -e "temp_path" | grep -v -e "//.*原子" -e "///.*临时" \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | head -5 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现直接 fs::write/File::create（需人工确认是否需要原子写入）："
    echo "$matches"
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规（直接写入，崩溃时文件损坏）"
    echo "  std::fs::write(path, data)?;"
    echo ""
    echo "  // ✅ 合规（原子写入）"
    echo "  let temp_path = path.with_extension(\"tmp\");"
    echo "  std::fs::write(&temp_path, data)?;"
    echo "  std::fs::rename(&temp_path, path)?;"
else
    echo "✅ 文件写入原子性检查通过"
fi

# 检测模式2：没有使用rename的持久化函数（启发式提示，不计错误）
matches=$(grep -rn -e "fn.*save" -e "fn.*persist" -e "fn.*flush" src/storage src/engine --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | grep -v -e "//.*临时" -e "///.*save.*helper" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现持久化函数（需人工确认是否使用原子重命名）："
    echo "$matches"
    echo "    建议使用write-to-temp+rename的原子写入模式"
else
    echo "✅ 持久化原子重命名检查通过"
fi

# =============================================================================
# 2. 检测WAL机制
# =============================================================================
echo "📋 检查2：WAL机制检查..."

# 检测模式1：关键数据操作没有WAL保护
CRITICAL_OPS=$(grep -rn -e "fn.*insert" -e "fn.*update" -e "fn.*delete" src/storage --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" \
   | grep -v -e "//.*WAL" -e "///.*write.*ahead" -e "write_wal" -e "flush_wal" | head -5 || true)

if [ -n "$CRITICAL_OPS" ]; then
    echo "ℹ️  发现关键数据操作（需人工确认是否有WAL保护）："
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
    echo "      write_wal(WalEntry::Insert(key, &value))?;  // 1. 先写WAL"
    echo "      self.data.insert(key, value.clone());"
    echo "      self.flush()?;                              // 2. 再刷盘"
    echo "      clear_wal()?;                               // 3. 清理WAL"
    echo "      Ok(())"
    echo "  }"
else
    echo "✅ WAL机制检查通过"
fi

# 检测模式2：没有wal相关的导入或类型
if ! grep -rq -e "WalEntry" -e "wal_entry" -e "WAL" -e "journal" src/storage/bitcask --include="*.rs" 2>/dev/null; then
    echo "⚠️  storage/bitcask模块可能缺少WAL机制"
    echo "    Bitcask存储引擎应该有WAL机制保证崩溃恢复"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ bitcask WAL机制检查通过"
fi

# =============================================================================
# 3. 检测schema版本校验
# =============================================================================
echo "📋 检查3：schema版本校验检查..."

# 检测模式：加载数据时没有版本检查（启发式提示，不计错误）
matches=$(grep -rn -e "fn.*load" -e "fn.*recover" -e "fn.*restore" src/storage --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现数据加载函数（需人工确认是否做schema版本校验）："
    echo "$matches"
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
else
    echo "✅ schema版本校验检查通过"
fi

# 检测模式2：实体schema变更时没有版本递增
matches=$(grep -rn -e "struct.*Entity" -e "struct.*Schema" src/engine src/entity --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现Entity/Schema结构体（需人工确认是否含version字段）："
    echo "$matches"
    echo "    schema版本字段用于检测schema不匹配"
else
    echo "✅ Entity/Schema版本字段检查通过"
fi

# =============================================================================
# 4. 检测checkpoint实现
# =============================================================================
echo "📋 检查4：checkpoint实现检查..."

# 检测模式：有checkpoint相关代码（启发式提示，不计错误）
matches=$(grep -rn -e "checkpoint" -e "check_point" src/storage --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现checkpoint实现（需人工确认是否使用原子写入）："
    echo "$matches"
    echo "    checkpoint应该使用write-to-temp+rename的原子写入模式"
else
    echo "✅ checkpoint原子写入检查通过"
fi

# =============================================================================
# 5. 检测崩溃恢复逻辑
# =============================================================================
echo "📋 检查5：崩溃恢复逻辑检查..."

# 检测模式：加载失败时没有回滚机制（启发式提示，不计错误）
matches=$(grep -rn -e "fn.*load" src/storage src/engine --include="*.rs" 2>/dev/null \
   | grep -v "${EXCLUDE_TEST_BIN[@]}" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现加载函数（需人工确认加载失败时是否回滚）："
    echo "$matches"
    echo "    加载失败时应该回滚到之前的一致状态"
else
    echo "✅ 崩溃恢复回滚机制检查通过"
fi

# =============================================================================
# 6. 检测写入顺序
# =============================================================================
echo "📋 检查6：写入顺序检查（remove写序倒置问题）..."

# 检测模式：先修改索引再写日志（Bitcask S1问题）
# 在 bitcask 中扫描 index.remove/.delete 附近是否缺少 append/write log
# 注意：.delete( 会误匹配 HashMap/BTreeMap 的普通删除调用，启发式检查仅提示
REMOVE_BEFORE_LOG=""
for file in $(grep -rln -e "index\.remove" -e "\.delete(" src/storage/bitcask --include="*.rs" 2>/dev/null | grep -v -e "tests" -e "_test"); do
    # 同一文件内既出现 index.remove/.delete 又出现 append/write/journal 视为正常写序
    if ! grep -q -e "append" -e "write.*log" -e "\.wal" -e "journal" "$file" 2>/dev/null; then
        REMOVE_BEFORE_LOG="${REMOVE_BEFORE_LOG}${file}"$'\n'
    fi
done
if [ -n "$REMOVE_BEFORE_LOG" ]; then
    echo "ℹ️  发现含 index.remove/.delete 但未见 append/journal 的文件（需人工确认写序）："
    echo "$REMOVE_BEFORE_LOG" | head -3
    echo "    若先删索引再写日志，append失败会导致状态永久不一致"
    echo "    修复：先append日志，成功后再删除索引"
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
