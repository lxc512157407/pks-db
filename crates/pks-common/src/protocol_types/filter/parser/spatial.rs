use super::*;
/// 空间谓词类型标记（供 parse_bbox_op 区分 Within / Intersects）
pub(crate) enum SpatialOpKind {
    Within,
    Intersects,
}

/// 解析 $within / $intersects：需要恰好 4 个数字 [xmin, ymin, xmax, ymax]。
pub(crate) fn parse_bbox_op(arr: &[Value], kind: SpatialOpKind) -> FilterOp {
    if arr.len() != 4 {
        tracing::error!(
            got = arr.len(),
            "spatial predicate requires exactly 4 numbers [xmin,ymin,xmax,ymax], degraded to Eq(Null)"
        );
        return FilterOp::Eq(Value::Null);
    }
    let coords: Vec<f64> = arr.iter().filter_map(|v| v.as_f64()).collect();
    if coords.len() != 4 {
        tracing::error!("spatial predicate argument is not a number, degraded to Eq(Null)");
        return FilterOp::Eq(Value::Null);
    }
    // len==4 已校验；get 兜底 0.0 消除 panic 家族索引
    let (xmin, ymin, xmax, ymax) = (
        coords.first().copied().unwrap_or(0.0),
        coords.get(1).copied().unwrap_or(0.0),
        coords.get(2).copied().unwrap_or(0.0),
        coords.get(3).copied().unwrap_or(0.0),
    );
    match kind {
        SpatialOpKind::Within => FilterOp::Within(xmin, ymin, xmax, ymax),
        SpatialOpKind::Intersects => FilterOp::Intersects(xmin, ymin, xmax, ymax),
    }
}

/// 解析 $near：接受 [x, y, k] 或 [x, y]（k 默认 10）。
pub(crate) fn parse_near_op(arr: &[Value]) -> FilterOp {
    if arr.len() < 2 || arr.len() > 3 {
        tracing::error!(
            got = arr.len(),
            "$near requires [x, y] or [x, y, k], degraded to Eq(Null)"
        );
        return FilterOp::Eq(Value::Null);
    }
    // len>=2 已校验；get 双保险消除 panic 家族索引
    let x = arr.first().and_then(|v| v.as_f64());
    let y = arr.get(1).and_then(|v| v.as_f64());
    let k = arr.get(2).and_then(|v| v.as_u64()).unwrap_or(10).min(1000) as usize;
    match (x, y) {
        (Some(x), Some(y)) => FilterOp::Near(x, y, k),
        _ => {
            tracing::error!("$near coordinate argument is not a number, degraded to Eq(Null)");
            FilterOp::Eq(Value::Null)
        }
    }
}

/// 解析 $between：需要恰好 2 个数字元素，否则降级为 Eq(Null)。
pub(crate) fn parse_between_op(arr: &[Value]) -> FilterOp {
    // B25: $between 需要恰好 2 个元素，不能静默忽略多余参数。
    if arr.len() != 2 {
        tracing::error!(
            args = ?arr,
            "$between requires exactly two numeric arguments, degraded to Eq(Null) (never matches)"
        );
        return FilterOp::Eq(Value::Null);
    }
    let lo = arr.first().and_then(|v| v.as_f64());
    let hi = arr.get(1).and_then(|v| v.as_f64());
    match (lo, hi) {
        (Some(lo), Some(hi)) => FilterOp::Between(lo, hi),
        _ => {
            // 字符串界（plan66 S9，BATCH-104 §一 retire_when 兑现）：双界皆
            // 字符串 → StrBetween 字典序闭区间（ISO 日期串等可字典序域）；
            // 单边数字单边字符串等混合形态仍降级 Eq(Null)（类型异构不可比）。
            let lo_s = arr.first().and_then(|v| v.as_str());
            let hi_s = arr.get(1).and_then(|v| v.as_str());
            if let (Some(lo_s), Some(hi_s)) = (lo_s, hi_s) {
                return FilterOp::StrBetween(lo_s.to_string(), hi_s.to_string());
            }
            // A-82-2: 参数无效降级为 Eq(Null) 而非 Eq(整个过滤器对象)
            tracing::error!(
                args = ?arr,
                "$between requires two numeric arguments, degraded to Eq(Null) (never matches)"
            );
            FilterOp::Eq(Value::Null)
        }
    }
}

/// v5.0: 空间谓词（$within/$intersects/$near）。命中返回对应 FilterOp，否则 None。
pub(crate) fn try_spatial_op(map: &serde_json::Map<String, Value>) -> Option<FilterOp> {
    if let Some(arr) = map.get("$within").and_then(|v| v.as_array()) {
        return Some(parse_bbox_op(arr, SpatialOpKind::Within));
    }
    if let Some(arr) = map.get("$intersects").and_then(|v| v.as_array()) {
        return Some(parse_bbox_op(arr, SpatialOpKind::Intersects));
    }
    if let Some(arr) = map.get("$near").and_then(|v| v.as_array()) {
        return Some(parse_near_op(arr));
    }
    None
}
