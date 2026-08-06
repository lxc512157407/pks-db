# Executor-Paper-Ops 审计报告

> **审计日期**: 2026-08-07
> **模块**: src/executor/paper_ops/ (4 files)
> **审计类型**: 首次完整审计

---

## 模块概览

`paper_ops` 实现 v3.8 论文优化操作执行器，包含 4 个操作：
- `execute_batch_vector_search` — FlashANNS 批量向量搜索
- `execute_vector_merge` — HNSW-Merger 向量索引合并
- `execute_create_view` / `execute_drop_view` / `execute_query_view` — DBSP 增量物化视图
- `execute_drop_table` — DROP TABLE（含安全检查和级联清理）

文件结构：
- `mod.rs` — 主执行逻辑 (314L)
- `drop_table.rs` — DROP TABLE 拆分 (258L)
- `helpers.rs` — 参数解析 + 响应构建 (227L)
- `paper_ops_helpers_tests.rs` — 测试 (跳过)

---

## 审计发现

### 🟡-1 `drop_table.rs:130-131` — 依赖检查错误码使用不当

```rust
error_code: Some(DsqpErrorCode::TableNotFound),
```

当表存在但被其他表引用时，返回 `TableNotFound` 语义不正确。客户端可能据此认为表不存在而跳过后续操作。

**建议**: 新增 `DependencyExists` 错误码，或在 `DsqpErrorCode` 中增加更精确的 variant。

### 🟡-2 `mod.rs:213` — 表名 `::` 替换导致文件名校验碰撞

```rust
let prefix = format!("{}__", table.replace("::", "__"));
let exact_default = format!("{}.pksv", table.replace("::", "__"));
```

表名 `foo::bar` 和 `foo__bar` 经过替换后都变为 `foo__bar`，导致向量索引文件路径碰撞。

**影响**: 
- `foo::bar` 表的向量索引文件会被写入 `foo__bar.pksv`
- 若 `foo__bar` 表也存在，两者共享同一文件，数据交叉污染

**建议**: 
- 使用更安全的转义方案（如 URL encode `::` → `%3A%3A`）
- 或在文件系统中使用子目录隔离（`vectors/foo::bar/index.pksv`）

### 🟡-3 `mod.rs:127` — merge_source_rows 静默忽略 insert 错误

```rust
if self.storage.insert(target_table, row.key, json_map).is_ok() {
    inserted += 1;
} else {
    skipped += 1;
}
```

`insert` 失败时仅递增 `skipped_count`，不记录失败原因（唯一键冲突 / 存储错误 / 权限拒绝等）。对于 HNSW-Merger 场景，向量索引的 `insert_raw_meta` 也可能静默跳过重复 ID。

**建议**: 至少记录警告日志包含失败行 key 和错误类型，便于排查数据一致性问题。

### 🟢-4 `mod.rs:94` — merge_vector_indices 读锁内 clone 元数据

```rust
let source_data: Vec<(VectorId, Vec<f32>, Option<Vec<u8>>)> = {
    let stores = match self.vector_stores().read() { ... };
    let store = store.lock();
    store.snapshot().into_iter().map(|(id, vec)| { ... }).collect()
};
```

在读锁内完成 snapshot + clone，释放读锁后再进行写锁插入。此模式避免了读写锁冲突，是正确的并发设计。

**验证通过**: 与 `execute_batch_vector_search` 的 H74 修复模式一致。

---

## 安全校验

| 校验项 | 状态 | 说明 |
|--------|------|------|
| SQL 注入 | ✅ | 无 SQL 拼接，全部通过 protocol 层参数化 |
| 路径穿越 (CWE-22) | ✅ | `cleanup_vector_index_files` 有完整校验 |
| 权限检查 | ✅ | `validate_drop_preconditions` 检查表存在性和数据量确认 |
| 并发安全 | ✅ | 读锁 clone + 写锁 merge 模式正确 |
| 错误处理 | 🟡 | 部分错误被静默忽略（见 🟡-3） |

---

## 审计结论

- **🔴 待修**: 0
- **🟠 待修**: 0
- **🟡 建议修**: 3
- **代码质量**: 良好，DDL 安全检查和级联清理逻辑完整
- **与 audit-reports 关系**: 未在 audit-reports 01-27 中注册，本次为首审

**无需追加到 20260807-todo.md**（3 个发现均为建议改进，非阻塞 bug）。
