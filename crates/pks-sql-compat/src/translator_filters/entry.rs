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
            // 等值用裸值、范围/集合算子用对象；同字段多条件合并见 merge_filter。
            merge_filter(&field, &op_str, value, filters)?;
        }

        // `col IN (v1, v2, …)`：转译为 DSQP `{"$in": [v1, v2, …]}` 集合过滤，
        // 可命中二级索引下推（sql_index::probe 的 $in 候选键并集展开）。
        // `col NOT IN (…)`：转译为 DSQP `{"$nin": […]}`——DSQP 协议解析层（object_ops.rs）
        // 已把 `$nin` 解析为 `FilterOp::Nin`（行匹配 `!values.contains(val)`），且校验层
        // （dispatch_validate）已放行 `$nin`，故可真实现（非语法吞掉）。单键索引下推
        // 由 sql_index::probe 支持（$nin = 全键集 − $in 命中集）。
        // - 左侧须为列引用；任一元素非常量（NULL/子查询/函数）或含 MySQL 二进制族字面量
        //   → 交 DataFusion（与 WHERE 等值同口径，避免二进制串相等语义路径回归）。
        Expr::InList {
            expr,
            list,
            negated,
            ..
        } => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of IN is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            let mut values: Vec<serde_json::Value> = Vec::with_capacity(list.len());
            for item in list {
                if is_binary_family_literal(item) {
                    return Err(pks_common::i18n::msg(
                        "IN list contains a MySQL binary-family literal, falling back to DataFusion",
                        &[],
                    ));
                }
                match extract_expr_value(item)? {
                    Some(v) => values.push(v),
                    None => {
                        return Err(pks_common::i18n::msg(
                            "IN list contains a non-constant value, falling back to DataFusion",
                            &[],
                        ));
                    }
                }
            }
            // NOT IN → $nin；IN → $in。merge_filter 按算子产出对象过滤，
            // 同字段范围∩$in/$nin 的合并约束与 $gt/$lte 同口径。
            let op = if *negated { "$nin" } else { "$in" };
            merge_filter(&field, op, json!(values), filters)?;
        }

        Expr::Nested(e) => {
            translate_expr_to_filters(e, filters)?;
        }

        // `col IS NULL` → DSQP `{"$is_null": true}`。行级求值器（filter_rows /
        // eval_filter_op）已原生支持 FilterOp::IsNull；DSQP 解析层 parse_filter 与
        // 校验层 dispatch_validate 均已放行 $is_null，故可真实现（不再回退 DataFusion）。
        // 左侧须为列引用，否则交 DataFusion（与等值/IN 同口径）。
        Expr::IsNull(expr) => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of IS NULL is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            merge_filter(&field, "$is_null", json!(true), filters)?;
        }

        // `col IS NOT NULL` → DSQP `{"$is_null": false}`（行级求值为 !v.is_null()）。
        // 注意：不能用 $exists:true（其语义恒为「匹配所有行」，会错误包含 NULL 行），
        // 必须用 $is_null:false 才得到「非空」语义。
        Expr::IsNotNull(expr) => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of IS NOT NULL is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            merge_filter(&field, "$is_null", json!(false), filters)?;
        }

        // `col LIKE 'pat'` / `col NOT LIKE 'pat'` → DSQP `{"$like": "pat"}` /
        // `{"$not_like": "pat"}`。行级求值用 wildcard_match（% 任意序列 / _ 单字符，
        // 与 SQL LIKE 通配语义一致）；DSQP 解析层与校验层已放行 $like/$not_like。
        // pattern 须为常量字符串字面量（extract_expr_value 取字符串），含 ESCAPE 子句或
        // 非常量（列引用/函数）则交 DataFusion——DSQP $like 不消费 ESCAPE 转义，强行
        // 翻译会让 `LIKE 'a!%' ESCAPE '!'` 误把 % 当通配，故安全回退。
        Expr::Like {
            negated,
            expr,
            pattern,
            escape_char,
            ..
        } => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of LIKE is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            if escape_char.is_some() {
                return Err(pks_common::i18n::msg(
                    "LIKE with ESCAPE clause is not supported in DSQP filter translation, falling back to DataFusion",
                    &[],
                ));
            }
            let pat = match extract_expr_value(pattern)? {
                Some(serde_json::Value::String(s)) => s,
                _ => {
                    return Err(pks_common::i18n::msg(
                        "LIKE pattern must be a constant string literal, falling back to DataFusion",
                        &[],
                    ));
                }
            };
            let op = if *negated { "$not_like" } else { "$like" };
            merge_filter(&field, op, json!(pat), filters)?;
        }

        // 不支持的 WHERE 表达式（其它函数 / 子查询 / ILike / SimilarTo 等）：返回 Err，
        // 让上层 translate 失败 → router 兜底到 DataFusion。
        // （IS NULL / IS NOT NULL / LIKE / NOT LIKE 现已直译；此前是 `_ => {}` 静默丢弃，
        //  导致这些过滤被忽略、错误返回全表。）
        _ => {
            return Err(pks_common::i18n::msg(
                "unsupported WHERE expression (functions, subqueries, ILike, SimilarTo, etc.), falling back to DataFusion",
                &[],
            ));
        }
    }
    Ok(())
}

/// 将单字段条件合并进 `filters`（处理裸值 `$eq` 与对象算子的并存约束）。
///
/// - `op_str == "$eq"`：等值裸值；其余（范围/`$in` 等）用对象包裹 `{op_str: value}`。
/// - 同字段范围∩范围：对象内按键合并（`{col: {"$gte": 0, "$lte": 7}}`）。
/// - 涉及 `$eq`（裸值）与任何其他条件的组合：不可并存，交 DataFusion。
/// - 重复同一算子（如 `col <= 7 AND col <= 9`）：语义依赖求值顺序，交 DataFusion。
/// 该约束同样适用于 `IN` 转译出的 `$in`（见 `translate_plain_expr` 的 `Expr::InList` 臂）。
fn merge_filter(
    field: &str,
    op_str: &str,
    value: serde_json::Value,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    // 注意：DSQP filter 解析器（protocol::parse_filter / PaxBackend）**不识别 `$eq`**——
    // 等值必须用**裸值** `{field: val}`；范围/集合算子（$gt/$gte/$lt/$lte/$ne/$in）用对象形式。
    // value 在调用方保证为 Some（NULL/非常量 → 已 Err 交 DataFusion）。
    let existing = filters.get(field);
    match (op_str == "$eq", existing) {
        // 字段无条件：$eq 用裸值，其余开对象
        (true, None) => {
            filters.insert(field.to_string(), value);
        }
        (false, None) => {
            filters.insert(field.to_string(), json!({ op_str.to_string(): value }));
        }
        // 已有裸值（$eq）再叠加任何条件，或已有对象再叠加 $eq → 交 DataFusion
        (true, Some(_)) => {
            return Err(pks_common::i18n::msg(
                "field {0} repeats $eq or combines $eq with a range condition, not mergeable in DSQP filter syntax, falling back to DataFusion",
                &[field],
            ));
        }
        (false, Some(serde_json::Value::Object(obj))) if obj.contains_key(op_str) => {
            return Err(pks_common::i18n::msg(
                "field {0} repeats operator {1}, semantics depend on evaluation order, falling back to DataFusion",
                &[field, op_str],
            ));
        }
        (false, Some(serde_json::Value::Object(_))) => {
            let entry = filters.get_mut(field).expect("刚查过");
            if let Some(obj) = entry.as_object_mut() {
                obj.insert(op_str.to_string(), value);
            }
        }
        // 已有裸值（$eq）+ 范围/集合条件 → 交 DataFusion（裸值与对象无法并存）
        (false, Some(_)) => {
            return Err(pks_common::i18n::msg(
                "field {0} combines a bare $eq value with a range condition, not mergeable in DSQP filter syntax, falling back to DataFusion",
                &[field],
            ));
        }
    }
    Ok(())
}
