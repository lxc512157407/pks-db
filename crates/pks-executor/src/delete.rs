/// 删除模块 - 负责处理 Delete 操作
///
/// 职责：
/// 1. 根据过滤条件查找目标记录
/// 2. 执行删除操作
/// 3. 处理 TTL 过期数据
///
/// 安全机制：
/// - 空过滤条件拒绝删除全表（防止误操作）
/// - TTL 过期数据自动跳过
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::Row;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行删除操作
    ///
    /// # 参数
    /// - `req`: 包含 filters（查找条件）
    ///
    /// # 返回
    /// - 删除的记录数量
    ///
    /// # 安全机制
    /// - 如果提供了 filters 但解析不出条件，拒绝删除（防止误删全表）
    pub fn execute_delete(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 提取过滤条件
        let filters = self.extract_table_filters(&req.filters, &req.table)?;

        // 2. 安全检查：防止误删全表（EXEC-001 修复）
        // 空过滤条件拒绝删除全表——不带 filters 的 Delete 会清空整张表，
        // 属高危操作。v1.6（plan37 行为变更 #3）：意图闸门确认重放
        // （meta.why + confirm_token 消费成功）后的空 filters Delete 放行——
        // 规范把「无过滤删除」从一刀切禁止改为「意图声明 + 影响确认 + 审计」治理。
        // 例外（B1 归属章语义）：行级过滤注入的 `_pks_owner` 条件不算"客户端
        // 未提供 filters"——普通用户 `DELETE FROM t` 在 owner 档下等价于
        // `DELETE WHERE _pks_owner = 自己`，只删自己的行，正是安全语义而非误删。
        if req.filters.is_empty()
            && !filters.contains_key(crate::auth::OWNER_FIELD)
            && !crate::intent_gate::intent_gate_passed()
        {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some(
                    "delete without filters is not allowed: \
                     provide filters to target specific rows"
                        .into(),
                ),
                error_code: None,
                ..Default::default()
            });
        }

        // 提供了 filters 但解析不出条件，同样拒绝删除（防止误删全表）。
        // 例外（v1.6 行为变更 #3）：意图闸门放行的空 filters Delete（确认重放
        // 持戳）——客户端本就未提供 filters（req.filters 为空），解析结果为空
        // 是预期形态而非"提供了却解析不出"，放行走全表删除（闸门已确认）。
        if filters.is_empty() && !crate::intent_gate::intent_gate_passed() {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "delete".into(),
                table: req.table.clone(),
                error: Some("filters provided but no matching conditions parsed".into()),
                error_code: None,
                ..Default::default()
            });
        }

        // 脏读修复（Phase 3 表级 2PL）：取表写锁，覆盖 read-matching-rows → delete
        // 的完整流程。与 SELECT 读锁互斥，消除并发 DELETE 与 SELECT 间的脏读。
        //
        // plan53 §2.2 快车道（2026-10-08）：显式事务先取 WHERE 命中 key 集作
        // 准入集合——同表不同 key 的 DELETE 不再整表排队。预扫描不持锁（读侧
        // 本不阻塞）；自动提交语句级天然串行（锁层 autocommit 不入快车道），
        // 无需预扫描。key 集判定与实际写入的偏差（预扫描后并发提交引入新命中
        // 行）由提交时 OCC 校验兜底（validate_occ_read_set）。
        let write_keys: Vec<i64> = if req.transaction_id().is_some() {
            self.scan_delete_matching_rows(req, &filters)?
                .iter()
                .map(|r| r.key)
                .collect()
        } else {
            Vec::new()
        };
        let _delete_write_guard =
            self.acquire_write_lock_keys(&req.table, req.transaction_id(), &write_keys)?;

        // 3. 查找匹配的记录（持锁后权威扫描；与预扫描同一 helper 保证命中集口径一致）。
        // 预扫描在 TTL 过滤前（超声明过期 key 属保守），权威扫描按下方 TTL 过滤照旧。
        let rows = self.scan_delete_matching_rows(req, &filters)?;

        // plan53 §2.2 读集登记（2026-10-08 补）：DELETE 的写集行必须进 OCC
        // 快照（first-committer-wins 凭据）——此前 delete 不登记读集，
        // validate 看不到被删行，"读行→决定删→并发改同一行→本方提交覆盖"
        // 的丢失更新漏检。登记口径与 update 的 rows_for_occ 同款：存储原值、
        // 跳过本事务 pending 键（已由写集凭据覆盖）。
        if let Some(txn_id) = req.transaction_id() {
            let mut ws_guard = self.txn_workspace.lock();
            let ws = ws_guard.entry(txn_id.to_string()).or_default();
            let tw = ws.table_mut(&req.table);
            for row in &rows {
                if tw.pending.contains_key(&row.key) {
                    continue;
                }
                let k = row.key;
                tw.snapshot
                    .entry(k)
                    .or_insert_with(|| Some(std::sync::Arc::new(row.clone())));
            }
        }

        // 4. TTL 过滤：跳过已过期数据
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !self.ttl_manager.has_ttl(&req.table, row.key)
                    || !self.ttl_manager.is_expired(&req.table, row.key)
            })
            .collect();

        // 4.5 父表侧外键参照动作强制（ON DELETE RESTRICT/CASCADE/SET NULL/...）：
        // 在主路径删除之前执行——Restrict/NoAction 违例拒绝整个 DELETE；
        // Cascade/SetNull/SetDefault 的子行修正在此先行落账。无任何子表引用
        // 本表时零扫描跳过。
        let txn_id = req.transaction_id();
        if self.is_referenced_by_any(&req.table) {
            self.enforce_referential_actions_on_delete(&req.table, &rows, txn_id)?;
        }

        // 5. 执行删除（OCC 工作集：显式事务缓冲，自动提交直接写存储）
        let count = rows.len();
        let table = &req.table;
        let mut deleted_keys: Vec<i64> = Vec::with_capacity(count);
        // 🟠-17.13 修复：保存**所有**匹配行的旧值用于审计（等保 Old/New Value）。
        // 原实现只取 rows.first()——多行 DELETE 只记第一行，其余行的值变更对审计不可见。
        // 现改为收集全部行的旧值到 JSON 数组。
        let old_values: Option<Value> = if rows.is_empty() {
            None
        } else {
            let all_old: Vec<Value> = rows
                .iter()
                .map(|row| {
                    let mut map = std::collections::HashMap::new();
                    for (name, val) in row.field_names.iter().zip(row.values.iter()) {
                        map.insert(name.clone(), val.to_json_value());
                    }
                    serde_json::to_value(map).unwrap_or(Value::Null)
                })
                .collect();
            serde_json::to_value(all_old).ok()
        };
        for row in &rows {
            deleted_keys.push(row.key);
            if let Some(txn_id) = txn_id {
                // 显式事务：缓冲 Delete 到工作集（不写存储）
                self.buffer_delete(txn_id, table, row.key);
            } else {
                // 自动提交：直接写存储（现有行为）
                self.storage.delete_with_txn(table, row.key, None)?;
            }
        }

        // 索引清理：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）
        if txn_id.is_none() {
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
            for row in &rows {
                self.gsi_remove(row.key);
                self.remove_vector_index(table, row.key);
                self.remove_text_index(table, row.key);
                // H6 修复：反注册 TTL。TtlManager::remove 此前全库 0 调用——
                // DELETE 后 TTL 条目残留，同 key 复用（delete→insert 同 id）时
                // 新行被前世过期时间误杀（DELETE/UPDATE 的 TTL 过滤误判新行过期）。
                self.ttl_manager.remove(table, row.key);
            }
            // SQL 二级索引增量记账（Phase 2）：旧行值已在手上，摘旧键精确可算。
            if let Some(entity) = self.get_entity(table) {
                for row in &rows {
                    let old_map: HashMap<String, Value> = row
                        .field_names
                        .iter()
                        .zip(row.values.iter())
                        .map(|(n, v)| (n.clone(), v.to_json_value()))
                        .collect();
                    self.sql_indexes
                        .record_write(table, &entity, row.key, Some(&old_map), None);
                }
            }
        }

        // 6. 构建响应（携带所有被删行的 id 以便 observer 事件推送）
        let data: Vec<HashMap<String, Value>> = deleted_keys
            .iter()
            .map(|k| HashMap::from([("id".into(), json!(k))]))
            .collect();
        let mut resp = Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(count as u64),
            operation: "delete".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        });
        if let Some(old) = old_values
            && let Ok(ref mut r) = resp {
                r.old_values = Some(old);
            }
        resp
    }

    /// WHERE 命中行扫描（delete 主链与快车道预扫描共用——单一事实来源，
    /// 防两处各自实现导致命中集口径漂移、快车道准入集合漏声明）。
    /// TTL 过滤不在本函数内（主链持锁后单独 retain；预扫描含过期 key 属
    /// 超声明，保守安全）。
    fn scan_delete_matching_rows(
        &self,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        // plan53 §2.1：采样先于存储读（快路径时序硬约束）。
        if let Some(tid) = req.transaction_id() {
            self.note_table_read(tid, &req.table);
        }
        if filters.is_empty() {
            self.storage.scan(&req.table)
        } else {
            // 主键点查短路：避免 scan_filtered 全表扫描（与 select/insert 对齐）
            match self.try_pk_lookup(&req.table, filters)? {
                Some(arc_row) => Ok(vec![(*arc_row).clone()]),
                None => self.storage.scan_filtered(&req.table, filters),
            }
        }
    }
}

#[cfg(test)]
mod delete_deep_tests {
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
            table_name: "del".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("del".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for (k, g) in [(1i64, "a"), (2, "a"), (3, "b")] {
            let _ = e.storage.replace_binary(
                "del",
                k,
                &[
                    pks_common::value::CompactValue::I64(k),
                    pks_common::value::CompactValue::String(g.into()),
                ],
            );
        }
        e
    }

    fn del_req(filters: HashMap<String, Value>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "del".into(),
            via: HashMap::new(),
            data: json!({}),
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

    #[test]
    fn delete_without_filters_rejected() {
        // EXEC-001 + v1.6：无 filters 全表删除拒（意图闸门治理入口）
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute(&del_req(HashMap::new())).unwrap();
            assert_eq!(resp.status, "error", "全表保护拒");
            assert_eq!(e.storage.scan("del").unwrap().len(), 3, "数据未动");
        })
    }

    #[test]
    fn delete_pk_point_targeted() {
        // 主键点查短路路径
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(HashMap::from([("id".to_string(), json!(2))])))
                .expect("点删");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let scan = e.storage.scan("del").unwrap();
            assert_eq!(scan.len(), 2, "只删目标行");
        })
    }

    #[test]
    fn delete_by_non_pk_filter() {
        // 非主键过滤（grp=a 删 2 行）
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(HashMap::from([("grp".to_string(), json!("a"))])))
                .expect("组删");
            assert!(resp.error.is_none());
            assert_eq!(e.storage.scan("del").unwrap().len(), 1, "剩 b 组");
        })
    }

    #[test]
    fn delete_no_match_clean() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(HashMap::from([("id".to_string(), json!(999))])))
                .expect("无匹配删");
            // 0 行删除不报错（幂等清理性质）
            let _ = resp;
            assert_eq!(e.storage.scan("del").unwrap().len(), 3, "数据未动");
        })
    }
}

// ═══ 深面批 2（plan41 洼地收敛轮 B）：delete operator 面（$in/$ne/$gt 范围）+
// 多轮删幂等 + 删后插不复活 ═══
#[cfg(test)]
mod delete_deep2_tests {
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
            table_name: "d2".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("d2".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for i in 1..=5i64 {
            let _ = e.storage.replace_binary(
                "d2",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::I64(i * 10),
                ],
            );
        }
        e
    }

    fn del(filters: HashMap<String, Value>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "d2".into(),
            via: HashMap::new(),
            data: json!({}),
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

    fn count(e: &DsqpExecutor) -> usize {
        e.storage.scan("d2").unwrap().len()
    }

    #[test]
    fn delete_in_operator_set() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del(HashMap::from([(
                    "id".to_string(),
                    json!({"$in": [1, 3, 5]}),
                )])))
                .expect("$in 删");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(count(e), 2, "删 3 行剩 2");
        })
    }

    #[test]
    fn delete_ne_operator_complement() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del(HashMap::from([(
                    "v".to_string(),
                    json!({"$ne": 30}),
                )])))
                .expect("$ne 删");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(count(e), 1, "删非 30 的 4 行");
        })
    }

    #[test]
    fn delete_range_window() {
        // 10 <= v <= 40 命中 id 1-4
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&del(HashMap::from([(
                    "v".to_string(),
                    json!({"$gte": 10, "$lte": 40}),
                )])))
                .expect("范围删");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(count(e), 1, "剩 id=5");
        })
    }

    #[test]
    fn delete_then_reinsert_no_ghost() {
        // 删后重插同 key：不出现幻影双行
        let e = executor();
        as_admin(&e, |e| {
            let _ = e.execute(&del(HashMap::from([("id".to_string(), json!(2))]))).unwrap();
            assert_eq!(count(e), 4);
            let _ = e.storage.replace_binary(
                "d2",
                2,
                &[
                    pks_common::value::CompactValue::I64(2),
                    pks_common::value::CompactValue::I64(99),
                ],
            );
            assert_eq!(count(e), 5, "重插后恰 5 行（无幻影）");
        })
    }

    #[test]
    fn delete_all_via_filters_then_count_zero() {
        // 非空 filters 逐组删空（与空 filters 全表保护对照）
        let e = executor();
        as_admin(&e, |e| {
            for g in ["$gte 0"] {
                let _ = g; // 占位避免 clippy
            }
            let _ = e.execute(&del(HashMap::from([(
                "v".to_string(),
                json!({"$gt": 0}),
            )]))).expect("全删");
            assert_eq!(count(e), 0, "谓词全删（显式条件不触发全表保护）");
        })
    }

    #[test]
    fn double_delete_idempotent_data_intact() {
        let e = executor();
        as_admin(&e, |e| {
            let f = HashMap::from([("id".to_string(), json!(1))]);
            let _ = e.execute(&del(f.clone())).expect("首删");
            assert_eq!(count(e), 4);
            let _ = e.execute(&del(f)).expect("二删幂等");
            assert_eq!(count(e), 4, "重复删不动数据");
        })
    }

    #[test]
    fn delete_unknown_table_error_not_panic() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = del(HashMap::from([("id".to_string(), json!(1))]));
            r.table = "ghost".into();
            // 产品契约：未知表 Err(TableNotFound)，非 error 响应
            let err = e.execute(&r).expect_err("未知表 Err");
            assert!(format!("{err}").contains("ghost"), "TableNotFound: {err}");
        })
    }
}
