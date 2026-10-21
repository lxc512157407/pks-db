//! UPSERT 语义（自 insert.rs 1:1 下沉）：execute_upsert / 更新分支。

/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use pks_common::protocol_types::request::UpsertClause;
#[cfg(feature = "fulltext")]
use crate::storage::bm25::TextPostingIndex;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {

    /// 执行 Upsert 操作（主键点查短路优化）
    pub fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // BATCH-112（plan66 S3 矩阵实证）：BulkUpsert 数组载荷逐元素 upsert。
        // 此前 data_map() 对数组只取**首元素**——W8 声明"批量 upsert 与 Insert
        // 批同语义"，实际第 2..N 个元素被静默丢弃（无错误、无响应行，🔴 静默
        // 漏写）。逐元素递归复用单行路径（各元素独立取键/取锁/判分支）。
        if let Value::Array(items) = &req.data
            && !items.is_empty()
        {
            let mut merged: Vec<HashMap<String, Value>> = Vec::new();
            for item in items {
                let mut sub = req.clone();
                sub.data = item.clone();
                let resp = self.execute_upsert(&sub)?;
                merged.extend(resp.data);
            }
            let total = merged.len() as u64;
            return Ok(DsqpResponse {
                status: "success".into(),
                data: merged,
                total: Some(total),
                operation: "upsert".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            });
        }

        // PK TOCTOU 修复：upsert 的 update 分支（read-existing → write）与 insert 分支
        // 都需表写锁保护。在入口取锁，覆盖两分支；insert 分支调 execute_insert_locked
        // 复用已持锁（不能调 execute_insert——自动提交下重入 acquire_write_lock 会自死锁）。
        //
        // filters 提取与写集预扫描上移到取锁前（纯读不依赖锁；plan53 §2.2 快车道
        // 需要取锁时携带写集 key 集）。
        let mut filters = self.extract_table_filters(&req.filters, &req.table)?;

        // DSQP spec §2.1 upsert wire 形态：存在性键在 data（主键），不带 filters。
        // 此前 filters 空 → 直接走插入分支 → 主键冲突报错，spec 形态整体断链。
        // 现从 EntityDef 主键 + data 回填点查条件；data 也无主键值时保持原行为
        // （视为新插入）。
        if filters.is_empty()
            && let Some(entity) = self.get_entity(&req.table)
            && let Some(pk) = entity.primary_key()
            && let Some(pk_val) = req.data_map().get(&pk.name)
        {
            filters.insert(pk.name.clone(), pk_val.clone());
        }

        // plan53 §2.2 快车道（2026-10-08）：显式事务先取写集 key 集作准入集合——
        // data 主键值（insert 分支实际写入键）∪ WHERE 命中行 key（update 分支
        // 写集，filters 含上方回填的点查）。data 主键不可提取（缺值/String PK →
        // insert 分支键由 AUTO_ID 分配，不可预知）→ 整语句退回空切片=保守排队
        // （部分覆盖比不覆盖危险：交集仲裁会漏检未声明 key）。自动提交语句级
        // 天然串行（锁层 autocommit 不入快车道）。预扫描不持锁；分支判定与实际
        // 写入的偏差由提交时 OCC 校验兜底（validate_occ_read_set）。
        let write_keys: Vec<i64> = if req.transaction_id().is_some() {
            let data_pk: Option<i64> = self
                .get_entity(&req.table)
                .and_then(|e| e.primary_key().map(|f| f.name.clone()))
                .and_then(|pk| req.data_map().get(&pk).and_then(|v| v.as_i64()));
            match data_pk {
                Some(pk_val) => {
                    let mut keys = vec![pk_val];
                    if !filters.is_empty() {
                        match self.try_pk_lookup(&req.table, &filters)? {
                            Some(arc_row) => keys.push(arc_row.key),
                            None => {
                                let rows = self.storage.scan_filtered(&req.table, &filters)?;
                                keys.extend(rows.iter().map(|r| r.key));
                            }
                        }
                        keys.sort_unstable();
                        keys.dedup();
                    }
                    keys
                }
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        let _upsert_write_guard =
            self.acquire_write_lock_keys(&req.table, req.transaction_id(), &write_keys)?;

        // 主键点查短路：避免 scan_filtered 全表扫描
        let existing = if filters.is_empty() {
            vec![]
        } else {
            match self.try_pk_lookup(&req.table, &filters)? {
                Some(arc_row) => {
                    // 点查命中，Arc -> Row（upsert 后续逻辑需要 Vec<Row>）
                    vec![(*arc_row).clone()]
                }
                _ => self.storage.scan_filtered(&req.table, &filters)?,
            }
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert_locked(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            // M1: 更新分支提取为独立方法；冲突动作来自 req.upsert（缺省 = 整行覆盖）。
            let clause = req.upsert.clone().unwrap_or_default();
            self.execute_upsert_update(req, &existing, &clause)?
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// M1: Upsert 更新分支（从 execute_upsert 提取）
    ///
    /// `clause` 决定冲突时的写入语义：
    /// - `Replace`（默认）：整行覆盖（同 REPLACE INTO）。
    /// - `DoNothing`：跳过写入，原样返回已存在行（action = "unchanged"）。
    /// - `Update(map)`：仅按 `map` 指定列合并写入（ON CONFLICT DO UPDATE /
    ///   ON DUPLICATE KEY UPDATE）。
    fn execute_upsert_update(
        &self,
        req: &DsqpRequest,
        existing: &[crate::storage::pks_backend::Row],
        clause: &UpsertClause,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        // A72: 更新所有匹配行（原来只更新第一条）
        let data_map = req.data_map();
        let txn_id = req.transaction_id();
        let has_operators = data_map
            .values()
            .any(|v| crate::protocol::parse_update_operation(v).is_some());

        // 约束强制（写入前 fail-closed，与 update_main 同口径）：UNIQUE（合并行、
        // 排除自身 key）、CHECK（合并后完整行）、外键（子表侧批量）、父表侧
        // ON UPDATE 参照动作。合并行 = 写入值 + 既有行缺失列（与下方 rebuild 的
        // 合并口径一致）。DoNothing 不写入，天然豁免。此前更新分支完全绕过约束
        // ——upsert 是绕过 CHECK/FK/UNIQUE 的旁路写入（2026-10-01 补齐）。
        if !matches!(clause, UpsertClause::DoNothing) {
            let unique_indexes: Vec<crate::entity::IndexMeta> = self
                .get_entity(&req.table)
                .map(|e| e.indexes.values().filter(|idx| idx.unique).cloned().collect())
                .unwrap_or_default();
            let has_checks = self
                .get_entity(&req.table)
                .map(|e| !e.checks.is_empty())
                .unwrap_or(false);
            let has_fks = self
                .get_entity(&req.table)
                .map(|e| !e.foreign_keys.is_empty())
                .unwrap_or(false);
            // G-12：ENUM 值域校验与 CHECK 同住 enforce_row_constraints——
            // 外层门控放行 ENUM-only 表，否则 ON CONFLICT DO UPDATE 绕过值域校验。
            let has_enum = self.get_entity(&req.table).map(|e| {
                e.fields
                    .iter()
                    .any(|f| matches!(&f.field_type, crate::entity::FieldType::Enum { .. }))
            })
            .unwrap_or(false);
            let referenced = self.is_referenced_by_any(&req.table);
            if !unique_indexes.is_empty() || has_checks || has_fks || referenced || has_enum {
                let write_map: &HashMap<String, Value> = match clause {
                    UpsertClause::Update(map) => map,
                    _ => &data_map,
                };
                let mut merged_rows =
                    Vec::with_capacity(existing.len());
                let mut changed_rows =
                    Vec::with_capacity(existing.len());
                for row in existing {
                    let mut merged = write_map.clone();
                    for (k, v) in row.iter() {
                        merged
                            .entry(k.to_string())
                            .or_insert_with(|| v.to_json_value());
                    }
                    for idx in &unique_indexes {
                        if self.enforce_unique_index(&req.table, idx, &merged, Some(row.key))? {
                            return Err(PksError::DuplicateKey(format!(
                                "UNIQUE constraint failed on index '{}' for table '{}' (upsert would duplicate)",
                                idx.name, req.table
                            )));
                        }
                    }
                    // CHECK 约束 + ENUM 值域强制（合并后完整行）
                    if has_checks || has_enum {
                        self.enforce_row_constraints(&req.table, &merged)?;
                    }
                    if referenced {
                        changed_rows
                            .push((crate::referential::row_to_value_map(row), merged.clone()));
                    }
                    merged_rows.push(merged);
                }
                if has_fks {
                    self.enforce_foreign_keys(&req.table, &merged_rows)?;
                }
                if referenced {
                    self.enforce_referential_actions_on_update(&req.table, &changed_rows, txn_id)?;
                }
            }
        }

        let mut updated = Vec::new();
        for row in existing {
            let key = row.key;

            // 并发边界定性（plan53 §2.2，2026-10-08）：本分支经
            // update_with_txn/update_atomic_with_txn **直写存储**（不经 OCC
            // 工作集缓冲），并发安全由表锁保证——入口 acquire_write_lock_keys
            // 的写集含命中行 key（快车道仲裁）+ 同 key 写写互斥（传统通道），
            // 后续语句新 key 经 extend_write_keys 累积仲裁。直写本身对存储侧
            // fail-closed 守卫（反序列化拒写不配对行）与 txn_journal undo
            // 透明。显式事务下该写经 _with_txn(txn_id) 记 undo，崩溃恢复
            // 语义与 update 主链一致。
            match clause {
                UpsertClause::DoNothing => {
                    // 冲突时跳过写入：返回已存在行原样
                    if let Some(existing_row) = self.storage.get(&req.table, key)? {
                        let mut row_data: HashMap<String, Value> = (*existing_row)
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_json_value()))
                            .collect();
                        row_data.insert("upsert_action".into(), json!("unchanged"));
                        updated.push(row_data);
                    }
                    continue;
                }
                UpsertClause::Replace => {
                    self.gsi_remove(key);
                    if has_operators {
                        self.storage
                            .update_atomic_with_txn(&req.table, key, &data_map, txn_id)?;
                    } else {
                        self.storage
                            .update_with_txn(&req.table, key, data_map.clone(), txn_id)?;
                    }
                }
                UpsertClause::Update(map) => {
                    self.gsi_remove(key);
                    self.storage
                        .update_atomic_with_txn(&req.table, key, map, txn_id)?;
                }
            }

            // 索引同步：清理旧索引，重建新索引（含 auto-embed）
            let write_map: &HashMap<String, Value> = match clause {
                UpsertClause::Update(map) => map,
                _ => &data_map,
            };
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
            self.remove_vector_index(&req.table, key);
            self.remove_text_index(&req.table, key);
            let mut row_data = write_map.clone();
            if let Some(existing_row) = self.storage.get(&req.table, key)? {
                for (k, v) in existing_row.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
            self.rebuild_indexes(&req.table, key, &mut row_data)?;

            if let Some(new_row) = self.storage.get(&req.table, key)? {
                self.gsi_update(&req.table, &new_row);
                // G4 配套：标记已初始化（同 insert/update 收尾）
                self.gsi_mark_initialized(&req.table);
                let mut row_data: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                // SQL 二级索引增量记账（Phase 2）：upsert 更新分支 = Update 账
                // （旧行 row 持有、新行 new_row 落盘后读取，摘旧加新精确）。
                // 仅自动提交（显式事务 txn_id 走 dispatch 兜底 mark_dirty）。
                if txn_id.is_none()
                    && let Some(entity) = self.get_entity(&req.table)
                {
                    let old_map: HashMap<String, Value> = row
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect();
                    let new_map: HashMap<String, Value> = (*new_row)
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_json_value()))
                        .collect();
                    self.sql_indexes
                        .record_write(&req.table, &entity, key, Some(&old_map), Some(&new_map));
                }
                row_data.insert("upsert_action".into(), json!("updated"));
                updated.push(row_data);
            }
        }

        tracing::info!(
            matched = existing.len(),
            updated = updated.len(),
            "Upsert updated all matching rows"
        );
        Ok(updated)
    }

    /// 自动索引文本数据（兼容原始字段名：$text, content, text, body, description, title）
    pub(crate) fn index_text_if_present(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, Value>,
    ) {
        #[cfg(not(feature = "fulltext"))]
        {
            let _ = (table, key, values);
        }
        #[cfg(feature = "fulltext")]
        {
            // 复用 utils::TEXT_INDEX_FIELDS 单一事实来源——重启重建索引
            // （rebuild_text_indexes_on_recover）走同一清单，避免字段优先级漂移。
            let text_val = crate::utils::TEXT_INDEX_FIELDS
                .iter()
                .find_map(|f| values.get(*f));
            if let Some(text_val) = text_val
                && let Some(text) = text_val.as_str()
                && !text.is_empty()
                && let Ok(mut indexes) = self.text_indexes.write()
            {
                let index = indexes
                    .entry(table.to_string())
                    .or_insert_with(TextPostingIndex::new);
                index.insert_doc(key as u64, text);
            }
        }
    }
}
