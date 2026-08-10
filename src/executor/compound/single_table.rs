//! 单表复合查询模块
//!
//! 处理不涉及多表 JOIN 的 $or/$and/$not/$nor 复合查询条件。
//! 在同一张表的结果上应用集合运算（交集、并集、补集）。

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpRequest, DsqpResponse, SortDirection};
use crate::protocol::filter::FilterOp;
use crate::storage::pks_backend::Row;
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
        if let Some(nor_val) = compound_nor {
            if let Some(items) = nor_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, table);
                    rows.retain(|row| !Self::row_matches_conditions(row, &conditions));
                }
            }
        }
    }

    /// 应用 $and：保留同时满足所有条件组的行（交集语义，逐组过滤）
    fn apply_compound_and(rows: &mut Vec<Row>, compound_and: Option<&Value>, table: &str) {
        if let Some(and_val) = compound_and {
            if let Some(items) = and_val.as_array() {
                for item in items {
                    let conditions = Self::parse_compound_conditions(item, table);
                    rows.retain(|row| Self::row_matches_conditions(row, &conditions));
                }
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
    fn sort_rows_by_order(rows: &mut [Row], req: &DsqpRequest) {
        if req.order_by.is_empty() {
            return;
        }
        for order in &req.order_by {
            let desc = order.direction == SortDirection::Desc;
            rows.sort_by(|a, b| Self::compare_rows_by_field(a, b, &order.field, desc));
        }
    }

    /// 比较两行在指定字段上的顺序：数值优先，其次字符串，再考虑缺失字段
    fn compare_rows_by_field(a: &Row, b: &Row, field: &str, desc: bool) -> std::cmp::Ordering {
        let va = a.get(field);
        let vb = b.get(field);
        match (va, vb) {
            (Some(a_val), Some(b_val)) => {
                if let (Some(na), Some(nb)) = (a_val.as_f64(), b_val.as_f64()) {
                    let cmp = na.total_cmp(&nb);
                    return if desc { cmp.reverse() } else { cmp };
                }
                if let (Some(sa), Some(sb)) = (a_val.as_str(), b_val.as_str()) {
                    let cmp = sa.cmp(sb);
                    return if desc { cmp.reverse() } else { cmp };
                }
                std::cmp::Ordering::Equal
            }
            // B16: 缺失字段排在最后（非 desc 时），而非当作 Equal
            (Some(_), None) => {
                if desc {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            }
            (None, Some(_)) => {
                if desc {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Less
                }
            }
            (None, None) => std::cmp::Ordering::Equal,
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
                        if let Some(fl) = field_list {
                            if !fl.iter().any(|f| f.as_str() == *k) {
                                return false;
                            }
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
