use super::*;
pub(crate) fn row_matches_expr(row: &crate::storage::pks_backend::Row, expr: &Expr) -> bool {
    use datafusion::logical_expr::{BinaryExpr, Expr};
    match expr {
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            // 列-字面量比较（含字面量在左的镜像）
            if let Some((col, lit)) = col_lit_pair(left, right) {
                let Some(v) = row_value_f64(row, col) else {
                    // 列找不到/非数值：该行的此比较不可求值 → 不匹配（不删）
                    return false;
                };
                // 字面量在左（镜像形态）必须翻转比较算子（`20 > v` ⇒ `v < 20`）。
                // col_lit_pair 只归一列与字面量、不动算子——此前 Gt 镜像被当
                // `v > lit` 求值（语义反转）。实际 SQL 到达此处前通常已被 DF
                // 规范化为列在左，故语料未暴露；此为防御路径真修复（2026-09-17
                // R2 测试抓出）。Eq/NotEq 对称不翻。
                let mirrored = matches!(left.as_ref(), Expr::Literal(_, _));
                return match op {
                    Operator::Eq => v == lit,
                    Operator::NotEq => v != lit,
                    Operator::Lt => {
                        if mirrored { v > lit } else { v < lit }
                    }
                    Operator::LtEq => {
                        if mirrored { v >= lit } else { v <= lit }
                    }
                    Operator::Gt => {
                        if mirrored { v < lit } else { v > lit }
                    }
                    Operator::GtEq => {
                        if mirrored { v <= lit } else { v >= lit }
                    }
                    _ => false, // 其他算子不可求值 → 不匹配
                };
            }
            // Phase 3c ①（plan55）：字符串/布尔双轨——数值轨上方 col_lit_pair
            // 求值失败（VARCHAR 谓词 `grp = 'b'` 的字面量/列值都不是 f64）时，
            // 按 JSON 值比较。修复前 VARCHAR 谓词复核恒 false → 多行 UPDATE/
            // DELETE 行集被清空 → statement ok 但 storage 不变（静默 no-op）。
            if let Some((col, lit_json)) = col_lit_json_pair(left, right) {
                let Some(row_json) = row_value_json(row, col) else {
                    return false;
                };
                let mirrored = matches!(left.as_ref(), Expr::Literal(_, _));
                // 数值优先（与 eval_expr_with_row 同语义：任一侧 JSON 数字即按数值）
                if let (Some(a), Some(b)) = (row_json.as_f64(), lit_json.as_f64()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        Operator::Lt => {
                            if mirrored { a > b } else { a < b }
                        }
                        Operator::LtEq => {
                            if mirrored { a >= b } else { a <= b }
                        }
                        Operator::Gt => {
                            if mirrored { a < b } else { a > b }
                        }
                        Operator::GtEq => {
                            if mirrored { a <= b } else { a >= b }
                        }
                        _ => false,
                    };
                }
                // 字符串轨
                if let (Some(a), Some(b)) = (row_json.as_str(), lit_json.as_str()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        Operator::Lt => {
                            if mirrored { a > b } else { a < b }
                        }
                        Operator::LtEq => {
                            if mirrored { a >= b } else { a <= b }
                        }
                        Operator::Gt => {
                            if mirrored { a < b } else { a > b }
                        }
                        Operator::GtEq => {
                            if mirrored { a <= b } else { a >= b }
                        }
                        _ => false,
                    };
                }
                // 布尔轨
                if let (Some(a), Some(b)) = (row_json.as_bool(), lit_json.as_bool()) {
                    return match op {
                        Operator::Eq => a == b,
                        Operator::NotEq => a != b,
                        _ => false,
                    };
                }
                return false;
            }
            match op {
                Operator::And => row_matches_expr(row, left) && row_matches_expr(row, right),
                Operator::Or => row_matches_expr(row, left) || row_matches_expr(row, right),
                _ => false, // 未知结构不可求值 → 不匹配
            }
        }
        Expr::Not(e) => !row_matches_expr(row, e),
        Expr::IsNull(inner) => {
            // IS NULL：列值为 NULL 才匹配
            if let Expr::Column(c) = inner.as_ref() {
                return row_value_is_null(row, &c.name);
            }
            false
        }
        Expr::IsNotNull(inner) => {
            if let Expr::Column(c) = inner.as_ref() {
                return !row_value_is_null(row, &c.name);
            }
            false
        }
        // InList（`col IN (v1, v2, …)`）：DELETE WHERE IN 实锤漏删根因——
        // 此前落入 `_ => false`（宁不删）导致 IN 谓词的 DELETE 全部空删
        // （SLT index/delete 家族 255 条 mismatch：`col3 IN (22,39,48,29)`
        // 一行都没删，后续 label-empty 查询全部残留）。
        // 语义：值命中任一元素 = 匹配；NOT IN 由外层 Expr::Not 翻转。
        // 元素经 col_lit 同源的字面量路径取数值比较（与 col_lit_pair 口径一致，
        // NULL 语义简化为不匹配——IN 列表含 NULL 时 SQL 三值逻辑下
        // 非命中行应为 NULL 而非 false，此处保守按不删处理）。
        Expr::InList(in_list) => {
            let hit = if let Expr::Column(col) = in_list.expr.as_ref() {
                let Some(v) = row_value_f64(row, &col.name) else {
                    return false;
                };
                // BATCH-54：元素不再只认 Literal——非字面量元素（列引用/
                // 算术等）经 eval_expr_with_row 逐行求值后同口径比较，求值
                // 失败（None/非数值）按"该元素不命中"处理（宁不删不误删）。
                // Literal 快路径保留（与既有 inlist_regress_tests 契约一致）。
                in_list.list.iter().any(|e| match e {
                    Expr::Literal(s, _) => scalar_f64(s).is_some_and(|lit| v == lit),
                    other => eval_expr_with_row(other, row)
                        .and_then(|j| j.as_f64())
                        .is_some_and(|lit| v == lit),
                })
            } else {
                false
            };
            if in_list.negated { !hit } else { hit }
        }
        _ => false, // 未知形态不可求值 → 不匹配（宁不删，不误删——删错行不可逆）
    }
}

/// 行取列值是否为 NULL。
pub(crate) fn row_value_is_null(row: &crate::storage::pks_backend::Row, col: &str) -> bool {
    let Some(idx) = row.field_names.iter().position(|f| f == col) else {
        return false; // 列不存在视为非 NULL（谓词不匹配）
    };
    matches!(
        row.values.get(idx),
        Some(crate::storage::pks_backend::CompactValue::Null)
    )
}

/// (列名, 字面量 f64) 提取；左右镜像归一。非列-字面量形态返回 None
/// （算子由调用方从 BinaryExpr.op 取）。
pub(crate) fn col_lit_pair<'a>(left: &'a Expr, right: &'a Expr) -> Option<(&'a str, f64)> {
    use datafusion::logical_expr::Expr;
    match (left, right) {
        (Expr::Column(c), Expr::Literal(s, _)) => Some((c.name.as_str(), scalar_f64(s)?)),
        (Expr::Literal(s, _), Expr::Column(c)) => Some((c.name.as_str(), scalar_f64(s)?)),
        _ => None,
    }
}

/// Phase 3c ①：列-字面量 JSON 比较（VARCHAR 谓词支持）。
pub(crate) fn col_lit_json_pair<'a>(left: &'a Expr, right: &'a Expr) -> Option<(&'a str, serde_json::Value)> {
    use datafusion::logical_expr::Expr;
    match (left, right) {
        (Expr::Column(c), Expr::Literal(s, _)) => {
            Some((c.name.as_str(), scalar_value_to_json(s)))
        }
        (Expr::Literal(s, _), Expr::Column(c)) => {
            Some((c.name.as_str(), scalar_value_to_json(s)))
        }
        _ => None,
    }
}

/// UPDATE SET 表达式的逐行求值（P3：非常量赋值支持）。
///
/// 以本行现值为环境求值：列引用取行值（数值优先 f64，字符串原样）、字面量
/// 取标量、算术（+ - * /）与比较（= <> < <= > >=）递归求值。数值与字符串
/// 双轨：两侧都是字符串时走字符串拼接/比较，否则走 f64 算术。返回 None =
/// 形态不支持或对当前行不可求值（调用方报错——半更新比报错更危险）。
pub(crate) fn eval_expr_with_row(
    expr: &Expr,
    row: &crate::storage::pks_backend::Row,
) -> Option<serde_json::Value> {
    use datafusion::logical_expr::{BinaryExpr, Expr};
    match expr {
        Expr::Literal(s, _) => Some(scalar_value_to_json(s)),
        Expr::Column(c) => {
            let idx = row.field_names.iter().position(|f| *f == c.name)?;
            let cv = row.values.get(idx)?;
            compact_value_to_json(cv)
        }
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            let l = eval_expr_with_row(left, row)?;
            let r = eval_expr_with_row(right, row)?;
            use datafusion::logical_expr::Operator;
            // 数值轨（任一侧是 JSON 数字即按数值，PG 隐式转换语义近似）
            let ln = l.as_f64();
            let rn = r.as_f64();
            if let (Some(a), Some(b)) = (ln, rn) {
                let v = match op {
                    Operator::Plus => a + b,
                    Operator::Minus => a - b,
                    Operator::Multiply => a * b,
                    Operator::Divide => {
                        if b == 0.0 {
                            return Some(serde_json::Value::Null); // 除零 = NULL（SQL 语义）
                        }
                        a / b
                    }
                    Operator::Eq => return Some(serde_json::json!(a == b)),
                    Operator::NotEq => return Some(serde_json::json!(a != b)),
                    Operator::Lt => return Some(serde_json::json!(a < b)),
                    Operator::LtEq => return Some(serde_json::json!(a <= b)),
                    Operator::Gt => return Some(serde_json::json!(a > b)),
                    Operator::GtEq => return Some(serde_json::json!(a >= b)),
                    _ => return None,
                };
                // 整数结果保持整数（col0 = col0 + 1 不产生 71.0）
                return Some(if v.fract() == 0.0 && v.is_finite() {
                    serde_json::json!(v as i64)
                } else {
                    serde_json::json!(v)
                });
            }
            // 字符串轨：拼接与比较
            let (ls, rs) = (l.as_str()?, r.as_str()?);
            match op {
                Operator::Plus => Some(serde_json::json!(format!("{ls}{rs}"))),
                Operator::Eq => Some(serde_json::json!(ls == rs)),
                Operator::NotEq => Some(serde_json::json!(ls != rs)),
                Operator::Lt => Some(serde_json::json!(ls < rs)),
                Operator::LtEq => Some(serde_json::json!(ls <= rs)),
                Operator::Gt => Some(serde_json::json!(ls > rs)),
                Operator::GtEq => Some(serde_json::json!(ls >= rs)),
                _ => None,
            }
        }
        // plan65 S3-UPDATE：标量函数逐行求值——UPDATE SET col = json_replace(j,
        // '$[0]', v) 等 JSON 赋值族（innodb blob_partial_update 16 条实锚）。
        // 复用 DataFusion 的 UDF 实装（builtin 与注册 UDF 同一 ScalarUDFImpl
        // 面）：参数按标量递归求值 → invoke_with_args(单行) → 标量回 JSON。
        Expr::ScalarFunction(sf) => {
            use datafusion::logical_expr::ColumnarValue;
            use datafusion::common::ScalarValue;
            let args: Vec<ScalarValue> = sf
                .args
                .iter()
                .map(|a| eval_expr_with_row(a, row).map(|v| json_to_scalar(&v)))
                .collect::<Option<Vec<_>>>()?;
            let arg_types: Vec<datafusion::arrow::datatypes::DataType> =
                args.iter().map(|s| s.data_type()).collect();
            let return_type = sf.func.return_type(&arg_types).ok()?;
            let arg_fields: Vec<std::sync::Arc<datafusion::arrow::datatypes::Field>> = args
                .iter()
                .map(|s| {
                    std::sync::Arc::new(datafusion::arrow::datatypes::Field::new(
                        "arg",
                        s.data_type(),
                        true,
                    ))
                })
                .collect();
            let out = sf
                .func
                .invoke_with_args(datafusion::logical_expr::ScalarFunctionArgs {
                    args: args.into_iter().map(ColumnarValue::Scalar).collect(),
                    arg_fields,
                    number_rows: 1,
                    return_field: std::sync::Arc::new(datafusion::arrow::datatypes::Field::new(
                        "result",
                        return_type,
                        true,
                    )),
                    config_options: std::sync::Arc::new(
                        datafusion::config::ConfigOptions::default(),
                    ),
                })
                .ok()?;
            let sv = match out {
                ColumnarValue::Scalar(s) => s,
                ColumnarValue::Array(a) if a.len() == 1 => {
                    ScalarValue::try_from_array(&a, 0).ok()?
                }
                _ => return None,
            };
            Some(scalar_value_to_json(&sv))
        }
        // plan65 S3-UPDATE：`cast(x as json)` / `cast(x as char)`——JSON 在本
        // 引擎以文本承载，字符串类目标 = 文本原样；数值/布尔目标按标量转换。
        Expr::Cast(c) => {
            use datafusion::arrow::datatypes::DataType;
            let v = eval_expr_with_row(&c.expr, row)?;
            match c.field.data_type() {
                DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => Some(match v {
                    serde_json::Value::String(s) => serde_json::Value::String(s),
                    other => serde_json::Value::String(other.to_string()),
                }),
                DataType::Int64 | DataType::Int32 | DataType::Int16 | DataType::Int8 => v
                    .as_i64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .map(|n| serde_json::json!(n)),
                DataType::Float64 | DataType::Float32 => v
                    .as_f64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .map(|f| serde_json::json!(f)),
                DataType::Boolean => Some(serde_json::json!(v.as_bool().unwrap_or(false))),
                // 其余目标类型诚实拒绝（日期/时间等，调用方报错而非半更新）
                _ => None,
            }
        }
        _ => None,
    }
}

/// JSON 值 → 标量（ScalarFunction 参数面）：JSON 以文本承载，数组/对象
/// 序列化为文本；数值/布尔/字符串直映射。
fn json_to_scalar(v: &serde_json::Value) -> datafusion::common::ScalarValue {
    use datafusion::common::ScalarValue;
    match v {
        serde_json::Value::Null => ScalarValue::Null,
        serde_json::Value::Bool(b) => ScalarValue::Boolean(Some(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ScalarValue::Int64(Some(i))
            } else if let Some(f) = n.as_f64() {
                ScalarValue::Float64(Some(f))
            } else {
                ScalarValue::Utf8(Some(n.to_string()))
            }
        }
        serde_json::Value::String(s) => ScalarValue::Utf8(Some(s.clone())),
        other => ScalarValue::Utf8(Some(other.to_string())),
    }
}

/// ScalarValue → f64（数值列谓词求值用）。
pub(crate) fn scalar_f64(s: &datafusion::common::ScalarValue) -> Option<f64> {
    use datafusion::common::ScalarValue;
    match s {
        ScalarValue::Int64(Some(v)) => Some(*v as f64),
        ScalarValue::Int32(Some(v)) => Some(*v as f64),
        ScalarValue::UInt64(Some(v)) => Some(*v as f64),
        ScalarValue::Float64(Some(v)) => Some(*v),
        ScalarValue::Float32(Some(v)) => Some(*v as f64),
        ScalarValue::Utf8(Some(v)) => v.parse::<f64>().ok(),
        _ => None,
    }
}

/// 行取列值 → f64（谓词求值用）。找不到列/非数值返回 None。
pub(crate) fn row_value_f64(row: &crate::storage::pks_backend::Row, col: &str) -> Option<f64> {
    let idx = row.field_names.iter().position(|f| f == col)?;
    let cv = row.values.get(idx)?;
    match cv {
        crate::storage::pks_backend::CompactValue::I64(v) => Some(*v as f64),
        crate::storage::pks_backend::CompactValue::U64(v) => Some(*v as f64),
        crate::storage::pks_backend::CompactValue::F64(v) => Some(*v),
        crate::storage::pks_backend::CompactValue::SmallStr(s) => s.as_str().parse().ok(),
        crate::storage::pks_backend::CompactValue::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// Phase 3c ①：行取列值 → JSON（字符串/布尔比较用）。
pub(crate) fn row_value_json(row: &crate::storage::pks_backend::Row, col: &str) -> Option<serde_json::Value> {
    let idx = row.field_names.iter().position(|f| f == col)?;
    let cv = row.values.get(idx)?;
    compact_value_to_json(cv)
}

/// `CompactValue` → `serde_json::Value`（UPDATE 合并原行时用）。
pub(crate) fn compact_value_to_json(
    v: &crate::storage::pks_backend::CompactValue,
) -> Option<serde_json::Value> {
    use crate::storage::pks_backend::CompactValue;
    match v {
        CompactValue::Null => Some(serde_json::Value::Null),
        CompactValue::Bool(b) => Some(serde_json::json!(b)),
        CompactValue::I64(n) => Some(serde_json::json!(n)),
        CompactValue::U64(n) => Some(serde_json::json!(n)),
        CompactValue::F64(n) => Some(serde_json::json!(n)),
        CompactValue::SmallStr(s) => Some(serde_json::json!(s.as_str())),
        CompactValue::String(s) => Some(serde_json::json!(s)),
        // plan28：canonical 字符串（Display 语义），unscaled 裸值会错 10^scale 倍
        CompactValue::Decimal128(v, scale) => Some(serde_json::json!(
            crate::storage::pks_backend::decimal::format_decimal_i128(*v, *scale)
        )),
        _ => None,
    }
}

/// `CompactValue` → `i64`（主键提取用）。仅整数类型；其它返回 None。
#[allow(dead_code)] // 预留主键提取助手（写路径接线中）
pub(crate) fn compact_value_to_i64(v: &crate::storage::pks_backend::CompactValue) -> Option<i64> {
    use crate::storage::pks_backend::CompactValue;
    match v {
        CompactValue::I64(n) => Some(*n),
        CompactValue::SmallStr(s) => s.as_str().parse::<i64>().ok(),
        _ => None,
    }
}

/// `Expr` → JSON 值（仅字面量，UPDATE SET col = <字面量> 用）。
pub(crate) fn expr_to_json_value(expr: &datafusion::logical_expr::Expr) -> Option<serde_json::Value> {
    use datafusion::logical_expr::Expr;
    match expr {
        Expr::Literal(scalar, _) => Some(scalar_value_to_json(scalar)),
        _ => None,
    }
}

/// `ScalarValue` → JSON 值。
pub(crate) fn scalar_value_to_json(s: &ScalarValue) -> serde_json::Value {
    match s {
        ScalarValue::Int64(Some(n)) => serde_json::json!(n),
        ScalarValue::Int32(Some(n)) => serde_json::json!(n),
        ScalarValue::Float64(Some(n)) => {
            // ±inf/NaN 无法经 serde_json Number 中转（折叠成 null）——落 canonical
            // 字符串（"inf"/"-inf"/"NaN"），eq_json 的 F64×String 分支按数值解析
            // （2026-09-13 infinity_test 'inf'::FLOAT 下推实锤）。
            if n.is_finite() {
                serde_json::json!(n)
            } else {
                serde_json::json!(format!("{n}"))
            }
        }
        ScalarValue::Float32(Some(n)) => {
            if n.is_finite() {
                serde_json::json!(n)
            } else {
                serde_json::json!(format!("{n}"))
            }
        }
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => {
            serde_json::json!(s)
        }
        ScalarValue::Boolean(Some(b)) => serde_json::json!(b),
        ScalarValue::Null => serde_json::Value::Null,
        _ => serde_json::json!(format!("{s}")),
    }
}
