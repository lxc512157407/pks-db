# AUDIT-REPORT: src/executor/insert.rs + update.rs + delete.rs

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/insert.rs` + `src/executor/update.rs` + `src/executor/delete.rs` |
| 文件 | `insert.rs`(304L) + `update.rs`(215L) + `delete.rs`(124L) |
| 总行数 | 643 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 全调用点核验 |
| 调用点核验 | `execute_insert` → dispatch.rs:262,267 / `execute_upsert` → dispatch.rs:265,268 / `execute_update` → dispatch.rs:263 / `execute_delete` → dispatch.rs:264 / `index_vector_if_present` → insert.rs:132 / `index_text_if_present` → insert.rs:133 / `gsi_update` → insert.rs:135,259 / update.rs:176 / select_gsi.rs:66 / `gsi_remove` → insert.rs:232 / delete.rs:102 / update.rs:232 / `backfill_uids` → insert.rs:155,160 / `remove_vector_index/remove_text_index/rebuild_indexes` → utils.rs — 全部存活 |

## 调用点核验

```text
execute_insert
├── src/executor/dispatch.rs:262  (DsqpOperation::Insert)
└── src/executor/dispatch.rs:267  (DsqpOperation::BulkInsert)

execute_upsert
├── src/executor/dispatch.rs:265  (DsqpOperation::Upsert)
└── src/executor/dispatch.rs:268  (DsqpOperation::BulkUpsert)
    └── execute_insert (insert branch, line 191)
    └── execute_upsert_update (update branch, line 199)

execute_update
└── src/executor/dispatch.rs:263  (DsqpOperation::Update)

execute_delete
└── src/executor/dispatch.rs:264  (DsqpOperation::Delete)

gsi_update
├── src/executor/insert.rs:135    (execute_insert, 条件: has_vec || has_text || has_embed)
├── src/executor/insert.rs:259    (execute_upsert_update, 无条件)
├── src/executor/update.rs:176    (execute_update, 条件: needs_index_rebuild)
├── src/executor/select_gsi.rs:66 (ensure_global_secondary_index, 冷启动重建)
└── tests/* (测试路径)

gsi_remove
├── src/executor/insert.rs:232    (execute_upsert_update, 无条件)
├── src/executor/update.rs:232    (execute_upsert_update, 无条件)
├── src/executor/delete.rs:102    (execute_delete, 无条件)
└── tests/* (测试路径)
```

## 审计发现

### 🔴-1 `execute_upsert` 自动提交路径死锁

- **文件**: `insert.rs:173` + `insert.rs:191`
- **代码**:
  ```rust
  // insert.rs:173 — 入口取写锁
  let _upsert_write_guard = self.acquire_write_lock(&req.table, req.transaction_id())?;

  // insert.rs:190-191 — insert 分支调用 execute_insert
  let result = if existing.is_empty() {
      let insert_resp = self.execute_insert(req)?;  // ← 再次取写锁
  ```

  `execute_insert` 内部 (`insert.rs:49-50`) 再次调用 `acquire_write_lock(&req.table, req.transaction_id())`。
- **问题**: 对于自动提交（`txn_id = None`），`acquire_write_lock` 无重入保护（state.rs:465 的 `if let Some(tid)` 跳过检查）。自定义 `TxnTableLock::try_write_for` (`table_lock.rs:81-84`) 检测到 `autocommit_writer = true` 后进入 Condvar 等待，但持有者正是当前线程自身 → **自死锁**。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（锁语义正确但 re-entry 路径遗漏）
- **影响**: 自动提交模式下，Upsert 命中 insert 分支（`existing.is_empty()`）对所有客户端返回 `表写锁等待超时（疑似死锁）` 错误
- **建议**: 
  1. 在 `execute_upsert` 入口释放写锁后再调 `execute_insert`（但失去 RMW 原子性）
  2. 或提取 `execute_insert` 内部逻辑为 `execute_insert_unlocked`，`execute_upsert` 手动管理锁
  3. 或在 `acquire_write_lock` 中增加 autocommit re-entry 检测（记录 `thread_id` 允许重入）

### 🟡-2 GSI 更新条件不一致：INSERT/UPDATE 遗漏纯 GSI 表

- **文件**: `insert.rs:126-137` + `update.rs:147-168`
- **代码**:
  ```rust
  // insert.rs:126
  if has_vec || has_text || has_embed {
      let _index_write_guard = self.index_rebuild_lock.write()...;
      for (key, values) in &batch_refs {
          self.index_vector_if_present(...);
          self.index_text_if_present(...);
          if let Some(row) = self.storage.get(&req.table, *key)? {
              self.gsi_update(&row);  // ← 仅在辅助索引存在时更新
          }
      }
  }

  // update.rs:147-168 同理
  if needs_index_rebuild {  // needs_index_rebuild = has_vec || has_text || has_embed
      ...
      if needs_index_rebuild {
          self.gsi_update(&new_row);  // ← 同样仅在辅助索引存在时更新
      }
  }
  ```
- **问题**: `gsi_update` 调用被 `has_vec || has_text || has_embed` 条件包裹。但 `build_gsi_records` (`select_gsi.rs:23-43`) 遍历**所有字段**（除 `_id/id`）建索引，与向量/文本/embed 无关。对比：
  - `execute_delete` (`delete.rs:102`)：无条件 `self.gsi_remove(row.key)`
  - `execute_upsert_update` (`insert.rs:232,259`)：无条件 `gsi_remove` + `gsi_update`
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（GSI 更新逻辑错误地依赖辅助索引存在性）
- **影响**: 表定义 `indexed: true` 但无向量/文本字段时，INSERT 和 UPDATE 后 GSI 索引陈旧，等值查询返回过期结果或漏行
- **建议**: 将 `gsi_update` / `gsi_remove` 从 `if has_vec || has_text || has_embed` 块中提取出来，无条件调用（向量/文本索引仍受条件保护）

### 🟡-3 `backfill_uids` spawn_blocking 与显式事务的时序竞态

- **文件**: `insert.rs:146-163`
- **代码**:
  ```rust
  if entity_has_uid {
      let keys: Vec<i64> = batch_refs.iter().map(|(k, _)| *k).collect();
      let storage = Arc::clone(&self.storage);
      let table = req.table.clone();
      match tokio::runtime::Handle::try_current() {
          Ok(handle) => {
              handle.spawn_blocking(move || {
                  crate::executor::uid::backfill_uids(storage, table, keys);
              });
          }
          Err(_) => {
              crate::executor::uid::backfill_uids(storage, table, keys);
          }
      }
  }
  ```
- **问题**: `backfill_uids` 以 `None` txn_id（autocommit）运行在独立线程。若原始 INSERT 是显式事务的一部分：
  1. `insert_many_with_txn(table, batch, Some(txn_id))` 写入但未提交
  2. write guard 在 `execute_insert` 返回时释放（语句级）
  3. `spawn_blocking` 调度的 `backfill_uids` 调用 `storage.get(&table, key)` 可能：
     - 若存储层读未提交：读到未提交行 → uid 回填成功 → 事务 ROLLBACK → uid 指向不存在行
     - 若存储层读已提交：读不到行 → 跳过 → 事务 COMMIT 后 uid 为 NULL
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（异步回调与事务生命周期不一致）
- **影响**: `_pks_uid` 可能缺失（COMMIT 后未回填）或指向幽灵行（ROLLBACK 后残留）
- **建议**: 
  1. 将 `txn_id` 传入 `backfill_uids`，让 `update_with_txn` 在相同事务上下文中执行
  2. 或在显式事务的 COMMIT 路径中同步回填（牺牲性能但保证一致性）
  3. 或使用 `spawn_blocking` + `txn_id` + `storage.get_with_txn` 确保读已提交语义

### 🟡-4 `index_text_if_present` 静默吞错误

- **文件**: `insert.rs:133` + `insert.rs:277-303`
- **代码**:
  ```rust
  // insert.rs:133 — 调用点
  self.index_text_if_present(&req.table, *key, values);
  // 无 ? 运算符，返回值 ()

  // insert.rs:294 — 内部
  if let Ok(mut indexes) = self.text_indexes.write() {
      index.insert_doc(key as u64, text);
  }
  // write() 失败（ poisoned ）→ 仅跳过当前行，不返回错误
  ```
- **问题**: `index_text_if_present` 返回 `()`，所有内部错误（锁中毒、索引满等）被吞掉。对比 `index_vector_if_present` 返回 `PksResult<()>` 并用 `?` 传播错误。
- **AUDIT-SOP 归类**: Fire-and-forget（错误路径静默降级）
- **影响**: BM25 索引可能因锁中毒而部分缺失，文本搜索返回不完整结果，但客户端和日志均无感知
- **建议**: 统一接口为 `PksResult<()>`，调用点使用 `?`；或在函数内部增加 `tracing::warn!` 记录吞掉的错误

### 🟡-5 `execute_update` 更新后收集数据忽略 TTL 过期

- **文件**: `update.rs:172-185`
- **代码**:
  ```rust
  for key in &updated_keys {
      if let Some(new_row) = self.storage.get(&req.table, *key)? {
          // GSI 只在有辅助索引时才更新
          if needs_index_rebuild {
              self.gsi_update(&new_row);
          }
          updated.push(...);
      }
  }
  ```
- **问题**: 初始扫描阶段（lines 58-64）正确过滤了 TTL 过期行。但更新后 `storage.get` 重新取行时，未再次检查 TTL。若行在 scan 和 get 之间过期（极短窗口），过期行仍被加入响应。
- **AUDIT-SOP 归类**: Logic-right, boundary-wrong（TTL 检查仅在 scan 阶段执行一次）
- **影响**: 极低——TTL 过期行本应被跳过，但已被更新，语义上"已续期"亦可接受
- **建议**: 在 get 后增加 `if self.ttl_manager.is_expired(...) { continue; }`，或注释声明"TTL 在 scan 阶段一次性过滤"

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针；Arc clone 生命周期正确 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-2 | GSI 更新错误依赖辅助索引条件 |
| 3. Built-but-not-wired | ✅ 无 | 所有 DML 均接入 dispatch |
| 4. Fail-open | 🟡 🟡-4 | text index 错误静默忽略 |
| 5. Hash collision | ✅ 无 | 无直接哈希表使用 |
| 6. Fire-and-forget | 🟡 🟡-3/🟡-4 | backfill_uids 独立事务 / text index 吞错误 |
| 7. TOCTOU | 🟡 🟡-1 | upsert 自死锁（autocommit 路径） |
| 8. Resume/Checkpoint | ✅ 无 | 所有写操作落 WAL |
| 9. Comment deception | 🟡 🟡-1 | 注释声称"execute_insert 内部重入会自跳过"但 autocommit 不跳过 |
| 10. Injection surface | ✅ 无 | 数据为 JSON 结构，无 SQL 拼接 |
| 11. Dead code with bugs | ✅ 无 | 所有代码路径均存活 |
| 12. Resource/Cache lifecycle | 🟡 🟡-3 | spawn_blocking 生命周期独立于事务 |

## 结论

`insert.rs` + `update.rs` + `delete.rs` 的 DML 路径在 PK 去重、TOCTOU 修复、批量写入方面设计成熟。**最
