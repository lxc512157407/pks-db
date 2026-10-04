//! 复合查询模块 - 负责处理 $or, $and, $not 复合查询条件
//!
//! 职责：
//! 1. 解析复合查询条件，分离单表过滤和复合条件
//! 2. 检测是否涉及多表 JOIN
//! 3. 单表：直接在 Row 上做集合运算（retain/extend）
//! 4. 多表：先执行 JOIN，再在 JOIN 结果上应用复合过滤
//!
//! 设计思想：
//! - OR: 并集 (∪)
//! - AND: 交集 (∩)
//! - NOT: 补集 (¬)

mod helpers;
mod join;
mod single_table;

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::DsqpRequest;
use crate::protocol::DsqpResponse;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 执行复合查询入口（$or/$and/$not）
    pub fn execute_compound_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 分离单表过滤和复合条件
        let mut table_filters: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut compound_or: Option<&Value> = None;
        let mut compound_and: Option<&Value> = None;
        let mut compound_not: Option<&Value> = None;
        let mut compound_nor: Option<&Value> = None;

        for (key, val) in &req.filters {
            match key.as_str() {
                "$or" => compound_or = Some(val),
                "$and" => compound_and = Some(val),
                "$not" => compound_not = Some(val),
                "$nor" => compound_nor = Some(val),
                _ => {
                    if let Value::Object(map) = val {
                        let filters: HashMap<String, Value> =
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                        table_filters.insert(key.clone(), filters);
                    }
                }
            }
        }

        // 2. 收集所有涉及的表
        // 🔴 SLT 全量实锤（2026-10-04，3.4 万条 no-association-path 失败族根因）：
        // filters 的非 `$` 键有**两种协议语义**——多表查询时是表名（`{"users":{"id":1}}`），
        // 单表查询时是**列名**（翻译层 OR/BETWEEN 展开产物 `{"col3":{"$gte":3}}`，
        // translator_filters/entry.rs）。此前无条件把键收进 all_tables，单表列名被
        // 误判成 join 表 → validate_join_paths 报 "no association path from tab0 to col3"
        // → 单表查询全灭。判定标准对齐 detect_join_tables（utils.rs:110）：**键必须是
        // 已注册实体**才算表名；fields 键同守卫（fields 的键是"表→投影列"映射，但
        // 客户端也可能传裸列清单，非实体键一律按本表处理，不进 JOIN 判定）。
        //
        // 连带修复（同根因第二面）：非实体的列名键此前留在 `table_filters["<列名>"]`
        // 无效槽里——single_table 路径只取 `table_filters[req.table]` 作主表过滤，
        // 顶层列过滤被**静默丢弃**（实测 `id>=2` + $or 只返回 $or 匹配行）。列名键
        // 语义上就是主表列过滤，归并进主表槽。
        let mut table_filters = table_filters;
        let mut main_stf = table_filters.remove(&req.table).unwrap_or_default();
        let mut retabled: HashMap<String, HashMap<String, Value>> = HashMap::new();
        for (t, f) in table_filters.drain() {
            if self.get_entity(&t).is_some() && t != req.table {
                retabled.insert(t, f);
            } else {
                // 列名键：`table_filters[<列名>] = {谓词}`——以列名为键、谓词整体
                // 重组为值，并入主表过滤（保持 `{列名 → 谓词对象}` 形态，与
                // `table_filters[req.table]` 的值结构一致）。
                let pred: serde_json::Map<String, Value> = f
                    .into_iter()
                    .map(|(k, v)| (k, v))
                    .collect();
                main_stf.insert(
                    t,
                    Value::Object(pred),
                );
            }
        }
        retabled.insert(req.table.clone(), main_stf);
        let table_filters = retabled;

        let mut all_tables: HashSet<String> = std::iter::once(req.table.clone()).collect();
        for t in table_filters.keys() {
            if t != &req.table && self.get_entity(t).is_some() {
                all_tables.insert(t.clone());
            }
        }
        for t in req.fields.keys() {
            if t != &req.table && self.get_entity(t).is_some() {
                all_tables.insert(t.clone());
            }
        }

        // 3. 检测是否需要 JOIN
        let join_tables: Vec<String> = all_tables
            .iter()
            .filter(|t| *t != &req.table)
            .cloned()
            .collect();

        if !join_tables.is_empty() {
            return self.execute_compound_query_with_join(
                req,
                &table_filters,
                &join::CompoundFilters {
                    or: compound_or,
                    and: compound_and,
                    not: compound_not,
                    nor: compound_nor,
                },
                &join_tables,
            );
        }

        // 4. 单表复合查询
        self.execute_compound_query_single_table(
            req,
            &table_filters,
            compound_or,
            compound_and,
            compound_not,
            compound_nor,
        )
    }
}

#[cfg(test)]
mod compound_route_tests {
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
            table_name: "items".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "cat".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("items".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        // 3 行：fruit×2 + tool×1
        for (k, cat) in [(1i64, "fruit"), (2, "fruit"), (3, "tool")] {
            let _ = e.storage.replace_binary(
                "items",
                k,
                &[
                    pks_common::value::CompactValue::I64(k),
                    pks_common::value::CompactValue::String(cat.into()),
                ],
            );
        }
        e
    }

    fn compound_req(filters: HashMap<String, Value>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "items".into(),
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
    fn or_union_of_two_conditions() {
        let e = executor();
        as_admin(&e, |e| {
            let filters = HashMap::from([(
                "$or".to_string(),
                json!([
                    {"id": 1},
                    {"id": 3}
                ]),
            )]);
            let resp = e.execute(&compound_req(filters)).expect("or query");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(resp.total, Some(2), "id 在 {{1,3}} 集合的并集");
        })
    }

    #[test]
    fn and_intersection() {
        let e = executor();
        as_admin(&e, |e| {
            let filters = HashMap::from([(
                "$and".to_string(),
                json!([
                    {"cat": "fruit"},
                    {"id": 2}
                ]),
            )]);
            let resp = e.execute(&compound_req(filters)).expect("and query");
            assert!(resp.error.is_none());
            assert_eq!(resp.total, Some(1), "fruit ∩ id=2 → 单行");
        })
    }

    #[test]
    fn not_complement() {
        let e = executor();
        as_admin(&e, |e| {
            let filters = HashMap::from([("$not".to_string(), json!({"cat": "fruit"}))]);
            let resp = e.execute(&compound_req(filters)).expect("not query");
            assert!(resp.error.is_none());
            assert_eq!(resp.total, Some(1), "非 fruit → tool 单行");
        })
    }

    /// SLT 全量 2026-10-04 回归锚点（3.4 万条 no-association-path 失败族根因）：
    /// 单表 OR 查询的顶层过滤键是**列名**（翻译层 OR/BETWEEN 展开产物，
    /// `{"col3":{"$gte":3}}` 形态，与 SLT `WHERE col3>=3 AND (col4 IS NULL OR ...)`
    /// 同构）——键不是实体，不得判进 JOIN。修复前：列名被收进 all_tables →
    /// "no association path from items to cat" 报错全灭；修复后走单表复合路径。
    #[test]
    fn single_table_column_keys_not_misjudged_as_join() {
        let e = executor();
        as_admin(&e, |e| {
            let filters = HashMap::from([
                // 顶层单列过滤：键 "id" 是列名（恰好也不是实体名）
                ("id".to_string(), json!({"$gte": 2})),
                // OR 复合：分支内键也是列名
                ("$or".to_string(), json!([
                    {"cat": "fruit"},
                    {"id": 99}
                ])),
            ]);
            let resp = e.execute(&compound_req(filters)).expect("single-table compound query");
            assert!(
                resp.error.is_none(),
                "列名键不得被判成 join 表: {:?}",
                resp.error
            );
            // UNION 语义（single_table.rs 注释）：stf 基础集 {2,3}（id>=2）
            // ∪ $or 匹配 {1}（fruit）= {1,2,3}
            assert_eq!(resp.total, Some(3), "id>=2 ∪ (fruit ∪ id=99) → {{1,2,3}}");
        })
    }
}

// plan41.1 P0 批次K：双表复合查询全链路（JOIN 检测→路径发现→四算子→排序分页）
#[cfg(test)]
#[path = "join_e2e_cov_tests.rs"]
mod join_e2e_cov_tests;
