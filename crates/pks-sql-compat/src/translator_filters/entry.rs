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
    let frag = translate_expr_to_fragment(expr)?;
    let map = match frag {
        serde_json::Value::Object(m) => m.into_iter().collect(),
        _ => HashMap::new(),
    };
    Ok(map)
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

/// SQL `NOT` 的叶子取反（plan62 F-05 三值逻辑修复）：
/// 可取反形态返回取反后的表达式（德摩根下推到叶子），否则 None（调用方
/// 维持 `$not` 直译）。德摩根定律 + 互补比较算子对 NULL 行同为 UNKNOWN，
/// 求假排除——三值语义自动补偿。
/// - NOT (a op k) → a <op'> k（op' = 互补比较）
/// - NOT (a IN l) → a NOT IN l；NOT (a LIKE p) → a NOT LIKE p（同 ILIKE）
/// - NOT (a BETWEEN lo AND hi) → a NOT BETWEEN lo AND hi
/// - NOT (a AND b) → NOT a OR NOT b；NOT (a OR b) → NOT a AND NOT b（递归）
/// - NOT (a IS NULL) → a IS NOT NULL（互换）
/// - NOT (a SIMILAR TO p) → a NOT SIMILAR TO p
fn negate_expr_leaf(expr: &Expr) -> Option<Expr> {
    use sqlparser::ast::{BinaryOperator as BO, UnaryOperator as UO};
    match expr {
        Expr::Nested(e) => negate_expr_leaf(e),
        Expr::BinaryOp { op, left, right } => {
            let complement = match op {
                BO::Eq => BO::NotEq,
                BO::NotEq => BO::Eq,
                BO::Lt => BO::GtEq,
                BO::GtEq => BO::Lt,
                BO::Gt => BO::LtEq,
                BO::LtEq => BO::Gt,
                _ => return None,
            };
            Some(Expr::BinaryOp {
                op: complement,
                left: Box::new(left.as_ref().clone()),
                right: Box::new(right.as_ref().clone()),
            })
        }
        Expr::InList {
            expr: inner,
            list,
            negated,
        } => Some(Expr::InList {
            expr: inner.clone(),
            list: list.clone(),
            negated: !negated,
        }),
        Expr::Like {
            negated,
            any,
            expr: inner,
            pattern,
            escape_char,
        } => Some(Expr::Like {
            negated: !negated,
            any: *any,
            expr: inner.clone(),
            pattern: pattern.clone(),
            escape_char: escape_char.clone(),
        }),
        Expr::ILike {
            negated,
            any,
            expr: inner,
            pattern,
            escape_char,
        } => Some(Expr::ILike {
            negated: !negated,
            any: *any,
            expr: inner.clone(),
            pattern: pattern.clone(),
            escape_char: escape_char.clone(),
        }),
        Expr::SimilarTo {
            negated,
            expr: inner,
            pattern,
            escape_char,
        } => Some(Expr::SimilarTo {
            negated: !negated,
            expr: inner.clone(),
            pattern: pattern.clone(),
            escape_char: escape_char.clone(),
        }),
        Expr::Between {
            expr: inner,
            negated,
            low,
            high,
        } => Some(Expr::Between {
            expr: inner.clone(),
            negated: !negated,
            low: low.clone(),
            high: high.clone(),
        }),
        Expr::IsNull(inner) => Some(Expr::IsNotNull(inner.clone())),
        Expr::IsNotNull(inner) => Some(Expr::IsNull(inner.clone())),
        // AND/OR 组合**不做德摩根下推**（plan62 F-05 等价对拍实锤）：
        // SQL 三值逻辑下 NOT(A AND B) ≠ NOT A OR NOT B——NULL 参与时左侧
        // UNKNOWN→UNKNOWN（排除），右侧 NOT UNKNOWN OR NOT FALSE = UNKNOWN OR
        // TRUE = TRUE（放行），语义分裂。且引擎 $not 为 Mongo 风格（NULL 视为
        // 不满足，取反放行），与 SQL NOT UNKNOWN = UNKNOWN 相悖。组合形态
        // 返回 None → 调用方维持 $not 直译；$not 仍不保真（NULL 行放行 vs
        // SQL 排除），故调用方对 AND/OR 组合**整体回退 DataFusion**（见
        // translate_expr_to_fragment 的 UnaryOp 臂）。
        Expr::BinaryOp {
            op: BO::And | BO::Or,
            ..
        } => None,
        Expr::UnaryOp {
            op: UO::Not,
            expr: inner,
        } => Some((**inner).clone()), // NOT NOT a ≡ a
        _ => None,
    }
}

/// 递归转译 WHERE 表达式为 filter 片段（JSON 对象）。
///
/// 与旧版 `translate_expr_to_filters`（`&mut HashMap` 平铺合并）不同，本函数返回一棵
/// filter 片段，使跨字段的逻辑组合（`OR` / `NOT` / `NOT BETWEEN` / `NOT SIMILAR TO`）
/// 能原生表达为顶层逻辑键 `$or` / `$not`（filter_rows / eval_filter_op_logical 已支持）。
/// 平铺（单字段）片段与旧版逐字段 HashMap 等价，下游 `extract_filters_from_*` 会再转回
/// `HashMap<String, Value>`，调用方（translate_select / translate_dml）零改动。
pub fn translate_expr_to_fragment(
    expr: &Expr,
) -> Result<serde_json::Value, String> {
    match expr {
        // 逻辑 AND：先合并左右两个片段（同字段算子按 AND 合并）。
        Expr::BinaryOp {
            op: sqlparser::ast::BinaryOperator::And,
            left,
            right,
        } => {
            let l = translate_expr_to_fragment(left)?;
            let r = translate_expr_to_fragment(right)?;
            // 🔴 SQL AND × OR 组合禁直译（SLT 全量实锤，2026-10-04）：
            // 合并产物若为「平铺字段键 + 顶层 $or 并存」（`A AND (B OR C)`），
            // DSQP 执行面（compound 层）对 $or 的既定语义是**并集**
            // （B9/B23 契约：父级过滤 ∪ or 匹配，or_union/join_e2e_cov
            // 测试锚定）——而 SQL AND 是**交集**。直译即值错（SLT
            // `col1<56 AND (... OR ...)` 返回全表 10 行 vs 期望 0 行实锤）。
            // fail-closed 拒绝，交 DataFusion 执行（正确性优先；DSQP 直连
            // 协议契约不动）。注意只拦 `$or`——`$not/$nor` 在执行层是
            // 排除语义（`A AND NOT B` = 基础集减 B，正确），放行直译。
            let has_flat_field_key = |v: &serde_json::Value| {
                v.as_object()
                    .is_some_and(|m| m.keys().any(|k| !k.starts_with('$')))
            };
            let has_or_key = |v: &serde_json::Value| {
                v.as_object().is_some_and(|m| m.contains_key("$or"))
            };
            if (has_flat_field_key(&l) && has_or_key(&r))
                || (has_flat_field_key(&r) && has_or_key(&l))
            {
                return Err(pks_common::i18n::msg(
                    "AND combined with OR at top level cannot be translated to DSQP compound filters (DSQP $or is union-semantics by contract); falling back to DataFusion",
                    &[],
                ));
            }
            merge_fragments(l, r)
        }

        // 逻辑 OR：生成顶层 `$or` 片段（分支间为 OR，分支内多字段为 AND）。
        Expr::BinaryOp {
            op: sqlparser::ast::BinaryOperator::Or,
            left,
            right,
        } => {
            let l = translate_expr_to_fragment(left)?;
            let r = translate_expr_to_fragment(right)?;
            Ok(json!({ "$or": [l, r] }))
        }

        // 表达式级 `NOT (expr)`（plan62 F-05 等价对拍实锤的三值逻辑修复）：
        // SQL `NOT (a > k)` 对 NULL 行必须**排除**（NULL > k = UNKNOWN，NOT
        // UNKNOWN = UNKNOWN → 不出行）。引擎 `$not` 是 Mongo 风格（NULL 视为
        // 不满足 → 取反放行，tests.rs:685 锚定），直译即 NULL 行错放。修复：
        // 可取反的叶子比较走**互补算子**（> → <=、= → <>、IN → NOT IN…）——
        // 互补比较算子对 NULL 行同为 UNKNOWN → 求假排除，三值语义自动补偿；
        // NOT IN/NOT LIKE 同理加 `$is_null:false` 护栏。
        // AND/OR 组合**整体回退 DataFusion**：德摩根在三值逻辑下不保真
        // （NOT UNKNOWN ≠ UNKNOWN 的取反），引擎 $not 的 Mongo 语义也与之
        // 相悖——fail-closed 正确性优先。
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not,
            expr,
        } => {
            let is_logical_combo = matches!(
                expr.as_ref(),
                Expr::BinaryOp {
                    op: sqlparser::ast::BinaryOperator::And
                        | sqlparser::ast::BinaryOperator::Or,
                    ..
                }
            );
            if is_logical_combo {
                return Err(pks_common::i18n::msg(
                    "NOT over AND/OR cannot be translated to DSQP filters with SQL three-valued-NULL semantics; falling back to DataFusion",
                    &[],
                ));
            }
            match negate_expr_leaf(expr) {
                Some(negated) => translate_expr_to_fragment(&negated),
                None => {
                    let inner = translate_expr_to_fragment(expr)?;
                    Ok(json!({ "$not": inner }))
                }
            }
        }

        // `col [NOT] BETWEEN lo AND hi`：
        //   正向 → 单字段 `{"col": {"$gte": lo, "$lte": hi}}`（解析层 $gte+$lte 合成 Between）。
        //   负向 → `{"$or": [{"col":{"$lt":lo}}, {"col":{"$gt":hi}}]}`（顶层逻辑键）。
        // 左操作数须为列引用；lo/hi 须为常量（NULL/非常量 → 交 DataFusion）。
        Expr::Between {
            expr,
            negated,
            low,
            high,
        } => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of BETWEEN is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            let lo = match extract_expr_value(low)? {
                Some(v) => v,
                None => {
                    return Err(pks_common::i18n::msg(
                        "BETWEEN lower bound is not a constant value, falling back to DataFusion",
                        &[],
                    ))
                }
            };
            let hi = match extract_expr_value(high)? {
                Some(v) => v,
                None => {
                    return Err(pks_common::i18n::msg(
                        "BETWEEN upper bound is not a constant value, falling back to DataFusion",
                        &[],
                    ))
                }
            };
            if *negated {
                Ok(json!({
                    "$or": [
                        obj_with(field.clone(), json!({"$lt": lo})),
                        obj_with(field.clone(), json!({"$gt": hi}))
                    ]
                }))
            } else {
                Ok(obj_with(field, json!({"$gte": lo, "$lte": hi})))
            }
        }

        // `col [NOT] SIMILAR TO 'pat'`：DSQP `$regex`（SIMILAR TO 为整串锚定匹配，
        // 故把 SQL 通配 `%`→`.*`、`_`→`.` 并包 `^...$`）。含 ESCAPE 子句或非常量
        // pattern → 交 DataFusion。
        Expr::SimilarTo {
            negated,
            expr,
            pattern,
            escape_char,
            ..
        } => {
            if escape_char.is_some() {
                return Err(pks_common::i18n::msg(
                    "SIMILAR TO with ESCAPE clause is not supported in DSQP filter translation, falling back to DataFusion",
                    &[],
                ));
            }
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of SIMILAR TO is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            let pat = match extract_expr_value(pattern)? {
                Some(serde_json::Value::String(s)) => s,
                _ => {
                    return Err(pks_common::i18n::msg(
                        "SIMILAR TO pattern must be a constant string literal, falling back to DataFusion",
                        &[],
                    ))
                }
            };
            let regex = similar_to_to_regex(&pat);
            if *negated {
                Ok(json!({ "$not": obj_with(field, json!({"$regex": regex})) }))
            } else {
                Ok(obj_with(field, json!({"$regex": regex})))
            }
        }

        Expr::Nested(e) => translate_expr_to_fragment(e),

        // 其它：先尝试空间转译（写临时 map），否则走单字段片段翻译器。
        _ => {
            let mut tmp: HashMap<String, serde_json::Value> = HashMap::new();
            if crate::spatial_functions::try_translate_spatial_expr(expr, &mut tmp)? {
                return Ok(serde_json::Value::Object(tmp.into_iter().collect()));
            }
            translate_plain_expr(expr)
        }
    }
}

/// 保持旧公开 API（返回平铺 HashMap），内部委托新的片段翻译器。
pub fn translate_expr_to_filters(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    let frag = translate_expr_to_fragment(expr)?;
    if let serde_json::Value::Object(m) = frag {
        for (k, v) in m {
            filters.insert(k, v);
        }
    }
    Ok(())
}

/// 合并两个 AND 片段（均为 filter 对象）。同字段且均为算子对象时，合并其算子键
/// （如 `{"$gte":0}` + `{"$lte":9}` → `{"$gte":0,"$lte":9}`）；标量 × 算子对象
/// 混合时标量按 `$eq` 归一后并入（plan66 S9：`col IS NOT NULL AND col = TRUE`
/// 此前整条谓词被拒交 DF——路由 pin 实锤 A 侧静默回退）；其余冲突（含重复算子键、
/// 顶层逻辑键碰撞）交 DataFusion。
fn merge_fragments(
    a: serde_json::Value,
    b: serde_json::Value,
) -> Result<serde_json::Value, String> {
    // S9：冲突兜底要原始片段（$and 包裹）；平铺合并只是优化，冲突回退的
    // 语义载体是「AND(a_orig, b_orig)」——与逐步合并结果恒等。
    let a_orig = a.clone();
    let b_orig = b.clone();
    let mut base = match a {
        serde_json::Value::Object(m) => m,
        _ => {
            return Ok(b);
        }
    };
    if let serde_json::Value::Object(bm) = b {
        for (k, v) in bm {
            match base.get(&k) {
                None => {
                    base.insert(k, v);
                }
                Some(av) => match (av, &v) {
                    (serde_json::Value::Object(ao), serde_json::Value::Object(vo)) => {
                        let mut merged = ao.clone();
                        for (kk, vv) in vo {
                            if merged.contains_key(kk) {
                                return Err(pks_common::i18n::msg(
                                    "field {0} repeats operator {1} in AND, semantics depend on evaluation order, falling back to DataFusion",
                                    &[&k, kk],
                                ));
                            }
                            merged.insert(kk.clone(), vv.clone());
                        }
                        base.insert(k, serde_json::Value::Object(merged));
                    }
                    // plan66 S9：标量 × 算子对象混合 → 标量按 $eq 归一后并入
                    // （AND 语义由 parser 的跨类别算子收集合成 AllOf 承载）。
                    // 已存在 $eq（两条等值可能互斥）→ 顶层 $and 兜底。
                    (serde_json::Value::Object(ao), scalar) => {
                        let mut merged = ao.clone();
                        if merged.contains_key("$eq") {
                            return Ok(json!({ "$and": [a_orig, b_orig] }));
                        }
                        merged.insert("$eq".to_string(), scalar.clone());
                        base.insert(k, serde_json::Value::Object(merged));
                    }
                    (scalar, serde_json::Value::Object(vo)) => {
                        let mut merged = vo.clone();
                        if merged.contains_key("$eq") {
                            return Ok(json!({ "$and": [a_orig, b_orig] }));
                        }
                        merged.insert("$eq".to_string(), scalar.clone());
                        base.insert(k, serde_json::Value::Object(merged));
                    }
                    // 标量 × 标量（同字段两条等值，如 `f1 = TRUE AND f1 = FALSE`，
                    // 路由 pin 实锤）：相同值 → AND 幂等保留一条；不同值 → 恒假
                    // 谓词，但同一字段键无法并列两个 $eq——顶层 $and 表达
                    // （DSQP parser logical `$and` 已支持，eval 为分支交集）。
                    (av_scalar, v_scalar)
                        if !av_scalar.is_object() && !v_scalar.is_object() =>
                    {
                        if av_scalar != v_scalar {
                            return Ok(json!({ "$and": [a_orig, b_orig] }));
                        }
                        // 相等：保留既有值，丢弃重复标量。
                    }
                    _ => {
                        return Err(pks_common::i18n::msg(
                            "conflicting filter on field {0}, falling back to DataFusion",
                            &[&k],
                        ));
                    }
                },
            }
        }
    }
    Ok(serde_json::Value::Object(base))
}

/// 构造单字段 filter 片段 `{"field": val}`（避免 `json!` 动态键 `=>` 语法兼容性问题）。
fn obj_with(field: String, val: serde_json::Value) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    m.insert(field, val);
    serde_json::Value::Object(m)
}

/// SQL `SIMILAR TO` 模式 → POSIX 正则近似：整串锚定（`^...$`），`%`→`.*`、`_`→`.`，
/// 其余正则元字符转义。解析层 `$regex` 会在编译期校验，非法模式安全降级为 Eq(Null)。
fn similar_to_to_regex(pat: &str) -> String {
    let mut body = String::with_capacity(pat.len() * 2);
    for c in pat.chars() {
        match c {
            '%' => body.push_str(".*"),
            '_' => body.push('.'),
            c @ ('(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '.' | '*' | '+' | '?' | '|' | '\\') => {
                body.push('\\');
                body.push(c);
            }
            c => body.push(c),
        }
    }
    format!("^{}$", body)
}

/// 处理普通（非空间、单字段）表达式，返回 filter 片段（JSON 对象）。
///
/// 与旧版不同：不再直接写入 `&mut HashMap`，而是构建局部 map 后整体返回，便于
/// `translate_expr_to_fragment` 统一组合（AND/OR/NOT）。各比较臂仍借 `merge_filter`
/// 复用「裸值 $eq / 对象算子 / 同字段范围合并」的既有限制与校验。
pub(crate) fn translate_plain_expr(
    expr: &Expr,
) -> Result<serde_json::Value, String> {
    let mut filters: HashMap<String, serde_json::Value> = HashMap::new();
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
            merge_filter(&field, &op_str, value, &mut filters)?;
        }

        // `col IN (v1, v2, …)`：转译为 DSQP `{"$in": [v1, v2, …]}` 集合过滤，
        // 可命中二级索引下推（sql_index::probe 的 $in 候选键并集展开）。
        // `col NOT IN (…)`：转译为 DSQP `{"$nin": […]}`.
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
            let op = if *negated { "$nin" } else { "$in" };
            merge_filter(&field, op, json!(values), &mut filters)?;
        }

        Expr::Nested(e) => {
            let inner = translate_expr_to_fragment(e)?;
            if let serde_json::Value::Object(m) = inner {
                for (k, v) in m {
                    filters.insert(k, v);
                }
            }
        }

        // `col IS NULL` → DSQP `{"$is_null": true}`。
        Expr::IsNull(expr) => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of IS NULL is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            merge_filter(&field, "$is_null", json!(true), &mut filters)?;
        }

        // `col IS NOT NULL` → DSQP `{"$is_null": false}`（必须用 $is_null:false，
        // 不能用 $exists:true——后者恒匹配所有行，会错误包含 NULL 行）。
        Expr::IsNotNull(expr) => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of IS NOT NULL is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            merge_filter(&field, "$is_null", json!(false), &mut filters)?;
        }

        // `col LIKE 'pat'` / `col NOT LIKE 'pat'` → DSQP `{"$like": "pat"}` /
        // `{"$not_like": "pat"}`。含 ESCAPE 子句或非常量 pattern 则交 DataFusion。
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
            merge_filter(&field, op, json!(pat), &mut filters)?;
        }

        // `col ILIKE 'pat'` / `col NOT ILIKE 'pat'` → DSQP 大小写无关 `{"$ilike": "pat"}` /
        // `{"$not_ilike": "pat"}`（SQL ILike 不区分大小写；引擎 `$like` 区分，故专用算子）。
        // 含 ESCAPE 子句或非常量 pattern 则交 DataFusion。
        Expr::ILike {
            negated,
            expr,
            pattern,
            escape_char,
            ..
        } => {
            let field = extract_column_name(expr);
            if field.is_empty() {
                return Err(pks_common::i18n::msg(
                    "WHERE left-hand side of ILIKE is not a column reference, falling back to DataFusion",
                    &[],
                ));
            }
            if escape_char.is_some() {
                return Err(pks_common::i18n::msg(
                    "ILIKE with ESCAPE clause is not supported in DSQP filter translation, falling back to DataFusion",
                    &[],
                ));
            }
            let pat = match extract_expr_value(pattern)? {
                Some(serde_json::Value::String(s)) => s,
                _ => {
                    return Err(pks_common::i18n::msg(
                        "ILIKE pattern must be a constant string literal, falling back to DataFusion",
                        &[],
                    ))
                }
            };
            let op = if *negated { "$not_ilike" } else { "$ilike" };
            merge_filter(&field, op, json!(pat), &mut filters)?;
        }

        // 不支持的 WHERE 表达式（其它函数 / 子查询等）：返回 Err，
        // 让上层 translate 失败 → router 兜底到 DataFusion。
        // （Between / SimilarTo / Or / Not / Nested / ILike 已由上方各臂处理。）
        _ => {
            return Err(pks_common::i18n::msg(
                "unsupported WHERE expression (functions, subqueries, ILike, etc.), falling back to DataFusion",
                &[],
            ));
        }
    }
    Ok(serde_json::Value::Object(filters.into_iter().collect()))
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
    //
    // plan62 F-05 三值逻辑护栏：SQL 负谓词（`<>`/`NOT IN`/`NOT LIKE`/`NOT ILIKE`）
    // 对 NULL 行必须排除（NULL 比较 = UNKNOWN → 不出行），而引擎 `$ne`/`$nin`/
    // `$not_like`/`$not_ilike` 是 Mongo 风格（NULL 视为不满足 → 取反放行，
    // pks-common filter tests.rs:686 锚定）。对负算子**同对象追加 `$is_null:
    // false`**（同字段多算子 = AllOf AND，NULL 行被 `$is_null:false` 排除，
    // 非 NULL 行不影响），SQL 三值语义在 SQL 翻译层闭环、引擎 Mongo 契约不动。
    const NEGATED_OPS: [&str; 4] = ["$ne", "$nin", "$not_like", "$not_ilike"];
    let needs_null_guard = NEGATED_OPS.contains(&op_str);
    let existing = filters.get(field);
    match (op_str == "$eq", existing) {
        // 字段无条件：$eq 用裸值，其余开对象
        (true, None) => {
            filters.insert(field.to_string(), value);
        }
        (false, None) => {
            let mut obj = serde_json::Map::new();
            obj.insert(op_str.to_string(), value);
            if needs_null_guard {
                obj.insert("$is_null".to_string(), json!(false));
            }
            filters.insert(field.to_string(), serde_json::Value::Object(obj));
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
                if needs_null_guard {
                    obj.entry("$is_null".to_string())
                        .or_insert_with(|| json!(false));
                }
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
