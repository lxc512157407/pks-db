use super::*;
use crate::translator_filters::{extract_column_name, extract_filters_from_query};
/// 转译 SELECT
pub(crate) fn translate_select(query: Query) -> Result<DsqpRequest, String> {
    // 提取表名
    let table_name = crate::sql_compat::parser::extract_table_from_body(&query.body)
        .ok_or("cannot extract table name from SELECT")?;

    // 提取字段
    let fields = extract_projection(&query.body, &table_name)?;

    // 🔴 SLT random/aggregates 实锤（2026-09-11）：DSQP 行模型是
    // HashMap<String, Value>——键天然去重，`SELECT col1, col1` 的第二个
    // col1 在出口被吞（期望 2 列只出 1 列）。重复列投影必须交 DataFusion。
    if let Some(cols) = fields.get(&table_name) {
        let uniq = cols.iter().collect::<std::collections::HashSet<_>>();
        if cols.len() != uniq.len() {
            return Err(pks_common::i18n::msg(
                "projection contains duplicate column names, inexpressible in the DSQP row model (key dedup), falling back to DataFusion",
                &[],
            ));
        }
    }

    // 转译 WHERE 条件为 filters
    let filters = extract_filters_from_query(&query)?;

    // 提取分页 + ORDER BY
    let pagination = extract_pagination(&query);
    let order_by = extract_order_by(&query);
    // 🔴 SLT orderby_nosort 实锤：ORDER BY 项解析不了（序号映射失败/表达式键）时
    // extract_order_by 返回空 Vec——但原 SQL 带排序，空 order_by 会被当"无排序"
    // 执行（静默错序）。此处必须拒绝 DSQP 交 DataFusion（排序语义保真）。
    let has_order_by = query
        .order_by
        .as_ref()
        .is_some_and(|ob| matches!(&ob.kind, sqlparser::ast::OrderByKind::Expressions(e) if !e.is_empty()));
    if has_order_by && order_by.is_empty() {
        return Err(pks_common::i18n::msg(
            "ORDER BY key cannot be translated (ordinal/expression form), falling back to DataFusion",
            &[],
        ));
    }

    // 🔴 DISTINCT 去重：DSQP 行模型（HashMap 键天然去重）不等于 SQL DISTINCT 语义，
    // 且多列/表达式去重无法表达。静默忽略会返回错误（非去重）结果，故拒绝 DSQP
    // 交 DataFusion（保真去重语义）。
    let is_distinct = matches!(*query.body, SetExpr::Select(ref s) if s.distinct.is_some());
    if is_distinct {
        return Err(pks_common::i18n::msg(
            "SELECT DISTINCT requires deduplication semantics not expressible in the DSQP row model, falling back to DataFusion",
            &[],
        ));
    }

    // CTE（WITH ...）：DSQP 无递归/临时关系，交 DataFusion。
    if query.with.is_some() {
        return Err(pks_common::i18n::msg(
            "WITH / CTE is not supported in the DSQP translation path, falling back to DataFusion",
            &[],
        ));
    }

    Ok(DsqpRequest {
        operation: DsqpOperation::Select,
        table: table_name,
        filters,
        fields,
        pagination,
        order_by,
        ..Default::default()
    })
}

/// 提取字段列表
///
/// 执行器按 `req.fields.get(&req.table)` 取投影列（见 executor/select.rs fetch_rows），
/// 故投影必须以**表名**为 key，而非字面量 "select"（否则执行器把 "select" 当成关联表名，
/// 触发「找不到关联路径」错误）。
fn extract_projection(
    body: &SetExpr,
    table_name: &str,
) -> Result<HashMap<String, Vec<String>>, String> {
    match body {
        SetExpr::Select(select) => {
            let mut fields = HashMap::new();
            let field_names: Vec<String> = select
                .projection
                .iter()
                .map(|item| match item {
                    sqlparser::ast::SelectItem::UnnamedExpr(expr) => Ok(extract_column_name(expr)),
                    sqlparser::ast::SelectItem::ExprWithAlias { expr, alias } => {
                        // 🔴 2026-09-11 彻底修复：任何别名投影（显式 AS 或隐式 col col）
                        // 都无法在 DSQP 下推中正确处理。根因：
                        // - translator 下推送存储层原列名
                        // - runner 输出时按投影名找行键，别名键不存在
                        // - 即使 col==alias（隐式别名如 `col1 col1`），输出列名也是别名
                        //   而非原列名，导致值对不上（random/aggregates 17 条 mismatch）。
                        // 解决方案：所有 ExprWithAlias 一律拒绝 DSQP，整体交 DataFusion。
                        let col = extract_column_name(expr);
                        let origin = if col.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", pks_common::i18n::msg("(source column {0})", &[&col]))
                        };
                        Err(pks_common::i18n::msg(
                            "projection alias {0}{1}, DSQP row keys carry no alias semantics, falling back to DataFusion",
                            &[&alias.value, &origin],
                        ))
                    }
                    sqlparser::ast::SelectItem::ExprWithAliases { .. } => {
                        // 多个别名的情况，暂时返回空字符串
                        Ok("".to_string())
                    }
                    sqlparser::ast::SelectItem::QualifiedWildcard(_, _) => Ok("*".to_string()),
                    sqlparser::ast::SelectItem::Wildcard(_) => Ok("*".to_string()),
                })
                .collect::<Result<Vec<_>, _>>()?;

            // 仅当含具体列名时下推投影；纯 `SELECT *`（只含通配符）留空 fields →
            // 执行器走全表扫（execute_filtered_scan），避免 scan_projected 把 "*" 当列名查不到而返回空。
            let has_real_cols = field_names.iter().any(|f| f != "*");
            if has_real_cols {
                let cols: Vec<String> = field_names.into_iter().filter(|f| f != "*").collect();
                fields.insert(table_name.to_string(), cols);
            }

            Ok(fields)
        }
        _ => {
            let mut fields = HashMap::new();
            fields.insert(table_name.to_string(), vec!["*".to_string()]);
            Ok(fields)
        }
    }
}

/// 提取分页信息（LIMIT / OFFSET）
fn extract_pagination(query: &Query) -> Option<Pagination> {
    let lc = query.limit_clause.as_ref()?;
    let sqlparser::ast::LimitClause::LimitOffset { limit, offset, .. } = lc else {
        return None;
    };
    let has_limit = limit.is_some();
    let has_offset = offset.is_some();
    if !has_limit && !has_offset {
        return None;
    }
    let limit_val = limit
        .as_ref()
        .and_then(expr_to_u64)
        .unwrap_or(OFFSET_ONLY_LIMIT) // 仅 OFFSET：兜底对齐 executor 部署门
        .min(MAX_LIMIT);
    let offset_val = offset
        .as_ref()
        .and_then(|o| expr_to_u64(&o.value))
        .unwrap_or(0);
    Some(Pagination {
        limit: limit_val,
        offset: offset_val,
    })
}

/// 提取 ORDER BY 列表
fn extract_order_by(query: &Query) -> Vec<OrderBy> {
    let Some(ob) = &query.order_by else {
        return Vec::new();
    };
    let sqlparser::ast::OrderByKind::Expressions(exprs) = &ob.kind else {
        return Vec::new(); // ORDER BY ALL 不支持
    };
    // 🔴 SLT index/orderby_nosort 实锤（2026-09-05）：`ORDER BY 1 DESC`（投影序号
    // 形态）此前 `extract_column_name` 对序号返回空串 → `filter_map` **静默丢弃
    // 排序键** → DSQP 返回扫描序（错误顺序）。序号需映射回投影列名；映射不了
    // 的（星号投影/越界/表达式）保正确性优先：返回 None 让外层整条 SQL 拒绝
    // DSQP → 交 DataFusion（它能正确解析序号）。
    let proj_names: Option<Vec<String>> = match &*query.body {
        sqlparser::ast::SetExpr::Select(select) => {
            let names: Vec<Option<String>> = select
                .projection
                .iter()
                .map(|item| match item {
                    sqlparser::ast::SelectItem::UnnamedExpr(e) => {
                        let n = extract_column_name(e);
                        if n.is_empty() { None } else { Some(n) }
                    }
                    sqlparser::ast::SelectItem::ExprWithAlias { alias, .. } => {
                        Some(alias.value.clone())
                    }
                    // 星号/多别名 → 序号无法映射列名
                    _ => None,
                })
                .collect();
            if names.iter().all(Option::is_some) {
                Some(names.into_iter().map(Option::unwrap).collect())
            } else {
                None
            }
        }
        _ => None,
    };
    let mut out: Vec<OrderBy> = Vec::new();
    for obe in exprs {
        // 序号形态：ORDER BY 1 → 投影第 1 列
        let field = if let Some(n) = expr_to_u64(&obe.expr) {
            let Some(names) = &proj_names else {
                return Vec::new(); // 序号无法映射（星号/表达式投影）→ 放弃 DSQP
            };
            let Some(name) = names.get((n as usize).saturating_sub(1)) else {
                return Vec::new(); // 序号越界 → 放弃 DSQP
            };
            if (n as usize) < 1 || (n as usize) > names.len() {
                return Vec::new();
            }
            name.clone()
        } else {
            let f = extract_column_name(&obe.expr);
            if f.is_empty() || f == "*" {
                return Vec::new(); // 解析不了的 ORDER BY 项 → 放弃 DSQP（原静默丢弃会错序）
            }
            f
        };
        let direction = match obe.options.asc {
            Some(false) => SortDirection::Desc,
            _ => SortDirection::Asc, // Some(true) 或 None（默认）→ Asc
        };
        // 🔴 DuckDB topn 语料实锤（2026-09-08）：此前忽略 NULLS FIRST/LAST 子句
        // → DSQP 返回 nulls last（硬编码），与用户显式指定相悖。提取 nulls_first
        // 字段并传递到排序执行层。
        let nulls_first = obe.options.nulls_first;
        out.push(OrderBy { field, direction, nulls_first });
    }
    out
}

/// Expr → u64（仅字面量数字；其它返回 None）
fn expr_to_u64(expr: &Expr) -> Option<u64> {
    if let Expr::Value(v) = expr
        && let Value::Number(n, _) = &v.value
    {
        return n.parse::<u64>().ok();
    }
    None
}
