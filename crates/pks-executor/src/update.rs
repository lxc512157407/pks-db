//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::Row;
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行更新操作
    ///
    /// # 参数
    /// - `req`: 包含 filters（查找条件）和 data（更新内容）
    ///
    /// # 返回
    /// - 更新成功的记录列表（更新后的数据）
    pub fn execute_update(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 提取过滤条件
        let filters = self.extract_table_filters(&req.filters, &req.table)?;

        // A71: 全表保护 — 空 filters 时拒绝执行（防止误更新全表）。
        // P2x 修复（守卫绕过）：原判据 `filters.is_empty() && req.filters.is_empty()`
        // ——req.filters 非空但 extract_table_filters 对本表解析为空时（filters 键
        // 指向其他表/畸形形态）跳过守卫，后续 scan_matching_rows 空 filters 走
        // 全表扫描 → 全表改写。对齐 delete.rs：解析为空即拒绝；意图闸门放行的
        // 空 filters 确认重放（客户端本就未提供 filters，闸门已验持戳）例外放行。
        if filters.is_empty() && !crate::intent_gate::intent_gate_passed() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "update".into(),
                table: req.table.clone(),
                error: Some(
                    "Update with empty filters is not allowed (full-table protection)".into(),
                ),
                error_code: None,
                ..Default::default()
            });
        }

        // 脏读修复（Phase 3 表级 2PL）：取表写锁，覆盖 read-matching-rows → write
        // 的完整 RMW。与 SELECT 读锁互斥，消除并发 UPDATE 与 SELECT 间的脏读。
        // 显式事务下持久持有到 COMMIT/ROLLBACK；自动提交下语句级释放。
        let _update_write_guard = self.acquire_write_lock(&req.table, req.transaction_id())?;

        // 2. 查找匹配的记录（含 TTL 过滤）
        let rows = self.scan_matching_rows(req, &filters)?;

        // 4. 执行更新
        let data_map = req.data_map();
        let txn_id = req.transaction_id();

        // Bug修复：获取主键字段名，用于检测 update 是否试图修改主键。
        // update 修改主键会导致索引（bitcask key）与字段（id 值）不一致：
        // 旧 key 仍指向行，但行的 id 字段已变，造成同一行被两个 id 访问。
        let pk_name = self
            .get_entity(&req.table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));

        // 检查是否包含原子操作符（如 $inc, $set）
        let has_operators = data_map
            .values()
            .any(|v| crate::protocol::parse_update_operation(v).is_some());

        // ── 阶段1：存储层批量更新（无全局索引锁）──
        // 检查表是否有辅助索引（向量/文本/embed），无则跳过 index_rebuild_lock。
        // H2 修复：data 自身携带 $vector/$text 字段时也必须重建——冷表
        // UPDATE SET $vector=... 时注册表必空（store 只能由 rebuild 内的
        // index_vector_if_present 创建），只看注册表会跳过重建 → 向量静默丢
        // （与 insert 路径 G6、COMMIT 路径 H1 同一鸡生蛋模式）。
        let data_has_index_fields = data_map
            .keys()
            .any(|k| k.starts_with("$vector") || k == "$text");
        let needs_index_rebuild =
            self.table_has_secondary_indexes(&req.table) || data_has_index_fields;

        // 主键修改检查
        if let Some(resp) = Self::pk_modification_error(req, &pk_name, &data_map, &rows) {
            return Ok(resp);
        }

        // 提取所有 key
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

        // OCC 工作集：显式事务缓冲到工作集（不写存储），自动提交直接写。
        self.persist_update_batch(req, &keys, &data_map, txn_id, has_operators)?;

        // 索引更新：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）
        self.rebuild_update_indexes(req, &keys, &data_map, txn_id, needs_index_rebuild)?;

        // ── 收集更新后的数据（无锁）──
        // 自动提交：从存储读更新后的行。显式事务：从匹配行 + data_map 构造（行在缓冲里，存储读不到）。
        let updated =
            self.collect_updated_rows(req, &keys, &rows, &data_map, txn_id, needs_index_rebuild)?;

        // 6. 构建响应
        let total = updated.len() as u64;
        // 🟠-17.13 修复：保存**所有**匹配行的旧值/新值用于审计（等保 Old/New Value）。
        // 原实现只取 rows.first()/updated.first()——多行 UPDATE 只记第一行，
        // 其余行的值变更对审计不可见。现改为收集全部行到 JSON 数组。
        let old_values = Self::build_old_values(&rows);
        let new_values = Self::build_new_values(&updated);

        // Bug修复：当没有记录被更新时返回错误
        if updated.is_empty() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "update".into(),
                table: req.table.clone(),
                error: Some("No records matched the update criteria".into()),
                error_code: Some(crate::protocol::DsqpErrorCode::NotFound),
                ..Default::default()
            });
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data: updated,
            total: Some(total),
            operation: "update".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            old_values,
            new_values,
            ..Default::default()
        })
    }

    /// 查找匹配的记录并过滤掉 TTL 已过期数据。
    fn scan_matching_rows(
        &self,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        // 2. 查找匹配的记录
        let mut rows = if filters.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            // 主键点查短路：避免 scan_filtered 全表扫描（与 select/insert 对齐）
            match self.try_pk_lookup(&req.table, filters)? {
                Some(arc_row) => vec![(*arc_row).clone()],
                None => self.storage.scan_filtered(&req.table, filters)?,
            }
        };

        // OCC 读集登记（显式事务）：update 的 RMW 读到的行必须进 workspace
        // snapshot——这是 commit 时 validate_occ_read_set 的冲突凭据。
        // 此前 update 直读存储不经 workspace（select 才走 merge_workspace_rows），
        // 后提交事务基于过期快照的 RMW 不被拒 → 写偏序退化为丢失更新
        // （isolation_matrix_v2_tests::write_skew 实证：终态 SUM 破坏约束）。
        // 首读入快照（不覆盖已有——快照固定首读值，重复 update 不刷新凭据）。
        if let Some(txn_id) = req.transaction_id() {
            let mut ws_guard = self.txn_workspace.lock();
            let ws = ws_guard.entry(txn_id.to_string()).or_default();
            let tw = ws.table_mut(&req.table);
            for row in &rows {
                tw.snapshot.entry(row.key).or_insert_with(|| Some(row.clone()));
            }
        }

        // 3. TTL 过滤：跳过已过期数据
        rows.retain(|row| {
            !self.ttl_manager.has_ttl(&req.table, row.key)
                || !self.ttl_manager.is_expired(&req.table, row.key)
        });
        Ok(rows)
    }

    /// 主键修改检查：若 update 试图改主键值，返回 Some(错误响应)。
    fn pk_modification_error(
        req: &DsqpRequest,
        pk_name: &Option<String>,
        data_map: &HashMap<String, Value>,
        rows: &[Row],
    ) -> Option<DsqpResponse> {
        let pk = pk_name.as_ref()?;
        let new_pk = data_map.get(pk)?.as_i64()?;
        for row in rows {
            if new_pk != row.key {
                return Some(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "update".into(),
                    table: req.table.clone(),
                    error: Some(format!(
                        "updating primary key {} ({}→{}) is not allowed; use delete+insert",
                        pk, row.key, new_pk
                    )),
                    error_code: None,
                    ..Default::default()
                });
            }
        }
        None
    }

    /// 写入存储：显式事务缓冲到工作集（COMMIT 时刷盘），自动提交委托 [`write_update_to_storage`]。
    fn persist_update_batch(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        has_operators: bool,
    ) -> PksResult<()> {
        if let Some(txn_id) = txn_id {
            // 显式事务：缓冲 Update 到工作集
            // 🟡-17.24 修复：显式事务也需区分 put_mode（replace）vs patch 语义
            let put_mode = req.is_put_mode();
            for &key in keys {
                self.buffer_update(txn_id, &req.table, key, data_map.clone(), put_mode);
            }
            return Ok(());
        }
        // 自动提交：直接写存储（现有行为）
        self.write_update_to_storage(req, keys, data_map, has_operators)
    }

    /// 自动提交路径写存储：PUT（replace）vs 原子操作符 vs 普通批量 update。
    fn write_update_to_storage(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        has_operators: bool,
    ) -> PksResult<()> {
        if req.is_put_mode() {
            let replace_rows: Vec<(i64, HashMap<String, Value>)> =
                keys.iter().map(|k| (*k, data_map.clone())).collect();
            self.storage
                .replace_many_with_txn(&req.table, &replace_rows, None)?;
        } else if has_operators {
            for &key in keys {
                self.storage
                    .update_atomic_with_txn(&req.table, key, data_map, None)?;
            }
        } else {
            self.storage
                .update_many_with_txn(&req.table, keys, data_map, None)?;
        }
        Ok(())
    }

    /// 索引重建：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）。
    fn rebuild_update_indexes(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        needs_index_rebuild: bool,
    ) -> PksResult<()> {
        if txn_id.is_some() || !needs_index_rebuild {
            return Ok(());
        }
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        for key in keys {
            self.remove_vector_index(&req.table, *key);
            self.remove_text_index(&req.table, *key);
            let mut row_data = self.merge_patch_row(req, *key, data_map)?;
            self.rebuild_indexes(&req.table, *key, &mut row_data)?;
        }
        Ok(())
    }

    /// 构造重建索引用的行数据：PATCH 模式合并现有值（保留未更新的字段），PUT 模式用 data_map。
    fn merge_patch_row(
        &self,
        req: &DsqpRequest,
        key: i64,
        data_map: &HashMap<String, Value>,
    ) -> PksResult<HashMap<String, Value>> {
        let mut row_data = data_map.clone();
        if !req.is_put_mode() {
            // PATCH 模式：合并现有值（保留未更新的字段）
            if let Some(existing) = self.storage.get(&req.table, key)? {
                for (k, v) in existing.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
        }
        Ok(row_data)
    }

    /// 收集更新后的数据：显式事务从旧行+data_map 构造，自动提交从存储读。
    fn collect_updated_rows(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        rows: &[Row],
        data_map: &HashMap<String, Value>,
        txn_id: Option<&str>,
        needs_index_rebuild: bool,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        if txn_id.is_some() {
            // 显式事务：行在缓冲里，从匹配的旧行 + data_map 构造响应
            Ok(Self::collect_explicit_txn_updated(keys, rows, data_map))
        } else {
            self.collect_autocommit_updated(req, keys, needs_index_rebuild)
        }
    }

    /// 显式事务：从匹配的旧行叠加 data_map 构造更新后行。
    fn collect_explicit_txn_updated(
        keys: &[i64],
        rows: &[Row],
        data_map: &HashMap<String, Value>,
    ) -> Vec<HashMap<String, Value>> {
        let mut updated = Vec::new();
        for key in keys {
            let row_data: HashMap<String, Value> =
                if let Some(old_row) = rows.iter().find(|r| r.key == *key) {
                    let mut data: HashMap<String, Value> = old_row
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect();
                    for (k, v) in data_map {
                        data.insert(k.clone(), v.clone());
                    }
                    data
                } else {
                    data_map.clone()
                };
            updated.push(row_data);
        }
        updated
    }

    /// 自动提交：从存储读更新后的行（必要时同步 GSI）。
    fn collect_autocommit_updated(
        &self,
        req: &DsqpRequest,
        keys: &[i64],
        needs_index_rebuild: bool,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        let mut updated = Vec::new();
        for key in keys {
            if let Some(new_row) = self.storage.get(&req.table, *key)? {
                if needs_index_rebuild {
                    // G1 修复：先清该 key 的旧 GSI 条目再重建。原实现只
                    // gsi_update 无 gsi_remove——Update 未变字段（如 status
                    // 保持原值）时 EqualityIndex 重复压入同 (field,value,ptr)，
                    // probe_gsi 返回两份 → SELECT 重复行。对齐 upsert 更新
                    // 分支（insert.rs）remove→update 的既有正确先例。
                    self.gsi_remove(*key);
                    self.gsi_update(&new_row);
                    // G4 配套：标记已初始化（同 insert 收尾）
                    self.gsi_mark_initialized(&req.table);
                }
                updated.push(
                    (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect(),
                );
            }
        }
        Ok(updated)
    }

    /// 构建审计旧值 JSON 数组（空集返回 None）。
    fn build_old_values(rows: &[Row]) -> Option<Value> {
        if rows.is_empty() {
            return None;
        }
        let all_old: Vec<Value> = rows
            .iter()
            .map(|row| {
                let mut map = HashMap::new();
                for (name, val) in row.field_names.iter().zip(row.values.iter()) {
                    map.insert(name.clone(), val.to_json_value());
                }
                serde_json::to_value(map).unwrap_or(Value::Null)
            })
            .collect();
        serde_json::to_value(all_old).ok()
    }

    /// 构建审计新值 JSON 数组（空集返回 None）。
    fn build_new_values(updated: &[HashMap<String, Value>]) -> Option<Value> {
        if updated.is_empty() {
            return None;
        }
        let all_new: Vec<Value> = updated
            .iter()
            .map(|row| serde_json::to_value(row).unwrap_or(Value::Null))
            .collect();
        serde_json::to_value(all_new).ok()
    }
}
