//! UPDATE 主链（自 update.rs 1:1 下沉）：execute_update + 行匹配/PK/NOT NULL 校验。

//! 更新模块 - 负责处理 Update 操作
//!
//! 职责：
//! 1. 根据过滤条件查找目标记录
//! 2. 执行更新操作（支持原子操作符）
//! 3. 处理 TTL 过期数据

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::referential;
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
        //
        // plan53 §2.2 快车道（2026-10-08）：显式事务先取 WHERE 命中 key 集作
        // 准入集合——同表不同 key 的 UPDATE 不再整表排队。预扫描不持锁（读侧
        // 本不阻塞，与 SELECT 同等待遇）；自动提交语句级天然串行（锁层
        // autocommit 不入快车道），无需预扫描。key 集判定与实际写入的偏差
        // （预扫描后并发提交引入新命中行）由提交时 OCC 校验兜底
        // （validate_occ_read_set first-committer-wins）。
        let write_keys: Vec<i64> = if req.transaction_id().is_some() {
            self.scan_matching_rows(req, &filters)?
                .iter()
                .map(|r| r.key)
                .collect()
        } else {
            Vec::new()
        };
        let _update_write_guard =
            self.acquire_write_lock_keys(&req.table, req.transaction_id(), &write_keys)?;

        // 2. 查找匹配的记录（含 TTL 过滤）
        let rows = self.scan_matching_rows(req, &filters)?;

        // 4. 执行更新
        let mut data_map = req.data_map();
        // `SET col = DEFAULT`（BATCH-101）：translator 无 schema，列名经
        // via["reset_default_cols"]（逗号串）透传到此处——按 entity 列默认值
        // 物化进 data_map（字面量 default 直接填；default_expr 求值；无默认
        // 值按 PG 语义落 NULL——NULL 会被既有 NOT NULL 校验拒绝，诚实行为）。
        if let Some(cols_csv) = req.via.get("reset_default_cols").map(String::as_str)
            && !cols_csv.is_empty()
        {
            let entity = self.get_entity(&req.table);
            for col in cols_csv.split(',') {
                let col = col.trim();
                if col.is_empty() {
                    continue;
                }
                let dv = entity.as_ref().and_then(|e| {
                    e.fields.iter().find(|f| f.name == col).and_then(|f| {
                        // 自增列的 DEFAULT = 重新分配自增值（PG identity 语义：
                        // BY DEFAULT 身份列 SET col = DEFAULT 取新序列值）。
                        // 落 NULL 会违反非空声明（identity.slt itest1 实锚）。
                        if f.auto_increment {
                            return Some(serde_json::json!(
                                self.next_auto_id(&req.table) as i64
                            ));
                        }
                        f.default.clone().or_else(|| {
                            f.default_expr
                                .as_ref()
                                .and_then(|ex| {
                                    pks_common::entity::ExtendedValue::eval_default_expr(ex)
                                })
                                .map(serde_json::Value::from)
                        })
                    })
                });
                match dv {
                    Some(v) => {
                        data_map.insert(col.to_string(), v);
                    }
                    None => {
                        data_map.insert(col.to_string(), serde_json::Value::Null);
                    }
                }
            }
        }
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
        // A②（2026-10-24）：schema 声明的 VECTOR 列也是二级索引面。此前检测只认
        // `$vector` 前缀字段与裸表名 store 键（`$vector` 形态），schema VECTOR 列
        // （如 `embedding VECTOR(128)`）的 store 键是 `table::col`——检测面漏掉 ⇒
        // UPDATE 后向量索引与元数据静默陈旧（remove 都不做）。补上后，
        // rebuild_update_indexes 的 remove + merge_patch_row（完整新行）+ rebuild
        // 链对 schema 向量列表同样生效：向量本体重建 + 镜像业务列元数据同步（A①）。
        let table_has_schema_vector_columns = self
            .get_entity(&req.table)
            .map(|e| {
                e.fields
                    .iter()
                    .any(|f| matches!(f.field_type, crate::entity::FieldType::Vector { .. }))
            })
            .unwrap_or(false);
        let needs_index_rebuild = self.table_has_secondary_indexes(&req.table)
            || data_has_index_fields
            || table_has_schema_vector_columns;

        // 主键修改检查
        if let Some(resp) = Self::pk_modification_error(req, &pk_name, &data_map, &rows) {
            return Ok(resp);
        }

        // NOT NULL 校验（2026-09-26，MTR 语料三分法实锤）：UPDATE 显式置 NULL 到
        // NOT NULL 列此前静默落库——INSERT 侧 2026-09-08 已修（insert.rs DEFAULT
        // 填充批），UPDATE 侧漏网。存量 NULL 与 schema 非 null 声明冲突后，任意
        // SELECT 物化即炸 "declared as non-nullable but contains null values"
        // （v14 全量 55 处：mysql 38 + tidb 17）。
        if let Some(entity) = self.get_entity(&req.table) {
            if let Some(resp) = Self::not_null_violation_error(req, &entity, &data_map) {
                return Ok(resp);
            }
        }

        // 提取所有 key
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();

        // UNIQUE 索引写路径强制：UPDATE 后若某行新值与其他行（排除自身）在 UNIQUE 索引键上
        // 冲突则拒绝。新值 = 旧行合并 data_map（PATCH 保留未更新字段，PUT 整行替换）。
        // 同时强制 CHECK（合并后完整行）与外键（父表扫描一次，校验本批受影响行）。
        // 注：enforce_unique_index 扫 storage，覆盖自动提交主路径；显式事务未落盘行不计入
        // （与既有 OCC 语义一致，属已知边界）。
        let unique_indexes: Vec<crate::entity::IndexMeta> = self
            .get_entity(&req.table)
            .map(|e| e.indexes.values().filter(|idx| idx.unique).cloned().collect())
            .unwrap_or_default();
        let entity_for_checks = self.get_entity(&req.table);
        let has_checks = entity_for_checks
            .as_ref()
            .map(|e| !e.checks.is_empty())
            .unwrap_or(false);
        // G-12：ENUM 值域校验与 CHECK 同住 enforce_row_constraints（fail-closed），
        // 外层门控必须把"仅有 ENUM 字段"的表也放进来——否则 ENUM-only 表的
        // UPDATE 完全绕过值域校验（非法值直写落库）。
        let has_enum = entity_for_checks.as_ref().map(|e| {
            e.fields
                .iter()
                .any(|f| matches!(&f.field_type, crate::entity::FieldType::Enum { .. }))
        })
        .unwrap_or(false);
        let has_fks = entity_for_checks
            .as_ref()
            .map(|e| !e.foreign_keys.is_empty())
            .unwrap_or(false);
        if !unique_indexes.is_empty() || has_checks || has_fks || has_enum {
            let mut merged_rows: Vec<std::collections::HashMap<String, serde_json::Value>> =
                Vec::with_capacity(rows.len());
            for row in &rows {
                let merged = self.merge_patch_row(req, row.key, &data_map)?;
                for idx in &unique_indexes {
                    if self.enforce_unique_index(&req.table, idx, &merged, Some(row.key))? {
                        return Err(PksError::DuplicateKey(format!(
                            "UNIQUE constraint failed on index '{}' for table '{}' (update would duplicate)",
                            idx.name, req.table
                        )));
                    }
                }
                // CHECK 约束 + ENUM 值域强制（用合并后完整行）
                if has_checks || has_enum {
                    self.enforce_row_constraints(&req.table, &merged)?;
                }
                merged_rows.push(merged);
            }
            // 外键批量强制（父表扫描一次，校验所有受影响行）
            if has_fks {
                self.enforce_foreign_keys(&req.table, &merged_rows)?;
            }
            // 父表侧 ON UPDATE 参照动作（引用键变化的行才触发）：
            // (旧行值, 新行值) 对由 rows 与 merged_rows 按位构造。
            if self.is_referenced_by_any(&req.table) {
                let changed: Vec<(
                    std::collections::HashMap<String, serde_json::Value>,
                    std::collections::HashMap<String, serde_json::Value>,
                )> = rows
                    .iter()
                    .zip(merged_rows.iter())
                    .map(|(old_row, new_map)| {
                        (referential::row_to_value_map(old_row), new_map.clone())
                    })
                    .collect();
                self.enforce_referential_actions_on_update(&req.table, &changed, txn_id)?;
            }
        } else if self.is_referenced_by_any(&req.table) {
            // 本表无 UNIQUE/CHECK/FK 但被子表引用：仍需计算合并行以判定引用键
            // 是否变化（如纯父表被 UPDATE 引用列）。
            let mut changed: Vec<(
                std::collections::HashMap<String, serde_json::Value>,
                std::collections::HashMap<String, serde_json::Value>,
            )> = Vec::with_capacity(rows.len());
            for row in &rows {
                let merged = self.merge_patch_row(req, row.key, &data_map)?;
                changed.push((referential::row_to_value_map(row), merged));
            }
            self.enforce_referential_actions_on_update(&req.table, &changed, txn_id)?;
        }


        // OCC 工作集：显式事务缓冲到工作集（不写存储），自动提交直接写。
        self.persist_update_batch(req, &keys, &data_map, txn_id, has_operators)?;

        // 索引更新：仅自动提交路径（显式事务延迟到 COMMIT 刷盘后）
        self.rebuild_update_indexes(req, &keys, &data_map, txn_id, needs_index_rebuild)?;

        // SQL 二级索引增量记账（Phase 2，2026-10-06）：自动提交路径，旧行值
        // （rows）与新行值（collect_updated_rows 产物，与 keys 按位对应）成对
        // 记账——UPDATE 摘旧键+加新键精确可算。显式事务走 txn_id 分支不记账
        // （COMMIT 后由 txn_lifecycle 既有 mark_dirty 接管）。
        if txn_id.is_none() {
            let updated =
                self.collect_updated_rows(req, &keys, &rows, &data_map, txn_id, needs_index_rebuild)?;
            if let Some(entity) = self.get_entity(&req.table) {
                for (old_row, new_map) in rows.iter().zip(updated.iter()) {
                    let old_map: std::collections::HashMap<String, serde_json::Value> = old_row
                        .field_names
                        .iter()
                        .zip(old_row.values.iter())
                        .map(|(n, v)| (n.clone(), v.to_json_value()))
                        .collect();
                    self.sql_indexes.record_write(
                        &req.table,
                        &entity,
                        old_row.key,
                        Some(&old_map),
                        Some(new_map),
                    );
                }
            }
        }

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
        // plan53 §2.1：采样先于存储读（快路径时序硬约束）。
        if let Some(tid) = req.transaction_id() {
            self.note_table_read(tid, &req.table);
        }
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
        // plan53 §2.1（2026-10-08）：仅显式事务保留预合并值副本（自动提交
        // 不登记 OCC，克隆纯浪费）；登记时按值移入 Arc 快照（零逐行拷贝）。
        let rows_for_occ: Vec<Row> = if req.transaction_id().is_some() {
            rows.clone()
        } else {
            Vec::new()
        };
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
            for row in rows_for_occ {
                if tw.pending.contains_key(&row.key) {
                    continue;
                }
                let k = row.key;
                // plan53 §2.1：按值移入 Arc 快照（零逐行拷贝）
                tw.snapshot.entry(k).or_insert(Some(std::sync::Arc::new(row)));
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

    /// NOT NULL 校验（2026-09-26）：补丁对 NOT NULL 列（非 PK / 非自增 /
    /// 非系统列）显式携带字面 `null` → 违约拒绝。`$inc`/`$set` 等原子操作符
    /// 是对象非字面 Null，静态不可判，跳过（与 insert 侧 auto_increment
    /// 显式 NULL = 自增分配的例外同理）。PUT/replace 模式同语义适用；
    /// 且 PUT = 整行替换，缺 NOT NULL 列 = 替换后短行（读侧补 Null 即炸），
    /// 同违约拒绝。
    fn not_null_violation_error(
        req: &DsqpRequest,
        entity: &crate::entity::EntityDef,
        data_map: &HashMap<String, Value>,
    ) -> Option<DsqpResponse> {
        let put_mode = req.is_put_mode();
        for field in &entity.fields {
            if field.primary_key || field.nullable || field.auto_increment {
                continue;
            }
            if field.name.starts_with("_pks_") {
                continue;
            }
            let violated = match data_map.get(&field.name) {
                Some(Value::Null) => true,
                // PUT 整行替换：缺 NOT NULL 列 = 替换后该列落 NULL
                None if put_mode => true,
                _ => false,
            };
            if violated {
                let why = if put_mode && !data_map.contains_key(&field.name) {
                    "missing column in PUT replace"
                } else {
                    "explicit NULL"
                };
                return Some(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "update".into(),
                    table: req.table.clone(),
                    error: Some(format!(
                        "NOT NULL constraint failed: {}.{} ({why})",
                        req.table, field.name
                    )),
                    error_code: None,
                    ..Default::default()
                });
            }
        }
        None
    }
}
