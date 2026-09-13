//! 多表 JOIN 复合查询模块
//!
//! 处理涉及多表 JOIN 的 $or/$and/$not/$nor 复合查询条件。
//! 先执行 JOIN 获取联合结果，再在 JOIN 结果上应用复合过滤。

use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::protocol::{DsqpRequest, DsqpResponse, SortDirection};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// 复合查询四条件（$or/$and/$not/$nor）
#[derive(Copy, Clone)]
pub(super) struct CompoundFilters<'a> {
    pub(super) or: Option<&'a Value>,
    pub(super) and: Option<&'a Value>,
    pub(super) not: Option<&'a Value>,
    pub(super) nor: Option<&'a Value>,
}

impl DsqpExecutor {
    /// 带 JOIN 的复合查询：先执行 JOIN，再在 JOIN 结果上应用复合过滤
    pub(super) fn execute_compound_query_with_join(
        &self,
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
        compound: &CompoundFilters,
        join_tables: &[String],
    ) -> PksResult<DsqpResponse> {
        let CompoundFilters {
            or: compound_or,
            and: compound_and,
            not: compound_not,
            nor: compound_nor,
        } = *compound;
        // 构建不含复合条件的临时 JOIN 请求并执行一次基础 JOIN
        let join_req = Self::build_compound_join_request(req, table_filters);
        let mut response = self.execute_select_joined(&join_req, join_tables)?;

        // 依次应用 $not/$nor/$and/$or 复合过滤（集合运算在 JOIN 结果上进行）
        Self::apply_not_on_join_response(&mut response, compound_not);
        Self::apply_nor_on_join_response(&mut response, compound_nor);
        Self::apply_and_on_join_response(&mut response, compound_and);
        self.apply_or_on_join_response(&mut response, compound_or, &join_req, join_tables)?;

        let total = response.data.len() as u64;

        // 后处理：排序、分页、字段安全
        Self::sort_join_response(&mut response, req);
        Self::paginate_join_response(&mut response, req, self.max_limit);
        self.apply_join_field_security(&mut response, req);

        response.total = Some(total);
        Ok(response)
    }

    /// 构建不含复合条件的临时 JOIN 请求，用于先取 JOIN 基础结果集
    fn build_compound_join_request(
        req: &DsqpRequest,
        table_filters: &HashMap<String, HashMap<String, Value>>,
    ) -> DsqpRequest {
        // 构建 JOIN 查询的 filters（不含复合条件）
        let mut join_filters: HashMap<String, Value> = HashMap::new();
        for (table, filters) in table_filters {
            let map: serde_json::Map<String, Value> = filters
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            join_filters.insert(table.clone(), Value::Object(map));
        }

        // 创建一个不带复合条件的临时请求用于 JOIN
        DsqpRequest {
            operation: req.operation.clone(),
            table: req.table.clone(),
            filters: join_filters,
            fields: req.fields.clone(),
            data: req.data.clone(),
            via: req.via.clone(),
            pagination: None,
            order_by: vec![],
            ..Default::default()
        }
    }

    /// 在 JOIN 结果上应用 $not：排除满足该条件的行
    fn apply_not_on_join_response(response: &mut DsqpResponse, compound_not: Option<&Value>) {
        if let Some(not_val) = compound_not {
            let conditions = Self::parse_compound_conditions_from_value(not_val);
            response
                .data
                .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
        }
    }

    /// 在 JOIN 结果上应用 $nor：排除满足任一条件组的行（NOR = NOT OR）
    fn apply_nor_on_join_response(response: &mut DsqpResponse, compound_nor: Option<&Value>) {
        if let Some(nor_val) = compound_nor
            && let Some(items) = nor_val.as_array()
        {
            for item in items {
                let conditions = Self::parse_compound_conditions_from_value(item);
                response
                    .data
                    .retain(|row| !Self::data_row_matches_conditions(row, &conditions));
            }
        }
    }

    /// 在 JOIN 结果上应用 $and：保留同时满足所有条件组的行（交集语义）
    fn apply_and_on_join_response(response: &mut DsqpResponse, compound_and: Option<&Value>) {
        if let Some(and_val) = compound_and
            && let Some(items) = and_val.as_array()
        {
            for item in items {
                let conditions = Self::parse_compound_conditions_from_value(item);
                response
                    .data
                    .retain(|row| Self::data_row_matches_conditions(row, &conditions));
            }
        }
    }

    /// 在 JOIN 结果上应用 $or：并集语义，只执行一次 JOIN 并对结果去重
    fn apply_or_on_join_response(
        &self,
        response: &mut DsqpResponse,
        compound_or: Option<&Value>,
        join_req: &DsqpRequest,
        join_tables: &[String],
    ) -> PksResult<()> {
        let Some(or_val) = compound_or else {
            return Ok(());
        };
        let Some(items) = or_val.as_array() else {
            return Ok(());
        };

        // B9: 只执行一次 JOIN，而非每个 $or 条件组都重新 JOIN
        let or_join_response = self.execute_select_joined(join_req, join_tables)?;

        // B23: 使用结构化行键去重，避免 Debug 字符串指纹碰撞和字段顺序不稳定
        let existing_fps: HashSet<Value> =
            response.data.iter().map(Self::canonical_row_key).collect();

        // 解析所有 $or 条件组
        let or_conditions: Vec<_> = items
            .iter()
            .map(Self::parse_compound_conditions_from_value)
            .collect();

        // 遍历 JOIN 结果一次，对每行检查是否匹配任一 $or 条件组
        let mut seen_fps: HashSet<Value> = HashSet::new();
        for row in or_join_response.data {
            let fp = Self::canonical_row_key(&row);
            if existing_fps.contains(&fp) || seen_fps.contains(&fp) {
                continue;
            }
            // 匹配任一 $or 条件组即可
            if or_conditions
                .iter()
                .any(|cond| Self::data_row_matches_conditions(&row, cond))
            {
                seen_fps.insert(fp);
                response.data.push(row);
            }
        }
        Ok(())
    }

    /// 按请求的 order_by 对 JOIN 结果排序；支持数值/字符串与缺失字段排末尾语义
    /// + NULLS FIRST/LAST（2026-09-08 DuckDB topn 语料）
    fn sort_join_response(response: &mut DsqpResponse, req: &DsqpRequest) {
        if req.order_by.is_empty() {
            return;
        }
        // P2x 修复（多键优先级倒置）：原实现逐键独立 sort_by（稳定排序）——最后
        // 一个键成为主排序键，前面的键只作平局裁决（ORDER BY a,b 实际按 b 排）。
        // 改为单比较器内按序逐键比较，首个非 Equal 即返回（与 select_postprocess
        // 的 apply_sorting 同构）。
        response.data.sort_by(|a, b| {
            for order in &req.order_by {
                let cmp = Self::compare_join_order_values(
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

    /// 比较两行在指定字段上的顺序：数值优先，其次字符串，再考虑缺失字段和 NULL 值。
    /// nulls_first 语义同 select_postprocess 的 compact_value_opt_cmp_with_nulls
    /// （2026-09-09 对齐后真等价：默认 NULL 当最大值，显式位次为绝对位次不随 desc 翻转）。
    fn compare_join_order_values(
        a: &HashMap<String, Value>,
        b: &HashMap<String, Value>,
        field: &str,
        desc: bool,
        nulls_first: Option<bool>,
    ) -> std::cmp::Ordering {
        let va = a.get(field);
        let vb = b.get(field);
        let is_null = |v: Option<&Value>| v.is_none_or(|x| x.is_null());
        match (is_null(va), is_null(vb)) {
            (true, true) => std::cmp::Ordering::Equal,
            // 🔴 DuckDB topn 语料实锤（2026-09-08）：此前 nulls 位次硬编码（缺失排末尾），
            // NULLS FIRST/LAST 子句被静默丢弃。显式指定位次不随 desc 翻转。
            (true, false) => match nulls_first {
                Some(true) => std::cmp::Ordering::Less,
                Some(false) => std::cmp::Ordering::Greater,
                // 注释撒谎清扫裁决（2026-09-09）：引擎统一默认 = NULL 当最大值
                // （ASC 排后 / DESC 排前，Postgres/DuckDB 风格）——与 select_postprocess
                // 的 compact_value_opt_cmp_with_nulls 及 single_table 的 null_order 对齐。
                // 原实现方向相反（NULL 当最小值），是三处排序中唯一异类（B16 疑点终裁）。
                None => {
                    if desc {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                }
            },
            (false, true) => match nulls_first {
                Some(true) => std::cmp::Ordering::Greater,
                Some(false) => std::cmp::Ordering::Less,
                None => {
                    if desc {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Less
                    }
                }
            },
            (false, false) => {
                let (va_val, vb_val) = (va.unwrap(), vb.unwrap());
                if let (Some(na), Some(nb)) = (va_val.as_f64(), vb_val.as_f64()) {
                    let cmp = na.total_cmp(&nb);
                    return if desc { cmp.reverse() } else { cmp };
                }
                if let (Some(sa), Some(sb)) = (va_val.as_str(), vb_val.as_str()) {
                    let cmp = sa.cmp(sb);
                    return if desc { cmp.reverse() } else { cmp };
                }
                // 真_bug #7（2026-09-09）：list 值排序——此前落 Equal 平局，
                // 接 select_postprocess 的元素级语义比较（与 DSQP 路径对齐）。
                let cmp = crate::select_postprocess::json_value_semantic_cmp(va_val, vb_val);
                return if desc { cmp.reverse() } else { cmp };
            }
        }
    }

    /// 按 offset/limit 对 JOIN 结果分页（limit 缺省取 max_limit）
    fn paginate_join_response(response: &mut DsqpResponse, req: &DsqpRequest, max_limit: u64) {
        let offset = req.pagination.as_ref().map(|p| p.offset).unwrap_or(0) as usize;
        let limit = req
            .pagination
            .as_ref()
            .map(|p| p.limit)
            .unwrap_or(max_limit) as usize;
        let data = std::mem::take(&mut response.data);
        response.data = data.into_iter().skip(offset).take(limit).collect();
    }

    /// 对 JOIN 结果应用字段隐藏/脱敏策略
    fn apply_join_field_security(&self, response: &mut DsqpResponse, req: &DsqpRequest) {
        let security = super::super::field_security::FieldSecurity::from_table(
            &req.table,
            &req.sensitive,
            &self.entity_graph,
        );
        let data = std::mem::take(&mut response.data);
        response.data = data
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .filter_map(|(k, v)| security.apply(&k, &v).map(|secured| (k, secured)))
                    .collect()
            })
            .collect();
    }

    fn canonical_row_key(row: &HashMap<String, Value>) -> Value {
        let ordered: BTreeMap<_, _> = row.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let object: Map<String, Value> = ordered.into_iter().collect();
        Value::Object(object)
    }
}

#[cfg(test)]
#[path = "join_tests.rs"]
mod tests;
