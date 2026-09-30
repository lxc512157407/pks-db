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
        // PK TOCTOU 修复：upsert 的 update 分支（read-existing → write）与 insert 分支
        // 都需表写锁保护。在入口取锁，覆盖两分支；insert 分支调 execute_insert_locked
        // 复用已持锁（不能调 execute_insert——自动提交下重入 acquire_write_lock 会自死锁）。
        let _upsert_write_guard = self.acquire_write_lock(&req.table, req.transaction_id())?;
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

        let mut updated = Vec::new();
        for row in existing {
            let key = row.key;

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
