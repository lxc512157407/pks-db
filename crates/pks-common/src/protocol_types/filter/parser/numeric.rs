use super::*;
/// 检查过滤器总条件数与递归深度上限，超限时降级为 Eq(Null)。
///
/// A-82-2：降级为 Eq(Value::Null) 而非 Eq(整个过滤器对象)，因为正常业务数据极少为 null，
/// 等价于"几乎不匹配"，避免数据污染。
pub(crate) fn check_filter_limits(key: &str, cond_count: &mut usize, depth: usize) -> Option<FilterOp> {
    // PR4: 总条件数限制
    *cond_count += 1;
    if *cond_count > MAX_TOTAL_CONDITIONS {
        tracing::error!(
            key = %key,
            limit = MAX_TOTAL_CONDITIONS,
            "filter condition count exceeds limit, degraded to Eq(Null) (never matches)"
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    // B26: 递归深度限制，防止栈溢出
    if depth >= MAX_FILTER_DEPTH {
        tracing::error!(
            key = %key,
            depth = depth,
            max_depth = MAX_FILTER_DEPTH,
            "filter nesting depth exceeds limit, degraded to Eq(Null) (never matches)"
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    None
}

/// 解析单个数值型算子（$gt/$gte/$lt/$lte），类型不匹配时降级为 Eq(Null)。
///
/// BATCH10-🔴-6 审计说明：类型不匹配降级为 Eq(Null) 是刻意设计的权衡。
/// 见 build_simple_op 顶部的详细设计说明。
/// 提取自原主函数中四段完全雷同的 match op.as_f64() 块（铁律 22 去重）。
pub(crate) fn parse_numeric_op(op: &Value, ctor: fn(f64) -> FilterOp, op_name: &str) -> FilterOp {
    // DSQP §7.1 类型自动转换：字符串数字（"26"）→ 数值。AI 高频把比较值
    // 写成字符串；解析期转换后下游 eval 链零改动。
    let numeric = match op {
        Value::Number(_) => op.as_f64(),
        Value::String(s) => s.parse::<f64>().ok(),
        _ => op.as_f64(),
    };
    match numeric {
        Some(v) => ctor(v),
        None => {
            // 字符串范围谓词（plan66 S9，BATCH-104 §一 retire_when 兑现）：
            // 非数字字符串字面量（典型：date 列 `f1 < '1997-01-01'`）此前
            // 降级 Between(NaN,NaN) 永假——FilterOp 范围算子 f64 单态无法
            // 承载字符串字典序，DSQP 面 0 行 ≠ DF 字典序正确答案。现改产
            // Str* 变体走字典序比较（ISO 8601 日期串字典序 = 时序）；行级
            // eval 对非字符串行值恒 false（fail-closed 不放行 NULL/数值行）。
            if let Value::String(s) = op {
                return match op_name {
                    "$gt" => FilterOp::StrGt(s.clone()),
                    "$gte" => FilterOp::StrGte(s.clone()),
                    "$lt" => FilterOp::StrLt(s.clone()),
                    "$lte" => FilterOp::StrLte(s.clone()),
                    _ => FilterOp::Between(f64::NAN, f64::NAN),
                };
            }
            // 非字符串（bool/object/array 等真不可比较类型）降级必须
            // **永假**——原目标 `Eq(Value::Null)` 语义是"字段值 = NULL"，
            // 会错误放行全部 NULL 行（BATCH-104 §一 实锤）。保持
            // Between(NaN, NaN)：行级 eval `v >= lo && v <= hi` 与 NaN
            // 比较恒 false（有限值/NULL 值皆不匹配）；SIMD kernel 对
            // 非有限界值 return None 回退行级同永假。fail-closed：宁可
            // 0 行（显式零匹配）也不静默放行错误行集。
            tracing::error!(op = op_name, "operator value is not a valid number, degraded to always-false Between(NaN, NaN)");
            FilterOp::Between(f64::NAN, f64::NAN)
        }
    }
}

/// 收集并合并数值/范围运算符（$gt/$gte/$lt/$lte/$between）。
/// - 单个 → 直接返回
/// - $gte+$lte → Between 闭区间；$gt+$lt 双开区间不合并（落 AllOf 精确求值）
/// - 其他多运算符组合 → 取第一个 + warning
/// - 无 → None（继续后续算子匹配）
pub(crate) fn try_numeric_ops(map: &serde_json::Map<String, Value>) -> Option<FilterOp> {
    let mut numeric_ops: Vec<FilterOp> = Vec::new();
    if let Some(op) = map.get("$gt") {
        numeric_ops.push(parse_numeric_op(op, FilterOp::Gt, "$gt"));
    }
    if let Some(op) = map.get("$gte") {
        numeric_ops.push(parse_numeric_op(op, FilterOp::Gte, "$gte"));
    }
    if let Some(op) = map.get("$lt") {
        numeric_ops.push(parse_numeric_op(op, FilterOp::Lt, "$lt"));
    }
    if let Some(op) = map.get("$lte") {
        numeric_ops.push(parse_numeric_op(op, FilterOp::Lte, "$lte"));
    }
    if let Some(arr) = map.get("$between").and_then(|v| v.as_array()) {
        numeric_ops.push(parse_between_op(arr));
    }

    if numeric_ops.is_empty() {
        return None;
    }
    if numeric_ops.len() == 1 {
        return Some(numeric_ops.remove(0));
    }
    if let Some(between) = numeric_to_between(&numeric_ops) {
        return Some(between);
    }
    // 其他多运算符组合：合成 AllOf（同值 AND），不再丢条件。
    // 🔴 SLT commute 实锤修复（2026-09-04）：原「取第一个 + warning」静默丢弃
    // 其余算子（`$gte:36 + $lt:48` 只剩 `$gte` → 错误多返回行）。
    // 注：Between 白名单（$gte+$lte / $gt+$lt）继续优先——它们能被 zone map
    // 裁剪路径消费；AllOf 仅兜底其余组合（$gt+$gte / $gte+$lt 等）。
    tracing::debug!(
        ops = numeric_ops.len(),
        "filter has multiple numeric operators, composed into AllOf (same-value AND)"
    );
    Some(FilterOp::AllOf(numeric_ops))
}

/// 把 ≥2 个数值运算符尝试合并为 Between 闭区间：
/// 仅**恰好** $gte+$lte 两算子 → Between(lo, hi)（闭区间语义精确匹配）。
/// 🔴 SLT index/between/10 实锤（2026-09-05）：`$gt:99 + $gte:0 + $lte:90`
/// 此前只要含 gte+lte 就合并成 Between(0,90)——**多余的 `$gt:99` 被静默丢弃**
/// → 矛盾范围 `col0 > 99 AND col0 <= 90` 错误返回 9 行。合并必须验算子集合
/// 恰好互补对，任何多余算子都走 AllOf 精确求值。
/// $gt+$lt（双开区间）**不合并**——原"开区间→闭区间，整数列等价"近似在浮点列上
/// 语义错误（`x > 0.42 AND x < 24.93` 的边界被错误包含），DSQP 解析期无法区分
/// 整数/浮点列，不能赌列类型；双开区间返回 None 落入 AllOf 精确求值
/// （仅损失 zone map 裁剪收益，非正确性）。
pub(crate) fn numeric_to_between(numeric_ops: &[FilterOp]) -> Option<FilterOp> {
    // 恰好 $gte + $lte 两算子（集合互补，无多余）→ Between(lo, hi) 闭区间
    let has_gte = numeric_ops.iter().any(|op| matches!(op, FilterOp::Gte(_)));
    let has_lte = numeric_ops.iter().any(|op| matches!(op, FilterOp::Lte(_)));
    let exactly_pair = numeric_ops.len() == 2 && has_gte && has_lte;
    if exactly_pair {
        let lo = numeric_ops
            .iter()
            .find_map(|op| match op {
                FilterOp::Gte(n) => Some(*n),
                _ => None,
            })
            .unwrap_or(f64::NEG_INFINITY);
        let hi = numeric_ops
            .iter()
            .find_map(|op| match op {
                FilterOp::Lte(n) => Some(*n),
                _ => None,
            })
            .unwrap_or(f64::INFINITY);
        return Some(FilterOp::Between(lo, hi));
    }
    // 字符串互补对（plan66 S9）：恰好 StrGte + StrLte → StrBetween 字典序
    // 闭区间（同数值对语义，ISO 日期串 `$gte:'a' $lte:'b'` 可被 zone map
    // 消费的形态）。
    let has_str_gte = numeric_ops
        .iter()
        .any(|op| matches!(op, FilterOp::StrGte(_)));
    let has_str_lte = numeric_ops
        .iter()
        .any(|op| matches!(op, FilterOp::StrLte(_)));
    let exactly_str_pair = numeric_ops.len() == 2 && has_str_gte && has_str_lte;
    if exactly_str_pair {
        let lo = numeric_ops.iter().find_map(|op| match op {
            FilterOp::StrGte(s) => Some(s.clone()),
            _ => None,
        });
        let hi = numeric_ops.iter().find_map(|op| match op {
            FilterOp::StrLte(s) => Some(s.clone()),
            _ => None,
        });
        if let (Some(lo), Some(hi)) = (lo, hi) {
            return Some(FilterOp::StrBetween(lo, hi));
        }
    }
    None
}
