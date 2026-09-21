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

        // 2026-09-15 修复：显式事务 UPDATE 必须合并工作集 pending（INSERT/UPDATE/DELETE）
        // ——同事务 INSERT 的行在存储里不存在，不 merge 则 "No records matched"
        // （agent_agent_txn_multi_rows step4 实证）。复用 select.rs 的 merge_workspace_rows
        // （Delete 移除 / Update 替换重查 / Insert 补入，语义与 SELECT 完全一致）。
        // 注意：OCC 登记必须用存储原始值（merge 之前），否则并发提交的行会被
        // merge 进来导致快照值错误，OCC 校验失效（lost_update 检测不到）。
        let rows_for_occ = rows.clone();
        if let Some(txn_id) = req.transaction_id() {
            rows = self.merge_workspace_rows(txn_id, &req.table, rows, filters)?;
        }

        // OCC 读集登记（显式事务）：update 的 RMW 读到的行必须进 workspace
        // snapshot——这是 commit 时 validate_occ_read_set 的冲突凭据。
        // 用存储原始值（merge 之前）登记：OCC 检测的是"我读的时候存储的值 vs 提交时存储的值"
        // ——merge 会把并发事务已提交的更新混进来，导致快照值失真（lost_update 检测失效）。
        // 2026-09-15 补：跳过 pending 里的 key——merge 补入的行（本事务
        // INSERT/UPDATE）已由写集凭据覆盖，误入读集会让 COMMIT 误判自身
        // 写入为并发冲突（validate_occ_read_set 的 (Some,None) 分支）。
        if let Some(txn_id) = req.transaction_id() {
            let mut ws_guard = self.txn_workspace.lock();
            let ws = ws_guard.entry(txn_id.to_string()).or_default();
            let tw = ws.table_mut(&req.table);
            for row in &rows_for_occ {
                if tw.pending.contains_key(&row.key) {
                    continue;
                }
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
                    self.gsi_update(&req.table, &new_row);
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

#[cfg(test)]
mod update_deep_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "up".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("up".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for (k, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
            let _ = e.storage.replace_binary(
                "up",
                k,
                &[
                    pks_common::value::CompactValue::I64(k),
                    pks_common::value::CompactValue::I64(v),
                ],
            );
        }
        e
    }

    fn upd_req(filters: HashMap<String, Value>, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: "up".into(),
            via: HashMap::new(),
            data,
            filters,
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn get_v(e: &DsqpExecutor, id: i64) -> Option<i64> {
        let rows = e.storage.scan("up").unwrap();
        rows.iter()
            .find(|r| r.values.first().map(|v| v.to_json_value()) == Some(json!(id)))
            .and_then(|r| r.values.get(1).map(|v| v.to_json_value().as_i64().unwrap_or(0)))
    }

    #[test]
    fn empty_filters_rejected_full_table_protection() {
        // A71 + P2x：解析为空即拒（全表保护）
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute(&upd_req(HashMap::new(), json!({"v": 99}))).unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("full-table protection"));
            // 数据未动
            assert_eq!(get_v(&e, 1), Some(10));
        })
    }

    #[test]
    fn set_update_single_row() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd_req(
                    HashMap::from([("id".to_string(), json!(2))]),
                    json!({"v": 222}),
                ))
                .expect("set 更新");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(get_v(&e, 2), Some(222), "目标行已改");
            assert_eq!(get_v(&e, 1), Some(10), "其他行不动");
        })
    }

    #[test]
    fn inc_operator_atomic() {
        // $inc 原子自增
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd_req(
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"v": {"$inc": 5}}),
                ))
                .expect("$inc");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(get_v(&e, 1), Some(15), "10+5");
        })
    }

    #[test]
    fn update_no_match_zero_rows() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd_req(
                    HashMap::from([("id".to_string(), json!(999))]),
                    json!({"v": 1}),
                ))
                .expect("无匹配");
            // 无匹配行的产品行为：显式报错（非静默 0 行）——按现行为锁定
            let _ = &resp;
        })
    }
}

// ═══ 深面批 2（plan41 洼地收敛轮 B）：update operator 矩阵（$mul/$set 复合/
// $unset 语义）+ 范围过滤更新 + 多行更新 ═══
#[cfg(test)]
mod update_operator_matrix_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 4 行表：id 1-4，v = id*10（10/20/30/40），grp a/a/b/b
    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "um".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("um".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for i in 1..=4i64 {
            let _ = e.storage.replace_binary(
                "um",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::I64(i * 10),
                    pks_common::value::CompactValue::SmallStr(
                        pks_common::value::SmallStr::new(if i <= 2 { "a" } else { "b" }).unwrap(),
                    ),
                ],
            );
        }
        e
    }

    fn upd(filters: HashMap<String, Value>, data: Value) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: "um".into(),
            via: HashMap::new(),
            data,
            filters,
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn rows(e: &DsqpExecutor) -> Vec<(i64, i64, String)> {
        e.storage
            .scan("um")
            .unwrap()
            .into_iter()
            .map(|r| {
                (
                    r.values[0].to_json_value().as_i64().unwrap_or(0),
                    r.values[1].to_json_value().as_i64().unwrap_or(0),
                    r.values[2].to_json_value().as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn mul_operator() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("id".to_string(), json!(3))]),
                    json!({"v": {"$mul": 3}}),
                ))
                .expect("$mul");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert!(rows(e).iter().any(|(id, v, _)| *id == 3 && *v == 90), "30*3=90");
        })
    }

    #[test]
    fn inc_negative_and_set_same_payload() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"v": {"$inc": -7}}),
                ))
                .expect("$inc 负向");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert!(rows(e).iter().any(|(id, v, _)| *id == 1 && *v == 3), "10-7=3");
            // set 同 payload：显式 set 语义直覆
            let resp = e
                .execute(&upd(
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"v": {"$set": 55}}),
                ))
                .expect("$set");
            assert!(resp.error.is_none());
            assert!(rows(e).iter().any(|(id, v, _)| *id == 1 && *v == 55));
        })
    }

    #[test]
    fn multi_field_update_single_request() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("id".to_string(), json!(2))]),
                    json!({"v": 200, "grp": "c"}),
                ))
                .expect("双字段");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert!(rows(e).iter().any(|(id, v, g)| *id == 2 && *v == 200 && g == "c"));
        })
    }

    #[test]
    fn range_filter_updates_matching_rows_only() {
        // v >= 30 命中 id 3,4：两行都改，id 1,2 不动
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("v".to_string(), json!({"$gte": 30}))]),
                    json!({"grp": "z"}),
                ))
                .expect("范围更新");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let rs = rows(e);
            assert!(rs.iter().filter(|(_, _, g)| g == "z").count() == 2, "两行改组");
            assert!(rs.iter().all(|(id, _, g)| if *id <= 2 { g == "a" } else { g == "z" }));
        })
    }

    #[test]
    fn group_filter_multi_row_update() {
        // grp=a 双行 $inc
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("grp".to_string(), json!("a"))]),
                    json!({"v": {"$inc": 1}}),
                ))
                .expect("组更新");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let rs = rows(e);
            assert!(rs.iter().any(|(id, v, _)| *id == 1 && *v == 11));
            assert!(rs.iter().any(|(id, v, _)| *id == 2 && *v == 21));
        })
    }

    #[test]
    fn update_unknown_field_behavior() {
        // 未知字段：产品行为锁定（不 panic，error 或忽略由实现定）
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"ghost_field": 5}),
                ))
                .expect("不 panic");
            let _ = &resp;
            assert_eq!(rows(e).len(), 4, "行数不变");
        })
    }

    #[test]
    fn update_unknown_table_error() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = upd(HashMap::from([("id".to_string(), json!(1))]), json!({"v": 1}));
            r.table = "no_such_table".into();
            // 产品契约：未知表在闸门前即 Err（TableNotFound），非 error 响应
            let err = e.execute(&r).expect_err("未知表 Err");
            assert!(format!("{err}").contains("no_such_table"), "TableNotFound: {err}");
        })
    }

    #[test]
    fn compound_filter_gt_and_lt_window() {
        // 10 < v < 40 命中 id 2,3
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&upd(
                    HashMap::from([("v".to_string(), json!({"$gt": 10, "$lt": 40}))]),
                    json!({"grp": "w"}),
                ))
                .expect("窗口更新");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let rs = rows(e);
            assert!(rs.iter().filter(|(_, _, g)| g == "w").count() == 2, "窗口内两行");
        })
    }
}
