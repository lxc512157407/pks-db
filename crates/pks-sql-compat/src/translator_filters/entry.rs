use super::*;
pub fn extract_filters_from_query(
    query: &sqlparser::ast::Query,
) -> Result<HashMap<String, serde_json::Value>, String> {
    match &*query.body {
        sqlparser::ast::SetExpr::Select(select) => {
            if let Some(selection) = &select.selection {
                extract_filters_from_expr(selection)
            } else {
                Ok(HashMap::new())
            }
        }
        _ => Ok(HashMap::new()),
    }
}

/// 从表达式中提取过滤器
pub fn extract_filters_from_expr(
    expr: &Expr,
) -> Result<HashMap<String, serde_json::Value>, String> {
    const MAX_EXPR_DEPTH: usize = 100;
    if expr_depth(expr) > MAX_EXPR_DEPTH {
        return Err(pks_common::i18n::msg(
            "WHERE expression nested too deep (>{0}), falling back to DataFusion",
            &[&MAX_EXPR_DEPTH.to_string()],
        ));
    }
    let mut filters = HashMap::new();
    translate_expr_to_filters(expr, &mut filters)?;
    Ok(filters)
}

/// 计算表达式递归深度
pub(crate) fn expr_depth(expr: &Expr) -> usize {
    match expr {
        Expr::BinaryOp { left, right, .. } => {
            1 + std::cmp::max(expr_depth(left), expr_depth(right))
        }
        Expr::UnaryOp { expr, .. } => 1 + expr_depth(expr),
        Expr::Nested(e) => 1 + expr_depth(e),
        _ => 1,
    }
}

/// 递归转译表达式为 filters
pub fn translate_expr_to_filters(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    match expr {
        // 逻辑运算 AND：必须先于通用 BinaryOp 层匹配，否则会被下面的比较臂吞掉。
        Expr::BinaryOp {
            op: BinaryOperator::And,
            left,
            right,
        } => {
            translate_expr_to_filters(left, filters)?;
            translate_expr_to_filters(right, filters)?;
        }

        // v5.0: PostGIS 空间表达式（ST_* 函数 && <@ 操作符）优先识别
        _ => {
            // 先尝试空间转译，成功则跳过后续分支
            let handled = crate::spatial_functions::try_translate_spatial_expr(expr, filters)?;
            if handled {
                return Ok(());
            }
            // 非空间表达式，走原有逻辑
            translate_plain_expr(expr, filters)?;
        }
    }
    Ok(())
}

/// 处理普通（非空间）二元比较表达式。
pub(crate) fn translate_plain_expr(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    match expr {
        // 二元比较：age > 18
        Expr::BinaryOp { left, op, right } => {
            let field = extract_column_name(left);
            // 非列表达式（常量/一元包裹）返回空串 → 空字段过滤器会被 DSQP 忽略 → 返回全表。
            // 交 DataFusion 处理（正确处理 WHERE 子句）。
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            let (op_str, value) = extract_binary_op_filter(op, right)?;

            // 注意：DSQP filter 解析器（protocol::parse_filter / PaxBackend）**不识别 `$eq`**——
            // 等值必须用**裸值** `{field: val}`；范围算子（$gt/$gte/$lt/$lte/$ne）用对象形式。
            // value 在 extract_binary_op_filter 中保证为 Some（NULL/非常量 → Err → DataFusion）。
            //
            // 同字段多条件合并规则（SLT between/1 实锤的正确性 bug 修复）：
            // - 范围∩范围：对象内按键合并（`{col: {"$gte": 0, "$lte": 7}}`）——DSQP 原生支持；
            // - 涉及 `$eq`（裸值）与任何其他条件的组合：**交 DataFusion**（裸值与对象无法
            //   在 DSQP filter 语法里并存；此前 `$eq` insert 会静默覆盖已有范围条件、
            //   或被后续范围条件覆盖，`col3 = 9 AND col3 <= 7` 只剩单边 → 错误返回行）。
            let existing = filters.get(&field);
            match (op_str == "$eq", existing) {
                // 字段无条件：$eq 用裸值，其余开对象
                (true, None) => {
                    filters.insert(field, value);
                }
                (false, None) => {
                    filters.insert(field, json!({ op_str.clone(): value }));
                }
                // 已有裸值（$eq）再叠加任何条件，或已有对象再叠加 $eq → 交 DataFusion
                (true, Some(_)) => {
                    return Err(pks_common::i18n::msg(
                        "field {0} repeats $eq or combines $eq with a range condition, not mergeable in DSQP filter syntax, falling back to DataFusion",
                        &[&field],
                    ));
                }
                (false, Some(serde_json::Value::Object(obj))) if obj.contains_key(&op_str) => {
                    return Err(pks_common::i18n::msg(
                        "field {0} repeats operator {1}, semantics depend on evaluation order, falling back to DataFusion",
                        &[&field, &op_str],
                    ));
                }
                (false, Some(serde_json::Value::Object(_))) => {
                    let entry = filters.get_mut(&field).expect("刚查过");
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert(op_str, value);
                    }
                }
                // 已有裸值（$eq）+ 范围条件 → 交 DataFusion（裸值与对象无法并存）
                (false, Some(_)) => {
                    return Err(pks_common::i18n::msg(
                        "field {0} combines a bare $eq value with a range condition, not mergeable in DSQP filter syntax, falling back to DataFusion",
                        &[&field],
                    ));
                }
            }
        }

        Expr::Nested(e) => {
            translate_expr_to_filters(e, filters)?;
        }

        // 不支持的 WHERE 表达式（IN 列表 / IS NULL / LIKE / NOT / 函数 等）：返回 Err，
        // 让上层 translate 失败 → router 兜底到 DataFusion。
        // （此前是 `_ => {}` 静默丢弃，导致这些过滤被忽略、错误返回全表。）
        _ => {
            return Err(pks_common::i18n::msg(
                "unsupported WHERE expression (IN/IS NULL/LIKE/functions, etc.), falling back to DataFusion",
                &[],
            ));
        }
    }
    Ok(())
}
