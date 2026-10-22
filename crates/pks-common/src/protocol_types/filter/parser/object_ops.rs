use super::*;
/// 根据 Object 内的算子键匹配对应的 FilterOp。
///
/// 用对 key 的 match 替代原来 ~15 个 `else if let Some(op) = map.get(...)` 分支，
/// 把认知复杂度从 42 压到个位数。遇到不认识的键返回 None，由调用方回退到 Eq(value)。
///
/// 安全修复：当 filter 对象包含**多个**数值/比较运算符（如 `{"$gte": 30, "$lte": 40}`），
/// 必须全部满足（AND 语义）。修复前只取第一个 return，丢弃后续运算符，
/// 导致 `30 <= age <= 40` 实际只执行了 `age >= 30`。
pub(crate) fn match_object_operator(
    map: &serde_json::Map<String, Value>,
    value: &Value,
    depth: usize,
    cond_count: &mut usize,
) -> FilterOp {
    // 🔴 跨类别多算子 AND 修复（SLT in/1000 L3315 族实锤，2026-10-04）：
    // `col3 > 4217 AND col3 IN (...)` 翻译产物 `{"col3":{"$gt":4217,"$in":[...]}}`
    // 此前顺序 return——numeric 先命中即整体返回，`$in` **静默丢弃**
    //（期望 130 行返回 571）。数值类内部已 AllOf（SLT commute 修复），但
    // numeric × in/like 等跨类别组合仍丢。修：收集全部类别算子，多于一个
    // 合成 AllOf（同字段多算子 AND 的语义载体，eval 对同一值逐个求值）。
    let mut collected: Vec<FilterOp> = Vec::new();

    // 数值/范围运算符（$gt/$gte/$lt/$lte/$between），内部多键已 AND 合成
    if let Some(op) = try_numeric_ops(map) {
        collected.push(op);
    }

    // v5.0: 空间谓词
    if let Some(op) = try_spatial_op(map) {
        collected.push(op);
    }

    // 「取值→构造」简单映射批
    for (op_key, mapped) in [
        ("$eq", map.get("$eq")),
        ("$in", map.get("$in")),
        ("$nin", map.get("$nin")),
        ("$ne", map.get("$ne")),
        ("$like", map.get("$like")),
        ("$not_like", map.get("$not_like")),
        ("$ilike", map.get("$ilike")),
        ("$not_ilike", map.get("$not_ilike")),
        ("$is_null", map.get("$is_null")),
        ("$exists", map.get("$exists")),
        ("$regex", map.get("$regex")),
        ("$contains", map.get("$contains")),
        ("$type", map.get("$type")),
        ("$all", map.get("$all")),
        ("$size", map.get("$size")),
    ] {
        if let Some(op) = mapped {
            collected.push(build_simple_op(op_key, op));
        }
    }

    // $nor 在 Object 分支也支持（从对象内取数组）
    if let Some(op) = try_nor_op(map, depth, cond_count) {
        collected.push(op);
    }

    match collected.len() {
        0 => FilterOp::Eq(value.clone()),
        1 => collected.pop().expect("len==1 checked"),
        _ => {
            tracing::debug!(
                ops = collected.len(),
                "cross-category operators on one field, composed into AllOf (AND)"
            );
            FilterOp::AllOf(collected)
        }
    }
}

/// 把简单算子键+值映射为 FilterOp（无递归、无类型校验降级的那批）。
///
/// 安全降级策略（与 parse_numeric_op / parse_between_op 一致）：
/// 当算子值类型不匹配时（如 `{"$like": null}`、`{"$regex": 42}`、`{"$is_null": "x"}`），
/// 降级为 `Eq(Null)` —— 只匹配字段值为 null 的行，避免静默地匹配全部行。
/// 旧实现用 `unwrap_or("")`/`unwrap_or(true)`/`unwrap_or_default()` 会让错误的输入
/// 静默变成 `Like("")`/`Regex("")`/`Nin([])`（匹配所有行）或 `IsNull(true)`，
/// 造成数据泄露 / 意外的全表扫描。
///
/// BATCH10-🔴-6 审计说明：`Eq(Null)` 仍可能误匹配数据库中真实的 null 值。
/// 这是刻意设计的权衡：
/// - 若降级为 `Error`，需要新增 FilterOp::Error 变体并修改所有 match 点（影响面大）
/// - 若降级为 `NeverMatch`（永不匹配），用户得不到任何反馈，难以诊断查询问题
/// - `Eq(Null)` 在"可能误匹配少量 null 行"和"调用方零改动"之间取平衡
///
/// 上层应在解析阶段校验类型，避免将错误过滤器传入生产路径。
#[allow(clippy::cognitive_complexity)]
pub(crate) fn build_simple_op(op_key: &str, op: &Value) -> FilterOp {
    // 类型不匹配时的安全降级：等值匹配 Null（永不命中非 null 值）
    let mismatch = || FilterOp::Eq(Value::Null);
    // 安全防护（Bug 8）：$in/$nin/$all 数组元素上限，防止 50 万元素的
    // 巨大数组导致内存/CPU 耗尽（每个元素都要与每行做 eq_json 比较）。
    const MAX_IN_LIST_ITEMS: usize = 10_000;
    // 🟠-17.21：$regex 模式最大长度（字符数），防止超长正则 DoS。
    const MAX_REGEX_LEN: usize = 256;
    match op_key {
        // $eq（plan66 S7 探针实锤修复，2026-10-22）：dispatch_validate 的
        // valid_ops 把 $eq 列为合法算子（校验放行），但映射批此前无 $eq 项——
        // `{"col": {"$eq": v}}` 落入兜底 Eq(整对象)，eval 对标量值恒 false
        // → 静默空集（fail-open；$or 分支内 {"id":{"$eq":1}} 空集实锚）。
        // 语义 = 等值（与裸值形态 {"col": v} 同构）。
        "$eq" => FilterOp::Eq(op.clone()),
        "$in" => match op.as_array() {
            Some(arr) if arr.len() <= MAX_IN_LIST_ITEMS => FilterOp::In(arr.clone()),
            Some(arr) => {
                tracing::warn!(
                    len = arr.len(),
                    max = MAX_IN_LIST_ITEMS,
                    "$in list too long, degraded to Eq(Null) (never matches)"
                );
                mismatch()
            }
            None => mismatch(),
        },
        "$nin" => match op.as_array() {
            Some(arr) if arr.len() <= MAX_IN_LIST_ITEMS => FilterOp::Nin(arr.clone()),
            Some(arr) => {
                tracing::warn!(
                    len = arr.len(),
                    max = MAX_IN_LIST_ITEMS,
                    "$nin list too long, degraded to Eq(Null) (never matches)"
                );
                mismatch()
            }
            None => mismatch(),
        },
        "$ne" => FilterOp::Ne(op.clone()),
        "$like" => match op.as_str() {
            Some(s) => FilterOp::Like(s.to_string()),
            None => mismatch(),
        },
        "$not_like" => match op.as_str() {
            Some(s) => FilterOp::NotLike(s.to_string()),
            None => mismatch(),
        },
        "$ilike" => match op.as_str() {
            Some(s) => FilterOp::ILike(s.to_string()),
            None => mismatch(),
        },
        "$not_ilike" => match op.as_str() {
            Some(s) => FilterOp::NotILike(s.to_string()),
            None => mismatch(),
        },
        "$is_null" => match op.as_bool() {
            Some(b) => FilterOp::IsNull(b),
            None => mismatch(),
        },
        "$exists" => match op.as_bool() {
            Some(b) => FilterOp::Exists(b),
            None => mismatch(),
        },
        "$regex" => match op.as_str() {
            // 🟠-17.21 修复：parse 时 dry-run 编译正则 + 限制最大长度，防止 ReDoS。
            // 原先不校验：恶意模式（catastrophic backtracking 如 `((((((.*)*)*)*)*)*)*x`）
            // 可导致 CPU 耗尽/栈溢出。eval 路径（pks_backend/utils/filter.rs）已用
            // RegexBuilder 设 size_limit/dfa_size_limit 防编译期状态爆炸，但 parse 期
            // 不校验意味着编译错误只在 eval 时静默返回"不匹配"（无诊断）。
            // 现在提前 dry-run 编译：失败或超长 → 降级为 Eq(Null)（永不匹配，安全默认）。
            Some(s) if s.len() <= MAX_REGEX_LEN => {
                use regex::RegexBuilder;
                match RegexBuilder::new(s)
                    .size_limit(10 * 1024 * 1024)
                    .dfa_size_limit(10 * 1024 * 1024)
                    .build()
                {
                    Ok(_) => FilterOp::Regex(s.to_string()),
                    Err(e) => {
                        tracing::warn!(
                            pattern = s,
                            error = %e,
                            "$regex pattern compilation failed, degraded to Eq(Null) (never matches)"
                        );
                        mismatch()
                    }
                }
            }
            Some(s) => {
                tracing::warn!(
                    len = s.len(),
                    max = MAX_REGEX_LEN,
                    "$regex pattern too long, degraded to Eq(Null) (never matches)"
                );
                mismatch()
            }
            None => mismatch(),
        },
        "$contains" => match op.as_str() {
            Some(s) => FilterOp::Contains(s.to_string()),
            None => mismatch(),
        },
        "$type" => match op.as_str() {
            Some(s) => FilterOp::Type(s.to_string()),
            None => mismatch(),
        },
        "$all" => match op.as_array() {
            Some(arr) if arr.len() <= MAX_IN_LIST_ITEMS => FilterOp::All(arr.clone()),
            Some(arr) => {
                tracing::warn!(
                    len = arr.len(),
                    max = MAX_IN_LIST_ITEMS,
                    "$all list too long, degraded to Eq(Null) (never matches)"
                );
                mismatch()
            }
            None => mismatch(),
        },
        "$size" => match op.as_u64() {
            Some(n) => FilterOp::Size(n as usize),
            None => mismatch(),
        },
        _ => FilterOp::Eq(op.clone()),
    }
}
