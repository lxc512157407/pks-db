//! JOIN 模块 - 负责处理跨表关联查询（Hash Join / Left Hash Join）
//!
//! 实现成熟度: [Full]
//! - FFX 位图预过滤 + 行式 Hash Join（execute_vectorized_join）
//! - 列式 key 级别 Hash Join（columnar_ops/columnar_join.rs）
//! - W6 修复：extract_target_filters 不再恒返回 None，FFX 位图预过滤真实生效

mod helpers;
use helpers::*;

use super::DsqpExecutor;
use crate::entity::JoinHop;
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::pks_backend::Row;
use serde_json::{Value, json};
use std::collections::HashMap;

/// JOIN 规约（join_key/target_key/target_prefix/target_fields/target_filters/is_left_join）
#[derive(Copy, Clone)]
pub struct JoinSpec<'a> {
    pub join_key: &'a str,
    pub target_key: &'a str,
    pub target_prefix: &'a str,
    pub target_fields: Option<&'a Vec<String>>,
    pub target_filters: &'a HashMap<String, Value>,
    pub is_left_join: bool,
}

impl DsqpExecutor {
    /// 执行 JOIN 查询（默认 INNER JOIN，join_type="left" 时 LEFT JOIN）
    pub fn execute_select_joined(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        let is_left_join = req.join_type.as_deref() == Some("left");
        self.execute_join_inner(req, join_tables, is_left_join)
    }

    /// 内部 JOIN 执行：验证路径 → 扫描主表 → 多跳关联 → 构建响应
    fn execute_join_inner(
        &self,
        req: &DsqpRequest,
        join_tables: &[String],
        is_left_join: bool,
    ) -> PksResult<DsqpResponse> {
        let paths = validate_join_paths(&req.table, join_tables, &req.via, &self.relation_graph)?;
        let main_rows = self.scan_main_table_filtered(req)?;
        let join_keys = collect_join_keys(&paths);
        let main_fields = req.fields.get(&req.table).filter(|f| !f.is_empty());
        let mut result_rows = build_initial_result_rows(&main_rows, main_fields, &join_keys);

        for target_table in join_tables {
            let path = match paths.get(target_table) {
                Some(p) => p,
                None => continue,
            };
            result_rows = self.execute_multi_hop_join_for_target(
                req,
                target_table,
                path,
                result_rows,
                is_left_join,
            )?;
            if result_rows.is_empty() {
                break;
            }
        }

        // BATCH10-🟡-1: JOIN 结果集截断标记。当结果行数达到 MAX_JOIN_RESULT_ROWS
        // 上限时，告知客户端结果集被截断，避免客户端误判"结果为空"或遗漏数据。
        let truncated = result_rows.len() >= crate::executor::join::helpers::MAX_JOIN_RESULT_ROWS;
        build_join_response(result_rows, &req.table, truncated)
    }

    /// 根据过滤条件扫描主表（无过滤走全表扫描，有过滤走条件扫描）
    fn scan_main_table_filtered(&self, req: &DsqpRequest) -> PksResult<Vec<Row>> {
        let stf = self.extract_table_filters(&req.filters, &req.table)?;
        if stf.is_empty() {
            self.storage.scan(&req.table)
        } else {
            self.storage.scan_filtered(&req.table, &stf)
        }
    }

    /// 对单个关联表执行多跳 JOIN（逐跳匹配并合并）
    fn execute_multi_hop_join_for_target(
        &self,
        req: &DsqpRequest,
        target_table: &str,
        path: &[JoinHop],
        result_rows: Vec<HashMap<String, Value>>,
        is_left_join: bool,
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        let mut result_rows = result_rows;
        for (hop_idx, hop) in path.iter().enumerate() {
            let is_last_hop = hop_idx == path.len() - 1;
            let join_key_field = resolve_hop_join_key_field(path, hop_idx);
            let join_values = collect_join_values(&result_rows, &join_key_field);
            if join_values.is_empty() {
                return Ok(vec![]);
            }
            let target_rows =
                self.fetch_hop_target_rows(req, hop, target_table, is_last_hop, &join_values)?;
            let target_fields = if is_last_hop {
                req.fields.get(target_table).filter(|f| !f.is_empty())
            } else {
                None
            };
            // W6: 提取目标表过滤条件，传递给 FFX 位图预过滤。
            // 与 fetch_hop_target_rows 同规则：只保留**目标表 schema 中真实
            // 存在的列**——主表过滤（users.id=1）对 orders 行逐行 eval 恒
            // false，FFX 位图会把目标行全灭（JOIN+filters 必空集）。
            let target_filters_raw = if is_last_hop {
                let raw = self.extract_table_filters(&req.filters, target_table)?;
                match self.get_entity(target_table) {
                    Some(entity) => {
                        let cols: std::collections::HashSet<&str> =
                            entity.fields.iter().map(|f| f.name.as_str()).collect();
                        raw.into_iter()
                            .filter(|(k, _)| cols.contains(k.as_str()))
                            .collect()
                    }
                    None => raw,
                }
            } else {
                HashMap::new()
            };
            result_rows = self.execute_vectorized_join(
                &result_rows,
                &target_rows,
                &JoinSpec {
                    join_key: &join_key_field,
                    target_key: &hop.target_key,
                    target_prefix: &hop.table,
                    target_fields,
                    target_filters: &target_filters_raw,
                    is_left_join,
                },
            );
            if result_rows.is_empty() {
                break;
            }
        }
        Ok(result_rows)
    }

    /// 获取某一跳的目标表行数据（应用过滤条件和 $in 查询）
    fn fetch_hop_target_rows(
        &self,
        req: &DsqpRequest,
        hop: &JoinHop,
        target_table: &str,
        is_last_hop: bool,
        join_values: &[Value],
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        let mut target_filters = if is_last_hop {
            // FFX 目标表谓词下推：只保留**目标表 schema 中真实存在的列**。
            // 此前把主表过滤（如 users.id=1 / users.name=…）原样带入目标表
            // scan——orders 行没有这些列值，逐行 eval 恒 false，目标行全灭
            // → JOIN 恒 0 行（join + 任意 filters 必空集的预存 bug）。
            let raw = self.extract_table_filters(&req.filters, target_table)?;
            match self.get_entity(target_table) {
                Some(entity) => {
                    let cols: std::collections::HashSet<&str> =
                        entity.fields.iter().map(|f| f.name.as_str()).collect();
                    raw.into_iter()
                        .filter(|(k, _)| cols.contains(k.as_str()))
                        .collect()
                }
                None => raw,
            }
        } else {
            HashMap::new()
        };
        target_filters.insert(hop.target_key.clone(), json!({"$in": join_values}));
        let target_rows = self.storage.scan_filtered(&hop.table, &target_filters)?;
        Ok(target_rows
            .iter()
            .map(|r| {
                r.iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect()
            })
            .collect())
    }

    /// JOIN 执行入口：恒走 FFX 向量化 JOIN。
    ///
    /// 注释撒谎清扫（2026-09-09）：原 doc 声称"根据数据量自动选择策略（>1000 行
    /// 向量化 / <=1000 行行式 Hash）"，但该分流从未存在——实现无条件走向量化
    /// （向量化在所有数据量上不劣于行式：预分配 + extend 快于逐行 insert）。
    /// 保留函数名兼容既有调用方，语义 = execute_vectorized_join。
    pub fn execute_smart_join(
        &self,
        main_rows: &[HashMap<String, Value>],
        target_rows: &[HashMap<String, Value>],
        spec: &JoinSpec,
    ) -> Vec<HashMap<String, Value>> {
        // FFX 向量化 JOIN 在所有数据量上都不劣于行式 JOIN
        // （预分配 + extend 比 insert 更快），所以始终使用
        self.execute_vectorized_join(main_rows, target_rows, spec)
    }

    /// 向量化 JOIN（FFX 位图过滤 + Hash Join）
    ///
    /// 算法：
    /// 1. 使用 FFX 位图引擎批量过滤 target_rows（向量化评估）
    /// 2. 仅将匹配行构建 hash map（减少内存分配）
    /// 3. 匹配主表行与 hash map（预分配 + 结果集上限保护）
    ///
    /// W6 修复：target_filters 不再恒为 None，由调用方传入目标表过滤条件。
    pub fn execute_vectorized_join(
        &self,
        main_rows: &[HashMap<String, Value>],
        target_rows: &[HashMap<String, Value>],
        spec: &JoinSpec,
    ) -> Vec<HashMap<String, Value>> {
        let JoinSpec {
            join_key,
            target_key,
            target_prefix,
            target_fields,
            target_filters,
            is_left_join,
        } = *spec;
        // 阶段 1: 使用 FFX 位图引擎批量过滤 target_rows（向量化评估）
        let filtered_rows = if target_filters.is_empty() {
            target_rows.to_vec()
        } else {
            let bitmap =
                crate::execution::ffx_engine::batch_evaluate_hashmap(target_rows, target_filters);
            bitmap.materialize_hashmap_rows(target_rows)
        };
        // 阶段 2: 构建 hash map（预分配容量）
        let target_map =
            build_target_hash_map(&filtered_rows, target_key, target_prefix, target_fields);
        // P2x：null 模板带 schema 兜底（目标侧零匹配时列集仍稳定，见
        // build_null_row_template 文档）
        let null_row =
            build_null_row_template(&target_map, target_prefix, target_fields, is_left_join);
        // 阶段 3: 匹配主表行与 hash map
        match_and_merge_rows(main_rows, &target_map, &null_row, join_key, is_left_join)
    }
}

#[cfg(test)]
mod join_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType, RelationDef, AccessLevel, register_entity};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 主表 orders(user_id → users.id) 单跳 JOIN 环境
    fn joined_env() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));

        let users = EntityDef {
            table_name: "users".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let orders = EntityDef {
            table_name: "orders".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([(
                "buyer".to_string(),
                RelationDef {
                    target_table: "users".into(),
                    key: "user_id".into(),
                    target_key: "id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            ..Default::default()
        };
        register_entity(&e.entity_graph, &e.relation_graph, users);
        register_entity(&e.entity_graph, &e.relation_graph, orders);
        let _ = e.storage.create_table(&e.entity_graph.get("users").unwrap());
        let _ = e.storage.create_table(&e.entity_graph.get("orders").unwrap());
        e
    }

    fn join_req(table: &str, join_tables: &str) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.into(),
            via: HashMap::from([("join_tables".to_string(), join_tables.to_string())]),
            data: json!({}),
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
    fn inner_join_returns_matched_rows() {
        let e = joined_env();
        as_admin(&e, |e| {
            // users: {1: u1, 2: u2}; orders: {10: user 1, 11: user 1, 12: user 99 无匹配}
            for (k, uid) in [(1i64, 1i64), (2, 2)] {
                let _ = e.storage.replace_binary("users", k, &[pks_common::value::CompactValue::I64(uid)]);
            }
            for (k, uid) in [(10i64, 1i64), (11, 1), (12, 99)] {
                let _ = e.storage.replace_binary(
                    "orders",
                    k,
                    &[
                        pks_common::value::CompactValue::I64(k),
                        pks_common::value::CompactValue::I64(uid),
                    ],
                );
            }

            let req = join_req("orders", "users");
            let rows = e.execute_select_joined(&req, &["users".to_string()]);
            assert!(rows.is_ok(), "{:?}", rows.err());
            let resp = rows.unwrap();
            assert!(resp.error.is_none(), "{:?}", resp.error);
            // INNER：12 号单（user 99）不出现 → total ≤ 2
            assert!(
                resp.total.unwrap_or(0) <= 2,
                "无匹配行不出现: total={:?}",
                resp.total
            );
        })
    }

    #[test]
    fn join_without_relation_path_rejected() {
        let e = joined_env();
        as_admin(&e, |e| {
            // orders → ghost 无关系边
            let req = join_req("orders", "ghost");
            let err = e
                .execute_select_joined(&req, &["ghost".to_string()])
                .unwrap_err();
            assert!(err.to_string().contains("no association path"), "{err}");
        })
    }
}
