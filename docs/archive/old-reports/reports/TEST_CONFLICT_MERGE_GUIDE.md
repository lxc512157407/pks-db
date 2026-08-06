# 测试文件冲突合并指南

> **目的**：解决 `*_coverage_tests.rs` 和 `*_tests.rs` 的冲突，合并测试内容
> **原则**：保留所有测试用例，避免测试覆盖丢失

## 📋 冲突文件清单（27个）

| Coverage测试 | 标准测试 | 行数对比 | 建议操作 |
|------------|---------|---------|---------|
| `adaptive_cache_coverage_tests.rs` | `adaptive_cache_tests.rs` | 444 vs 130 | 合并到coverage版本 |
| `agent_memory_coverage_tests.rs` | `agent_memory_tests.rs` | 454 vs 113 | 合并到coverage版本 |
| `audit_log_coverage_tests.rs` | `audit_log_tests.rs` | 243 vs 87 | 合并到coverage版本 |
| `aeris_filter_coverage_tests.rs` | `aeris_filter_tests.rs` | 需检查 | 需检查 |
| `cache_filter_plan_coverage_tests.rs` | `cache_filter_plan_tests.rs` | 需检查 | 需检查 |
| `cli_deep_boundary_tests.rs` | `cli_boundary_tests.rs` | 需检查 | 需检查 |
| `crypto_deep_boundary_tests.rs` | `crypto_boundary_tests.rs` | 需检查 | 需检查 |
| `entity_graph_coverage_tests.rs` | `entity_graph_tests.rs` | 需检查 | 需检查 |
| `executor_field_security_coverage_tests.rs` | `executor_field_security_tests.rs` | 需检查 | 需检查 |
| `executor_pipeline_deep_boundary_tests.rs` | `executor_pipeline_boundary_tests.rs` | 需检查 | 需检查 |
| `filter_plan_cov_tests.rs` | `filter_plan_tests.rs` | 需检查 | 需检查 |
| `hybrid_search_coverage_tests.rs` | `hybrid_search_tests.rs` | 需检查 | 需检查 |
| `lock_util_coverage_tests.rs` | `lock_util_tests.rs` | 需检查 | 需检查 |
| `metrics_coverage_tests.rs` | `metrics_tests.rs` | 需检查 | 需检查 |
| `plugin_boundary_coverage_tests.rs` | `plugin_boundary_tests.rs` | 需检查 | 需检查 |
| `plugin_registry_coverage_tests.rs` | `plugin_registry_tests.rs` | 需检查 | 需检查 |
| `protocol_filter_cov_tests.rs` | `protocol_filter_tests.rs` | 需检查 | 需检查 |
| `protocol_operation_coverage_tests.rs` | `protocol_operation_tests.rs` | 需检查 | 需检查 |
| `protocol_validate_coverage_tests.rs` | `protocol_validate_tests.rs` | 需检查 | 需检查 |
| `result_cache_coverage_tests.rs` | `result_cache_tests.rs` | 需检查 | 需检查 |
| `saga_executor_coverage_tests.rs` | `saga_executor_tests.rs` | 需检查 | 需检查 |
| `storage_core_coverage_tests.rs` | `storage_core_tests.rs` | 需检查 | 需检查 |
| `storage_materialized_view_coverage_tests.rs` | `storage_materialized_view_tests.rs` | 需检查 | 需检查 |
| `storage_observer_coverage_tests.rs` | `storage_observer_tests.rs` | 需检查 | 需检查 |
| `storage_snapshot_coverage_tests.rs` | `storage_snapshot_tests.rs` | 需检查 | 需检查 |
| `ttl_coverage_tests.rs` | `ttl_tests.rs` | 需检查 | 需检查 |
| `zset_view_cov_tests.rs` | `zset_view_tests.rs` | 需检查 | 需检查 |

## 🔧 合并策略

### 策略1：智能合并（推荐）
对于大多数情况，coverage测试包含更全面的测试用例：

1. **备份两个文件**
   ```bash
   cp tests/adaptive_cache_coverage_tests.rs tests/adaptive_cache_tests.rs.new
   cp tests/adaptive_cache_tests.rs tests/adaptive_cache_tests.rs.old
   ```

2. **比较测试函数**
   ```bash
   grep "^fn " tests/adaptive_cache_coverage_tests.rs | grep test
   grep "^fn " tests/adaptive_cache_tests.rs | grep test
   ```

3. **手动合并缺失的测试**
   - 保留coverage测试中的所有测试用例
   - 添加standard测试中独有的测试用例
   - 统一测试命名风格

4. **重命名为标准名称**
   ```bash
   mv tests/adaptive_cache_tests.rs.new tests/adaptive_cache_tests.rs
   git rm tests/adaptive_cache_coverage_tests.rs
   ```

### 策略2：内容追加（快速）
如果两个文件测试不同的方面：

1. **在standard测试文件末尾追加coverage测试**
   ```bash
   cat tests/adaptive_cache_coverage_tests.rs >> tests/adaptive_cache_tests.rs
   ```

2. **删除coverage测试文件**
   ```bash
   git rm tests/adaptive_cache_coverage_tests.rs
   ```

3. **手动清理重复的use语句和模块声明**

### 策略3：选择性合并（精确）
当两个文件有大量重叠时：

1. **使用diff工具查看差异**
   ```bash
   diff tests/adaptive_cache_coverage_tests.rs tests/adaptive_cache_tests.rs
   ```

2. **提取独有的测试函数**
   - 手动识别coverage测试中独有的函数
   - 添加到standard测试文件

3. **删除coverage测试文件**

## 📝 合并检查清单

对每个合并的文件，确保：

- [ ] **所有测试用例都已保留**
- [ ] **没有重复的测试函数**
- [ ] **use语句已合并去重**
- [ ] **测试命名风格统一**
- [ ] **文档注释完整**
- [ ] **编译无错误**：`cargo test --file <file>`
- [ ] **测试全部通过**：`cargo test`

## 🚀 批量处理脚本

### 自动分析脚本
```bash
python scripts/analyze-test-conflicts.py
```

### 合并辅助脚本
```bash
python scripts/merge-test-conflicts.py
```

### 手动合并示例
```bash
# 示例：合并 adaptive_cache 测试
# 1. 比较内容
diff tests/adaptive_cache_coverage_tests.rs tests/adaptive_cache_tests.rs

# 2. 手动合并（使用编辑器）
# 将coverage测试中的独有测试函数添加到standard测试

# 3. 验证
cargo test --test adaptive_cache

# 4. 提交
git add tests/adaptive_cache_tests.rs
git rm tests/adaptive_cache_coverage_tests.rs
git commit -m "merge(tests): 合并 adaptive_cache 测试文件"
```

## ⚠️ 注意事项

1. **避免测试丢失**：合并前仔细检查两个文件的所有测试用例
2. **保持测试独立**：确保每个测试函数独立运行
3. **验证测试通过**：合并后运行测试确保没有破坏
4. **文档更新**：更新测试文件顶部的文档注释

## 📊 合并进度跟踪

| 状态 | 数量 | 文件列表 |
|------|------|---------|
| ✅ 已合并 | 1 | adaptive_cache |
| ⏳ 进行中 | 0 | - |
| 📋 待处理 | 26 | 其余26个冲突 |

---

**最后更新**：2026-07-12
**维护者**：PKS-DB Development Team
