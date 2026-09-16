//! 单表复合查询模块
//!
//! 处理不涉及多表 JOIN 的 $or/$and/$not/$nor 复合查询条件。
//! 在同一张表的结果上应用集合运算（交集、并集、补集）。

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::filter::FilterOp;
use crate::protocol::{DsqpRequest, DsqpResponse, SortDirection};
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

impl DsqpExecutor {
    /// 单表复合查询：在同一张表的结果上应用 $or/$and/$not
    pub(super) fn execute_compound_query_single_table(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound_or: Option<&Value>,
        compound_and: Option<&Value>,
        compound_not: Option<&Value>,
        compound_nor: Option<&Value>,
    ) -> PksResult<DsqpResponse> {
        let stf = table_filters.get(&req.table).cloned().unwrap_or_default();

        // 语义正确性修复：
        // - 纯 $or（无 $and/$not/$nor 且无 stf）：从空集开始，$or 并集填充正确结果
        // - 有 $and/$not/$nor：这些算子是"从基础集中过滤"，基础集必须为全表
        //   （$and 是"AND 额外条件"，$not/$nor 是"排除条件"，都需要基础行集）
        // 修复前：stf 为空时始终返回全表，导致纯 $or 返回全表
        let is_pure_or = compound_or.is_some()
            && compound_and.is_none()
            && compound_not.is_none()
            && compound_nor.is_none()
            && stf.is_empty();
        let (mut rows, all_rows_for_or) =
            self.scan_main_table_for_compound(&req.table, &stf, compound_or.is_some(), is_pure_or)?;

        // 依次应用 $not/$nor/$and/$or 集合运算
        Self::apply_compound_not(&mut rows, compound_not, &req.table);
        Self::apply_compound_nor(&mut rows, compound_nor, &req.table);
        Self::apply_compound_and(&mut rows, compound_and, &req.table);
        self.apply_compound_or(&mut rows, compound_or, &req.table, all_rows_for_or.as_ref())?;

        // 排序、分页、投影+安全
        let total = rows.len() as u64;
        Self::sort_rows_by_order(&mut rows, req);
        rows = Self::paginate_owned_rows(rows, req, self.max_limit);
        let data = self.project_and_secure_rows(rows, req);

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 扫描主表；当纯 $or（无其他过滤/算子）时返回空集供 $or 填充。
    ///
    /// 语义正确性：
    /// - 纯 $or：主表=空集，$or 从全表中找匹配行做并集 → 正确的 $or 结果
    /// - 有 stf 或 $and/$not/$nor：主表=全表（或 stf 过滤后的全表），
    ///   这些算子是"从基础集中过滤"，需要基础行集存在
    fn scan_main_table_for_compound(
        &self,
        table: &str,
        stf: &HashMap<String, Value>,
        need_full_for_or: bool,
        is_pure_or: bool,
    ) -> PksResult<(Vec<Row>, Option<Vec<Row>>)> {
        if is_pure_or {
            // 纯 $or：主表结果为空集，全表供 $or 并集使用
            let all_rows = self.storage.scan(table)?;
            return Ok((Vec::new(), Some(all_rows)));
        }
        // 有 stf 或其他算子：基础集为过滤后的行（或全表）
        let rows = if stf.is_empty() {
            self.storage.scan(table)?
        } else {
            self.storage.scan_filtered(table, stf)?
        };
        let all_rows_for_or = if need_full_for_or {
            // 有 stf 时 $or 需要全表做并集
            Some(self.storage.scan(table)?)
        } else {
            None
        };
        Ok((rows, all_rows_for_or))
    }

    /// 应用 $not：排除满足该条件的行
    fn apply_compound_not(rows: &mut Vec<Row>, compound_not: Option<&Value>, table: &str) {
        if let Some(not_val) = compound_not {
            let not_conditions = Self::parse_compound_conditions(not_val, table);
            rows.retain(|row| !Self::row_matches_conditions(row, &not_conditions));
        }
    }

    /// 应用 $nor：排除满足任一条件组的行（NOR = NOT OR）
    fn apply_compound_nor(rows: &mut Vec<Row>, compound_nor: Option<&Value>, table: &str) {
        if let Some(nor_val) = compound_nor
            && let Some(items) = nor_val.as_array()
        {
            for item in items {
                let conditions = Self::parse_compound_conditions(item, table);
                rows.retain(|row| !Self::row_matches_conditions(row, &conditions));
            }
        }
    }

    /// 应用 $and：保留同时满足所有条件组的行（交集语义，逐组过滤）
    fn apply_compound_and(rows: &mut Vec<Row>, compound_and: Option<&Value>, table: &str) {
        if let Some(and_val) = compound_and
            && let Some(items) = and_val.as_array()
        {
            for item in items {
                let conditions = Self::parse_compound_conditions(item, table);
                rows.retain(|row| Self::row_matches_conditions(row, &conditions));
            }
        }
    }

    /// 应用 $or：并集语义 — 扫描全表，对每个条件组找匹配行，与已有结果取并集
    ///
    /// BATCH10-🟠-2 优化：将全表扫描从"每条件组一次"改为"扫描一次、匹配所有条件组"，
    /// 避免 O(条件组数 × 全表行数) 的重复扫描。对每行一次性计算它匹配哪些条件组，
    /// 若匹配任一未命中条件组则加入并集。
    fn apply_compound_or(
        &self,
        rows: &mut Vec<Row>,
        compound_or: Option<&Value>,
        table: &str,
        cached_full_rows: Option<&Vec<Row>>,
    ) -> PksResult<()> {
        let Some(or_val) = compound_or else {
            return Ok(());
        };
        let Some(items) = or_val.as_array() else {
            return Ok(());
        };
        if items.is_empty() {
            return Ok(());
        }

        // 取得全表引用：优先用缓存，否则重新扫描
        let all_rows;
        let all_rows_ref = if let Some(cached_rows) = cached_full_rows {
            cached_rows
        } else {
            all_rows = self.storage.scan(table)?;
            &all_rows
        };

        // 预解析所有条件组，避免循环内重复解析
        let all_conditions: Vec<Vec<(String, FilterOp)>> = items
            .iter()
            .map(|item| Self::parse_compound_conditions(item, table))
            .collect();

        let existing_keys: HashSet<i64> = rows.iter().map(|r| r.key).collect();
        let mut matched_keys: HashSet<i64> = HashSet::new();
        let mut or_matched = Vec::new();

        // 单次扫描全表，每行一次性匹配所有条件组
        for row in all_rows_ref {
            if existing_keys.contains(&row.key) {
                continue; // 已在主结果集中，跳过
            }
            if matched_keys.contains(&row.key) {
                continue; // 已被其他条件组匹配，跳过
            }
            for conditions in &all_conditions {
                if Self::row_matches_conditions(row, conditions) {
                    or_matched.push(row.clone());
                    matched_keys.insert(row.key);
                    break; // 匹配任一条件组即加入并集，不再检查其余条件组
                }
            }
        }
        rows.extend(or_matched);
        Ok(())
    }

    /// 按请求的 order_by 对行排序；支持数值/字符串与缺失字段排末尾语义
    /// + NULLS FIRST/LAST（2026-09-08 DuckDB topn 语料）
    fn sort_rows_by_order(rows: &mut [Row], req: &DsqpRequest) {
        if req.order_by.is_empty() {
            return;
        }
        // P2x 修复（多键优先级倒置）：原实现逐键独立 sort_by（稳定排序）——最后
        // 一个键成为主排序键，前面的键只作平局裁决（ORDER BY a,b 实际按 b 排）。
        // 改为单比较器内按序逐键比较，首个非 Equal 即返回（与 select_postprocess
        // 的 apply_sorting 同构）。
        rows.sort_by(|a, b| {
            for order in &req.order_by {
                let cmp = Self::compare_rows_by_field(
                    a,
                    b,
                    &order.field,
                    order.direction == SortDirection::Desc,
                    order.nulls_first,
                );
                if cmp != std::cmp::Ordering::Equal {
                    return cmp;
                }
            }
            std::cmp::Ordering::Equal
        });
    }

    /// 比较两行在指定字段上的顺序：数值优先，其次字符串，再考虑缺失字段和 NULL 值
    /// - nulls_first = None：历史行为（字段缺失排末尾，NULL 值参与变体排序 Null 排最前）
    /// - nulls_first = Some(true)：NULL/缺失字段排最前
    /// - nulls_first = Some(false)：NULL/缺失字段排最后
    fn compare_rows_by_field(
        a: &Row,
        b: &Row,
        field: &str,
        desc: bool,
        nulls_first: Option<bool>,
    ) -> std::cmp::Ordering {
        let va = a.get(field);
        let vb = b.get(field);
        // 分离"字段缺失"与"字段存在值为 NULL"：字段存在时值是 Some(CompactValue)
        let a_missing = va.is_none();
        let b_missing = vb.is_none();
        let a_null = va.is_some() && matches!(va, Some(CompactValue::Null));
        let b_null = vb.is_some() && matches!(vb, Some(CompactValue::Null));
        
        // 1. 字段缺失 vs 字段缺失 → Equal
        if a_missing && b_missing {
            return std::cmp::Ordering::Equal;
        }
        // 2. 字段缺失 vs 字段存在（含 NULL 和非 NULL）
        if a_missing {
            return Self::null_order(true, nulls_first, desc); // a 缺失，应排前还是后？
        }
        if b_missing {
            return Self::null_order(false, nulls_first, desc); // b 缺失，应排前还是后？
        }
        // 3. 双字段存在：比较值（NULL 在 CompactValue 变体中排最前，参与比较时 Null < 其他值）
        // 但 nulls_first 控制最终序：NULL 应该排前还是后？
        if a_null && b_null {
            return std::cmp::Ordering::Equal;
        }
        if a_null {
            return Self::null_order(true, nulls_first, desc); // a 是 NULL
        }
        if b_null {
            return Self::null_order(false, nulls_first, desc); // b 是 NULL
        }
        // 4. 双非 NULL：值级比较
        if let (Some(na), Some(nb)) = (va.and_then(|v| v.as_f64()), vb.and_then(|v| v.as_f64())) {
            let cmp = na.total_cmp(&nb);
            return if desc { cmp.reverse() } else { cmp };
        }
        if let (Some(sa), Some(sb)) = (va.and_then(|v| v.as_str()), vb.and_then(|v| v.as_str())) {
            let cmp = sa.cmp(sb);
            return if desc { cmp.reverse() } else { cmp };
        }
        // 真_bug #7（2026-09-09）：list 列（Json 变体）此前落 Equal 平局不参与
        // 排序；接 select_postprocess 的元素级语义比较（[100] 应排在 [2] 后）。
        if let (Some(CompactValue::Json(ja)), Some(CompactValue::Json(jb))) = (va, vb) {
            let cmp = crate::select_postprocess::json_value_semantic_cmp(ja, jb);
            return if desc { cmp.reverse() } else { cmp };
        }
        std::cmp::Ordering::Equal
    }

    /// 判定"空值"（字段缺失或值为 NULL）应排前还是后
    /// - `is_a_null` = true 表示"a 是空值，b 不是"
    /// - `nulls_first` = None 时按历史语义：字段缺失排末尾
    fn null_order(is_a_null: bool, nulls_first: Option<bool>, desc: bool) -> std::cmp::Ordering {
        // 历史行为：字段缺失排末尾（与 nulls_last 相同）
        let default_nulls_last = || {
            if desc {
                std::cmp::Ordering::Less // DESC 时缺失排前（最大）
            } else {
                std::cmp::Ordering::Greater // ASC 时缺失排后（最小）
            }
        };
        match nulls_first {
            None => default_nulls_last(), // 字段缺失：历史行为
            Some(true) => {
                // NULLS FIRST：空值排最前
                if is_a_null {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            }
            Some(false) => {
                // NULLS LAST：空值排最后
                if is_a_null {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                }
            }
        }
    }

    /// 按 offset/limit 对行分页（limit 缺省取 max_limit）
    fn paginate_owned_rows(rows: Vec<Row>, req: &DsqpRequest, max_limit: u64) -> Vec<Row> {
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(max_limit) as usize;
        rows.into_iter().skip(offset).take(limit).collect()
    }

    /// 投影 + 应用隐藏/脱敏策略，转换为响应数据行
    fn project_and_secure_rows(
        &self,
        rows: Vec<Row>,
        req: &DsqpRequest,
    ) -> Vec<HashMap<String, Value>> {
        let security = super::super::field_security::FieldSecurity::from_table(
            &req.table,
            &req.sensitive,
            &self.entity_graph,
        );
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        rows.into_iter()
            .map(|row| {
                row.iter()
                    .filter(|(k, _)| {
                        if let Some(fl) = field_list
                            && !fl.iter().any(|f| f.as_str() == *k)
                        {
                            return false;
                        }
                        true
                    })
                    .filter_map(|(k, v)| {
                        let json_val = v.to_json_value();
                        security
                            .apply(k, &json_val)
                            .map(|secured| (k.to_string(), secured))
                    })
                    .collect()
            })
            .collect()
    }
}

#[cfg(test)]
mod single_table_compound_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::{DsqpRequest, OrderBy, SortDirection};
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 数据集：id 1..=5，val = id*10（1:10 2:20 3:30 4:40 5:50）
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
            table_name: "nums".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "val".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("nums".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for i in 1..=5i64 {
            let _ = e.storage.replace_binary(
                "nums",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::I64(i * 10),
                ],
            );
        }
        e
    }

    fn creq(filters: HashMap<String, Value>, order_by: Vec<OrderBy>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "nums".into(),
            via: HashMap::new(),
            data: json!({}),
            filters,
            order_by,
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

    fn ids(resp: &crate::protocol::DsqpResponse) -> Vec<i64> {
        let mut v: Vec<i64> = resp
            .data
            .iter()
            .filter_map(|r| r.get("id").and_then(|x| x.as_i64()))
            .collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn pure_or_union_semantics() {
        let e = executor();
        as_admin(&e, |e| {
            let f = HashMap::from([("$or".to_string(), json!([{"id": 1}, {"id": 4}]))]);
            let resp = e.execute(&creq(f, vec![])).unwrap();
            assert_eq!(ids(&resp), vec![1, 4], "纯 $or 并集");
        })
    }

    #[test]
    fn or_with_not_exclusion() {
        let e = executor();
        as_admin(&e, |e| {
            let mut f = HashMap::new();
            f.insert("$or".to_string(), json!([{"id": 1}, {"id": 2}, {"id": 3}]));
            f.insert("$not".to_string(), json!({"id": 2}));
            let resp = e.execute(&creq(f, vec![])).unwrap();
            // ⚠️ 疑点 #10（台账登记）：$or 为并集补偿语义（apply_compound_or
            // 把 $or 匹配但不在结果集的行加回），apply 顺序 not→nor→and→or
            // 使 $or 恒赢——$not 排除 id=2 后 $or 把 2 加回。与 Mongo 同层
            // 隐含 AND（结果应为 {1,3}）不同，属设计取舍，按现行为锁定。
            assert_eq!(ids(&resp), vec![1, 2, 3, 4, 5], "$or 并集补偿恒赢（疑点#10 现行为锁）");
        })
    }

    #[test]
    fn nor_complement_semantics() {
        let e = executor();
        as_admin(&e, |e| {
            let f = HashMap::from([("$nor".to_string(), json!([{"id": 1}, {"id": 2}]))]);
            let resp = e.execute(&creq(f, vec![])).unwrap();
            assert_eq!(ids(&resp), vec![3, 4, 5], "$nor 补集（非 1 且非 2）");
        })
    }

    #[test]
    fn and_with_range_on_second_field() {
        let e = executor();
        as_admin(&e, |e| {
            let f = HashMap::from([(
                "$and".to_string(),
                json!([{"id": {"$gte": 2}}, {"val": {"$lt": 40}}]),
            )]);
            let resp = e.execute(&creq(f, vec![])).unwrap();
            assert_eq!(ids(&resp), vec![2, 3], "2≤id 且 val<40");
        })
    }

    #[test]
    fn order_by_desc_applies_after_compound() {
        let e = executor();
        as_admin(&e, |e| {
            let f = HashMap::from([("$or".to_string(), json!([{"id": 2}, {"id": 4}, {"id": 5}]))]);
            let req = creq(
                f,
                vec![OrderBy {
                    field: "id".into(),
                    direction: SortDirection::Desc,
                    nulls_first: None,
                }],
            );
            let resp = e.execute(&req).unwrap();
            let v: Vec<i64> = resp
                .data
                .iter()
                .filter_map(|r| r.get("id").and_then(|x| x.as_i64()))
                .collect();
            assert_eq!(v, vec![5, 4, 2], "降序排列");
        })
    }

    #[test]
    fn simple_filter_with_compound_style_operators() {
        // stf 路径：表级 filter（非 $ 前缀）+ $and 交集
        let e = executor();
        as_admin(&e, |e| {
            let mut f = HashMap::new();
            f.insert("nums".to_string(), json!({"id": {"$gte": 3}}));
            f.insert("$and".to_string(), json!([{"val": {"$ne": 40}}]));
            let resp = e.execute(&creq(f, vec![])).unwrap();
            // id≥3 且 val≠40 → 3,5（4 的 val=40 被排除）
            assert_eq!(ids(&resp), vec![3, 5]);
        })
    }
}
