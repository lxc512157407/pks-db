//! 父表侧外键参照动作强制（SQL 标准 `FOREIGN KEY ... ON DELETE / ON UPDATE`）。
//!
//! 背景：子表侧写入校验（INSERT/UPDATE 时引用存在性，见 `select_core.rs` 的
//! `enforce_foreign_keys`）已落地，但 `ReferentialAction`
//! （NoAction/Restrict/Cascade/SetNull/SetDefault）此前只随
//! `EntityDef.foreign_keys` 定义与持久化，父表 DELETE/UPDATE 时无任何消费点——
//! `DELETE FROM parent` 会静默留下孤儿行，与 `entity_def.rs` 字段文档
//! 「父表删除/更新时按 on_delete/on_update 动作处理」的承诺相悖。本模块补上
//! 父表侧强制：
//!
//! - DELETE 父行：`Restrict`/`NoAction` → 有引用即拒；`Cascade` → 级联删子行；
//!   `SetNull`/`SetDefault` → 子行 FK 列置 NULL / 列默认值。
//! - UPDATE 父行引用列：同上（`Cascade` = 子行引用列同步为新值）。
//!
//! **级联删除用 BFS 不动点**：每轮扫描所有「已删表×被删键」对子表的影响，
//! 直到不再产生新删除。删除只减不增，单调收敛；自引用 FK（`t → t`）与环引用
//! 天然正确——自引用在首轮内即处理完同一批键，无需特判取锁（见下）。
//!
//! 事务语义（与 delete.rs / update_main.rs 既有 OCC 口径一致）：
//! - 自动提交：直接写存储，随后维护 GSI/向量/文本索引、TTL 反注册、SQL 二级
//!   索引失效、缓存失效与版本 bump。
//! - 显式事务：写缓冲到工作集（`buffer_delete`/`buffer_update`）；索引与缓存
//!   维护延迟到 COMMIT 刷盘后——与主路径相同口径，此处不重复（只做
//!   `sql_indexes.mark_dirty`，其本身就是幂等标记）。
//!
//! 锁：本模块**不取子表写锁**——写锁语义由入口统一管理（execute_delete /
//! execute_update 已持根表写锁）。跨表级联（父 → 子）的子表锁在自动提交
//! 语句级语义下不另取，与「显式事务锁持久持有到 COMMIT」的既有设计一致：
//! 级联写跟随根语句的锁边界。若未来引入并发级联冲突，应在此处升级为逐表
//! 取锁，当前单语句串行执行无此需求。

use pks_common::entity::{ForeignKeyConstraint, ReferentialAction};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::storage::Row;

/// 复合键分隔符（与 `select_core.rs` 的 `enforce_foreign_keys` 同一编码，
/// 两侧一致即可正确匹配）。
const KEY_SEP: &str = "\u{1f}";

impl DsqpExecutor {
    /// 父表 DELETE 前的参照动作强制入口。
    ///
    /// 在主路径删除**之前**调用（fail-closed：违例时主删除不执行）。
    /// `parent_rows`：本批将被删除的父行。任何 `Restrict`/`NoAction` 违例返回
    /// `Err`（整个 DELETE 被拒绝）；`Cascade`/`SetNull`/`SetDefault` 的子行
    /// 修正在此直接执行。
    pub(crate) fn enforce_referential_actions_on_delete(
        &self,
        parent_table: &str,
        parent_rows: &[Row],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if parent_rows.is_empty() {
            return Ok(());
        }
        // BFS 工作集：表 → 该表本轮新删除的 (row key, 完整行值)。
        // 自引用 FK（child == parent）首轮即包含本批行，天然收敛。
        let mut frontier: HashMap<String, Vec<(i64, HashMap<String, Value>)>> = HashMap::new();
        frontier.insert(
            parent_table.to_string(),
            parent_rows
                .iter()
                .map(|r| (r.key, row_to_value_map(r)))
                .collect(),
        );
        // 已处理删除集合（表 → row keys）：显式事务的级联删除走工作集缓冲，
        // 存储中行仍在，环引用（A→B→A）会反复匹配同批行——processed 去重收敛。
        let mut processed: HashMap<String, HashSet<i64>> = HashMap::new();
        processed.entry(parent_table.to_string()).or_default().extend(parent_rows.iter().map(|r| r.key));
        // 防御性轮次上限：合法级联深度 ≤ 表数 × 每表键数，超出即数据/元数据
        // 异常，fail-closed 拒绝而非死循环。
        let mut rounds = 0usize;
        while !frontier.is_empty() {
            rounds += 1;
            if rounds > 64 {
                return Err(PksError::Internal(
                    "referential cascade exceeded max depth (possible FK cycle)".into(),
                ));
            }
            let mut next: HashMap<String, Vec<(i64, HashMap<String, Value>)>> = HashMap::new();
            for (ptable, prows) in &frontier {
                for (child_table, fk) in self.child_fks_referencing(ptable) {
                    // 本批被删父行在该 FK 引用列上的键集合
                    let deleted_keys: HashSet<String> = prows
                        .iter()
                        .filter_map(|(_, p)| composite_key(p, &fk.ref_columns))
                        .collect();
                    if deleted_keys.is_empty() {
                        continue;
                    }
                    let seen = processed.entry(child_table.clone()).or_default();
                    let child_rows = self.storage.scan(&child_table)?;
                    let affected: Vec<Row> = child_rows
                        .into_iter()
                        .filter(|r| {
                            if seen.contains(&r.key) {
                                return false;
                            }
                            let m = row_to_value_map(r);
                            composite_key(&m, &fk.columns)
                                .is_some_and(|k| deleted_keys.contains(&k))
                        })
                        .collect();
                    if affected.is_empty() {
                        continue;
                    }
                    match fk.on_delete {
                        ReferentialAction::Restrict | ReferentialAction::NoAction => {
                            return Err(PksError::ValidationError(format!(
                                "FOREIGN KEY '{}' failed: DELETE on table '{}' would orphan {} row(s) in '{}' ({})",
                                fk.name,
                                ptable,
                                affected.len(),
                                child_table,
                                fk.columns.join(",")
                            )));
                        }
                        ReferentialAction::Cascade => {
                            let deleted_row_keys: Vec<i64> =
                                affected.iter().map(|r| r.key).collect();
                            let deleted_maps: Vec<(i64, HashMap<String, Value>)> = affected
                                .iter()
                                .map(|r| (r.key, row_to_value_map(r)))
                                .collect();
                            self.delete_child_rows(&child_table, &deleted_row_keys, txn_id)?;
                            seen.extend(deleted_row_keys);
                            next.entry(child_table).or_default().extend(deleted_maps);
                        }
                        ReferentialAction::SetNull | ReferentialAction::SetDefault => {
                            let nullify = fk.on_delete == ReferentialAction::SetNull;
                            self.set_action_child_rows(
                                &child_table,
                                &fk,
                                &affected,
                                nullify,
                                txn_id,
                            )?;
                        }
                    }
                }
            }
            frontier = next;
        }
        Ok(())
    }

    /// 父表 UPDATE 引用列后的参照动作强制入口。
    ///
    /// 在主路径更新**之后**调用（父行新值已落）。`changed_rows`：引用键发生
    /// 变化的父行 `(旧值, 新值)` 对——调用方（update_main）已持有新旧完整行，
    /// 键变化判定在此做（旧引用键编码 ≠ 新引用键编码才算变化，未变的行
    /// 不触发动作，标准 SQL 语义）。
    /// `Restrict`/`NoAction` 违例返回 `Err`：父行更新已写入，无法原子回滚——
    /// 与既有 UPDATE 路径「约束错误中断、已写行为不回退」的边界一致（自动
    /// 提交语句级）；显式事务由外层 ROLLBACK 收口。
    pub(crate) fn enforce_referential_actions_on_update(
        &self,
        parent_table: &str,
        changed_rows: &[(HashMap<String, Value>, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if changed_rows.is_empty() {
            return Ok(());
        }
        for (child_table, fk) in self.child_fks_referencing(parent_table) {
            // 旧引用键 → 新引用键 的变化映射（仅本 FK 关心的列组合）
            let transitions: Vec<(String, &HashMap<String, Value>)> = changed_rows
                .iter()
                .filter_map(|(old, new)| {
                    let old_key = composite_key(old, &fk.ref_columns)?;
                    let new_key = composite_key(new, &fk.ref_columns)?;
                    (old_key != new_key).then_some((old_key, new))
                })
                .collect();
            if transitions.is_empty() {
                continue;
            }
            let child_rows = self.storage.scan(&child_table)?;
            let mut updates: Vec<(i64, HashMap<String, Value>)> = Vec::new();
            let mut restrict_hit: Option<String> = None;
            for row in &child_rows {
                let m = row_to_value_map(row);
                let Some(child_key) = composite_key(&m, &fk.columns) else {
                    continue;
                };
                let Some((_, new_parent)) = transitions
                    .iter()
                    .find(|(old_key, _)| *old_key == child_key)
                else {
                    continue;
                };
                match fk.on_update {
                    ReferentialAction::Restrict | ReferentialAction::NoAction => {
                        restrict_hit = Some(format!(
                            "FOREIGN KEY '{}' failed: UPDATE on table '{}' changes referenced key, which is referenced by row key={} in '{}'",
                            fk.name,
                            parent_table,
                            row.key,
                            child_table
                        ));
                        break;
                    }
                    ReferentialAction::Cascade => {
                        // 子行引用列同步为父行新值
                        let mut values = HashMap::new();
                        for (lc, rc) in fk.columns.iter().zip(fk.ref_columns.iter()) {
                            values.insert(
                                lc.clone(),
                                new_parent.get(rc).cloned().unwrap_or(Value::Null),
                            );
                        }
                        updates.push((row.key, values));
                    }
                    ReferentialAction::SetNull | ReferentialAction::SetDefault => {
                        let nullify = fk.on_update == ReferentialAction::SetNull;
                        let defaults: HashMap<String, Value> = if nullify {
                            HashMap::new()
                        } else {
                            // G-07：字面量 default 直取；函数默认值（default_expr）
                            // 每行动作时刻求值（SQL 标准语义）
                            self.get_entity(&child_table)
                                .map(|e| {
                                    e.fields
                                        .iter()
                                        .filter_map(|f| {
                                            if let Some(d) = &f.default {
                                                Some((f.name.clone(), d.clone()))
                                            } else if let Some(expr) = &f.default_expr {
                                                pks_common::entity::ExtendedValue::eval_default_expr(expr)
                                                    .map(|v| (f.name.clone(), v))
                                            } else {
                                                None
                                            }
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        };
                        let mut values = HashMap::new();
                        for col in &fk.columns {
                            let v = if nullify {
                                Value::Null
                            } else {
                                defaults.get(col).cloned().unwrap_or(Value::Null)
                            };
                            values.insert(col.clone(), v);
                        }
                        updates.push((row.key, values));
                    }
                }
            }
            if let Some(msg) = restrict_hit {
                return Err(PksError::ValidationError(msg));
            }
            self.update_child_rows(&child_table, &updates, txn_id)?;
        }
        Ok(())
    }

    /// 是否有任何表的 FK 引用 `table`（父表侧动作的快速门槛：无人引用时
    /// DELETE/UPDATE 无需任何参照动作处理，零扫描）。
    pub(crate) fn is_referenced_by_any(&self, table: &str) -> bool {
        self.entity_graph.iter().any(|entry| {
            entry
                .value()
                .foreign_keys
                .values()
                .any(|fk| fk.ref_table.eq_ignore_ascii_case(table))
        })
    }

    /// 引用 `parent_table` 的子表×FK 对列表。
    /// 表名比较大小写不敏感（router 侧 normalize 后落库，防御手工注册的混合大小写）。
    fn child_fks_referencing(&self, parent_table: &str) -> Vec<(String, ForeignKeyConstraint)> {
        self.entity_graph
            .iter()
            .flat_map(|entry| {
                let child = entry.key().clone();
                let def = entry.value();
                def.foreign_keys
                    .values()
                    .filter(move |fk| fk.ref_table.eq_ignore_ascii_case(parent_table))
                    .map(move |fk| (child.clone(), fk.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Cascade ON DELETE：删除子行（存储 + 索引 + TTL + 缓存收尾）。
    fn delete_child_rows(&self, table: &str, keys: &[i64], txn_id: Option<&str>) -> PksResult<()> {
        for key in keys {
            if let Some(tid) = txn_id {
                self.buffer_delete(tid, table, *key);
            } else {
                self.storage.delete_with_txn(table, *key, None)?;
            }
        }
        self.finish_child_write(table, txn_id, keys, |self_, key| {
            self_.gsi_remove(key);
            self_.remove_vector_index(table, key);
            self_.remove_text_index(table, key);
            // H6 同款：反注册 TTL，防同 key 复用被前世过期时间误杀
            self_.ttl_manager.remove(table, key);
            Ok(())
        })
    }

    /// 子行引用列 patch 写入（Cascade ON UPDATE / SetNull / SetDefault 共用）。
    fn update_child_rows(
        &self,
        table: &str,
        updates: &[(i64, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        for (key, values) in updates {
            if let Some(tid) = txn_id {
                self.buffer_update(tid, table, *key, values.clone(), false);
            } else {
                self.storage.update_with_txn(table, *key, values.clone(), None)?;
            }
        }
        let keys: Vec<i64> = updates.iter().map(|(k, _)| *k).collect();
        self.finish_child_write(table, txn_id, &keys, |self_, key| {
            // GSI 重放：先摘旧记录再按新行重放（镜像 insert_upsert 更新分支）
            self_.gsi_remove(key);
            if let Some(new_row) = self_.storage.get(table, key)? {
                self_.gsi_update(table, &new_row);
            }
            Ok(())
        })
    }

    /// SetNull / SetDefault：子行 FK 列置 NULL 或列默认值（patch 语义）。
    fn set_action_child_rows(
        &self,
        table: &str,
        fk: &ForeignKeyConstraint,
        rows: &[Row],
        nullify: bool,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        // 列默认值预解析（SetDefault 用；列无 default 落 Null，与 SQL 缺省行为一致）。
        // G-07：字面量 default 直取；函数默认值（default_expr）每行动作时刻求值。
        let defaults: HashMap<String, Value> = if nullify {
            HashMap::new()
        } else {
            self.get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter_map(|f| {
                            if let Some(d) = &f.default {
                                Some((f.name.clone(), d.clone()))
                            } else if let Some(expr) = &f.default_expr {
                                pks_common::entity::ExtendedValue::eval_default_expr(expr)
                                    .map(|v| (f.name.clone(), v))
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let updates: Vec<(i64, HashMap<String, Value>)> = rows
            .iter()
            .map(|row| {
                let mut values = HashMap::new();
                for col in &fk.columns {
                    let v = if nullify {
                        Value::Null
                    } else {
                        defaults.get(col).cloned().unwrap_or(Value::Null)
                    };
                    values.insert(col.clone(), v);
                }
                (row.key, values)
            })
            .collect();
        self.update_child_rows(table, &updates, txn_id)
    }

    /// 级联子表写收尾：自动提交路径在索引重建锁下逐 key 执行 `per_key`，随后
    /// SQL 二级索引失效 + 缓存失效 + 版本 bump；显式事务路径只做幂等的
    /// mark_dirty（索引/缓存维护延迟到 COMMIT 刷盘后，与主路径口径一致）。
    fn finish_child_write(
        &self,
        table: &str,
        txn_id: Option<&str>,
        keys: &[i64],
        per_key: impl Fn(&Self, i64) -> PksResult<()>,
    ) -> PksResult<()> {
        if txn_id.is_none() {
            let _guard = self.index_rebuild_lock.write().map_err(|e| {
                PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e))
            })?;
            for key in keys {
                per_key(self, *key)?;
            }
        }
        self.sql_indexes.mark_dirty(table);
        self.cache_manager
            .invalidate_table(&self.cache_table_key(table));
        self.bump_generation(table);
        Ok(())
    }
}

/// 行 → 完整值 map（field → JSON value）。与 `select_core.rs` 约束口径一致。
pub(crate) fn row_to_value_map(row: &Row) -> HashMap<String, Value> {
    row.iter()
        .map(|(n, v)| (n.to_string(), v.to_json_value()))
        .collect()
}

/// 取复合键编码：各列 JSON 序列化后以 U+001F 拼接。
/// 任一列缺失/NULL → None（NULL 键不可能被引用，与子表侧豁免对称）。
fn composite_key(values: &HashMap<String, Value>, columns: &[String]) -> Option<String> {
    let mut parts = Vec::with_capacity(columns.len());
    for c in columns {
        match values.get(c) {
            Some(v) if !v.is_null() => parts.push(v.to_string()),
            _ => return None,
        }
    }
    Some(parts.join(KEY_SEP))
}

// ────────────────── 覆盖测试（父表侧参照动作） ──────────────────

#[cfg(test)]
mod referential_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType, ForeignKeyConstraint, ReferentialAction};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 双表环境：parent(id PK) ← child(id PK, pid → parent.id, FK 声明由用例注入)。
    fn executor(on_delete: ReferentialAction, on_update: ReferentialAction) -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let parent = EntityDef {
            table_name: "parent".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut child = EntityDef {
            table_name: "child".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "pid".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        child.foreign_keys.insert(
            "fk_child_parent".into(),
            ForeignKeyConstraint {
                name: "fk_child_parent".into(),
                columns: vec!["pid".into()],
                ref_table: "parent".into(),
                ref_columns: vec!["id".into()],
                on_delete,
                on_update,
                ..Default::default()
            },
        );
        e.entity_graph.insert("parent".into(), parent.clone());
        e.entity_graph.insert("child".into(), child.clone());
        let _ = e.storage.create_table(&parent);
        let _ = e.storage.create_table(&child);
        for k in [1i64, 2, 3] {
            let _ = e.storage.replace_binary(
                "parent",
                k,
                &[pks_common::value::CompactValue::I64(k)],
            );
        }
        // child: (10 → pid 1), (11 → pid 1), (12 → pid 3)
        for (k, pid) in [(10i64, 1i64), (11, 1), (12, 3)] {
            let _ = e.storage.replace_binary(
                "child",
                k,
                &[
                    pks_common::value::CompactValue::I64(k),
                    pks_common::value::CompactValue::I64(pid),
                ],
            );
        }
        e
    }

    fn del_req(table: &str, filters: HashMap<String, Value>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Delete,
            table: table.into(),
            via: HashMap::new(),
            data: json!({}),
            filters,
            ..Default::default()
        }
    }

    fn upd_req(table: &str, filters: HashMap<String, Value>, data: Value) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.into(),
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

    fn child_pids(e: &DsqpExecutor) -> Vec<(i64, i64)> {
        e.storage
            .scan("child")
            .unwrap()
            .iter()
            .map(|r| {
                let pid = r
                    .iter()
                    .find(|(n, _)| *n == "pid")
                    .map(|(_, v)| v.to_json_value());
                (r.key, pid.unwrap_or(Value::Null).as_i64().unwrap_or(-999))
            })
            .collect()
    }

    #[test]
    fn delete_restrict_rejects_when_children_exist() {
        let e = executor(ReferentialAction::Restrict, ReferentialAction::NoAction);
        as_admin(&e, |e| {
            // 违例以 Err 传播（fail-closed），主删除不执行
            let err = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                ))
                .unwrap_err();
            assert!(
                err.to_string().contains("fk_child_parent"),
                "须报 FK 违例：{err}"
            );
            assert_eq!(e.storage.scan("parent").unwrap().len(), 3, "父行未动");
            assert_eq!(child_pids(&e).len(), 3, "子行未动");
        })
    }

    #[test]
    fn delete_cascades_to_child_rows() {
        let e = executor(ReferentialAction::Cascade, ReferentialAction::NoAction);
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            let kids = child_pids(&e);
            assert_eq!(kids.len(), 1, "级联删掉 pid=1 的两行，仅剩 pid=3");
            assert_eq!(kids[0].0, 12);
        })
    }

    #[test]
    fn delete_set_null_nullifies_fk_column() {
        let e = executor(ReferentialAction::SetNull, ReferentialAction::NoAction);
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            let kids = child_pids(&e);
            assert_eq!(kids.len(), 3, "子行保留");
            for (k, pid) in kids {
                if k == 10 || k == 11 {
                    assert_eq!(pid, -999 + 0, "key={} 的 pid 应为 NULL", k);
                }
            }
        })
    }

    #[test]
    fn delete_set_default_uses_column_default() {
        let e = executor(ReferentialAction::SetDefault, ReferentialAction::NoAction);
        // 给 child.pid 一个列默认值 0
        e.entity_graph
            .get_mut("child")
            .unwrap()
            .fields
            .iter_mut()
            .find(|f| f.name == "pid")
            .unwrap()
            .default = Some(json!(0));
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(3))]),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            let kids = child_pids(&e);
            let k12 = kids.iter().find(|(k, _)| *k == 12).unwrap();
            assert_eq!(k12.1, 0, "SET DEFAULT 后 pid 应为列默认值 0");
        })
    }

    #[test]
    fn default_no_action_restricts_like_restrict() {
        // 默认动作 = NoAction，行为等同 Restrict（立即拒绝，Err 传播）
        let e = executor(ReferentialAction::NoAction, ReferentialAction::NoAction);
        as_admin(&e, |e| {
            let err = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                ))
                .unwrap_err();
            assert!(
                err.to_string().contains("FOREIGN KEY"),
                "默认 NO ACTION 有引用须拒：{err}"
            );
        })
    }

    #[test]
    fn delete_unreferenced_parent_row_ok() {
        let e = executor(ReferentialAction::Restrict, ReferentialAction::NoAction);
        as_admin(&e, |e| {
            // id=2 无任何子行引用，正常删
            let resp = e
                .execute(&del_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(2))]),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            assert_eq!(e.storage.scan("parent").unwrap().len(), 2);
        })
    }

    #[test]
    fn update_ref_key_restrict_rejects_and_cascade_syncs() {
        // 引用列为父表非主键列 code（引擎禁改主键，改 code 才是合法的引用键变更）
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let mk = |on_update: ReferentialAction| {
            let e = DsqpExecutor::new(storage.clone()).with_authorizer(Arc::new(
                crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                    crate::auth::rbac::RoleRegistry::default(),
                )),
            ));
            let parent = EntityDef {
                table_name: "parent".into(),
                fields: vec![
                    FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                    FieldDef { name: "code".into(), field_type: FieldType::I64, ..Default::default() },
                ],
                ..Default::default()
            };
            let mut child = EntityDef {
                table_name: "child".into(),
                fields: vec![
                    FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                    FieldDef { name: "pid".into(), field_type: FieldType::I64, ..Default::default() },
                ],
                ..Default::default()
            };
            child.foreign_keys.insert(
                "fk_child_parent".into(),
                ForeignKeyConstraint {
                    name: "fk_child_parent".into(),
                    columns: vec!["pid".into()],
                    ref_table: "parent".into(),
                    ref_columns: vec!["code".into()],
                    on_delete: ReferentialAction::NoAction,
                    on_update,
                    ..Default::default()
                },
            );
            e.entity_graph.insert("parent".into(), parent.clone());
            e.entity_graph.insert("child".into(), child.clone());
            let _ = e.storage.create_table(&parent);
            let _ = e.storage.create_table(&child);
            for (k, code) in [(1i64, 100i64), (2, 200)] {
                let _ = e.storage.replace_binary(
                    "parent",
                    k,
                    &[
                        pks_common::value::CompactValue::I64(k),
                        pks_common::value::CompactValue::I64(code),
                    ],
                );
            }
            for (k, pid) in [(10i64, 100i64)] {
                let _ = e.storage.replace_binary(
                    "child",
                    k,
                    &[
                        pks_common::value::CompactValue::I64(k),
                        pks_common::value::CompactValue::I64(pid),
                    ],
                );
            }
            e
        };
        // RESTRICT：改父引用键被拒
        as_admin(&mk(ReferentialAction::Restrict), |e| {
            let err = e
                .execute(&upd_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"code": 999}),
                ))
                .unwrap_err();
            assert!(
                err.to_string().contains("fk_child_parent"),
                "ON UPDATE RESTRICT 须拒：{err}"
            );
        });
        // CASCADE：子行 pid 同步为父行新 code
        as_admin(&mk(ReferentialAction::Cascade), |e| {
            let resp = e
                .execute(&upd_req(
                    "parent",
                    HashMap::from([("id".to_string(), json!(1))]),
                    json!({"code": 999}),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            let kids = child_pids(&e);
            assert_eq!(kids.len(), 1);
            assert_eq!(kids[0].1, 999, "子行 pid 应同步为父行新 code 999");
        })
    }

    /// 自引用 FK：部门表 manager_id → 同表 id，ON DELETE CASCADE。
    /// 删 id=1 应级联删掉其下属 2、3，2 的下属 4 一并删（BFS 多轮收敛）。
    #[test]
    fn self_referential_cascade_bfs_converges() {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let mut dept = EntityDef {
            table_name: "dept".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "manager_id".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        dept.foreign_keys.insert(
            "fk_dept_self".into(),
            ForeignKeyConstraint {
                name: "fk_dept_self".into(),
                columns: vec!["manager_id".into()],
                ref_table: "dept".into(),
                ref_columns: vec!["id".into()],
                on_delete: ReferentialAction::Cascade,
                on_update: ReferentialAction::NoAction,
                ..Default::default()
            },
        );
        e.entity_graph.insert("dept".into(), dept.clone());
        let _ = e.storage.create_table(&dept);
        // 1 管理 2、3；2 管理 4
        for (k, mgr) in [(1i64, 0i64), (2, 1), (3, 1), (4, 2)] {
            let _ = e.storage.replace_binary(
                "dept",
                k,
                &[
                    pks_common::value::CompactValue::I64(k),
                    pks_common::value::CompactValue::I64(mgr),
                ],
            );
        }
        as_admin(&e, |e| {
            let resp = e
                .execute(&del_req(
                    "dept",
                    HashMap::from([("id".to_string(), json!(1))]),
                ))
                .unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
            let left = e.storage.scan("dept").unwrap();
            // 级联链：1 → {2,3} → 4，全部删除
            assert!(
                left.is_empty(),
                "1/2/3/4 应全部级联删除，剩 {:?}",
                left.iter().map(|r| r.key).collect::<Vec<_>>()
            );
        })
    }
}
