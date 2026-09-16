use super::op::{MAX_FILTER_DEPTH, MAX_TOTAL_CONDITIONS};
use serde_json::Value;

use super::op::FilterOp;

pub fn parse_filter(key: &str, value: &Value) -> FilterOp {
    let mut cond_count = 0usize;
    parse_filter_depth(key, value, 0, &mut cond_count)
}

/// 检查逻辑算子分支列表中是否包含 Eq(Null)（深度/条件数超限的降级信号）。
/// 若有，说明整棵子树超出安全上限，父级也应降级。
fn contains_eq_null(branches: &[Vec<(String, FilterOp)>]) -> bool {
    branches.iter().any(|cond_list| {
        cond_list
            .iter()
            .any(|(_, op)| matches!(op, FilterOp::Eq(v) if v.is_null()))
    })
}

/// 解析逻辑算子（$or/$and/$nor）的公共辅助。
///
/// 三者结构完全一致：value 必须是数组，每个元素是对象，对象里的每个 (k,v) 递归 parse。
/// 这里用 match 一次性处理三种算子，避免在主函数里写三份雷同的 if 块（铁律 22）。
fn parse_logical_array_op(
    key: &str,
    value: &Value,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    let items = value.as_array()?;
    let collected: Vec<Vec<(String, FilterOp)>> = items
        .iter()
        .filter_map(|item| {
            item.as_object().map(|obj| {
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect()
            })
        })
        .collect();
    // 安全 propagated：若任何分支因深度/条件数超限降级为 Eq(Null)，
    // 整棵子树超出安全上限，父级也应降级，避免部分解析绕过限制。
    if contains_eq_null(&collected) {
        return Some(FilterOp::Eq(Value::Null));
    }
    // 用 match 而非 if 链：单一表达式，无嵌套，复杂度恒为 1
    Some(match key {
        "$or" => FilterOp::Or(collected),
        "$and" => FilterOp::And(collected),
        "$nor" => FilterOp::Nor(collected),
        _ => return None,
    })
}

/// 检查过滤器总条件数与递归深度上限，超限时降级为 Eq(Null)。
///
/// A-82-2：降级为 Eq(Value::Null) 而非 Eq(整个过滤器对象)，因为正常业务数据极少为 null，
/// 等价于"几乎不匹配"，避免数据污染。
fn check_filter_limits(key: &str, cond_count: &mut usize, depth: usize) -> Option<FilterOp> {
    // PR4: 总条件数限制
    *cond_count += 1;
    if *cond_count > MAX_TOTAL_CONDITIONS {
        tracing::error!(
            key = %key,
            "filter 总条件数超过 {} 上限，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_TOTAL_CONDITIONS
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    // B26: 递归深度限制，防止栈溢出
    if depth >= MAX_FILTER_DEPTH {
        tracing::error!(
            key = %key,
            "filter 嵌套深度超过 {} 层，已降级为 Eq(Null)（永不匹配正常数据）",
            MAX_FILTER_DEPTH
        );
        return Some(FilterOp::Eq(Value::Null));
    }
    None
}

/// 从 Object 格式的算子键里提取嵌套数组/对象，构造 $or/$and/$not。
///
/// 当 $or/$and 传入 Object 格式（如 `{"$or": [...]}`）而非直接数组时，从此对象内部
/// 提取同名键的数组再解析。这是 B6 移除死代码后保留的兼容路径。
fn parse_logical_object_op(
    key: &str,
    map: &serde_json::Map<String, Value>,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    match key {
        "$or" => {
            let arr = map.get("$or")?.as_array()?;
            let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
            if contains_eq_null(&branches) {
                return Some(FilterOp::Eq(Value::Null));
            }
            Some(FilterOp::Or(branches))
        }
        "$and" => {
            let arr = map.get("$and")?.as_array()?;
            let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
            if contains_eq_null(&branches) {
                return Some(FilterOp::Eq(Value::Null));
            }
            Some(FilterOp::And(branches))
        }
        "$not" => {
            let obj = map.get("$not")?.as_object()?;
            Some(FilterOp::Not(
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect(),
            ))
        }
        _ => None,
    }
}

/// 把「对象数组」解析为条件向量列表（$or/$and 共用）。
fn parse_obj_array_of_conditions(
    arr: &[Value],
    depth: usize,
    cond_count: &mut usize,
) -> Vec<Vec<(String, FilterOp)>> {
    arr.iter()
        .filter_map(|item| {
            item.as_object().map(|obj| {
                obj.iter()
                    .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                    .collect()
            })
        })
        .collect()
}

/// 解析单个数值型算子（$gt/$gte/$lt/$lte），类型不匹配时降级为 Eq(Null)。
///
/// BATCH10-🔴-6 审计说明：类型不匹配降级为 Eq(Null) 是刻意设计的权衡。
/// 见 build_simple_op 顶部的详细设计说明。
/// 提取自原主函数中四段完全雷同的 match op.as_f64() 块（铁律 22 去重）。
fn parse_numeric_op(op: &Value, ctor: fn(f64) -> FilterOp, op_name: &str) -> FilterOp {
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
            // A-82-2: 类型不匹配降级为 Eq(Null)（永不匹配）
            tracing::error!("{} 值不是有效数字，降级为 Eq(Null)（永不匹配）", op_name);
            FilterOp::Eq(Value::Null)
        }
    }
}

/// 空间谓词类型标记（供 parse_bbox_op 区分 Within / Intersects）
enum SpatialOpKind {
    Within,
    Intersects,
}

/// 解析 $within / $intersects：需要恰好 4 个数字 [xmin, ymin, xmax, ymax]。
fn parse_bbox_op(arr: &[Value], kind: SpatialOpKind) -> FilterOp {
    if arr.len() != 4 {
        tracing::error!(
            "空间谓词需要恰好 4 个数字 [xmin,ymin,xmax,ymax]，实际 {} 个，降级为 Eq(Null)",
            arr.len()
        );
        return FilterOp::Eq(Value::Null);
    }
    let coords: Vec<f64> = arr.iter().filter_map(|v| v.as_f64()).collect();
    if coords.len() != 4 {
        tracing::error!("空间谓词参数含非数字，降级为 Eq(Null)");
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
fn parse_near_op(arr: &[Value]) -> FilterOp {
    if arr.len() < 2 || arr.len() > 3 {
        tracing::error!(
            "$near 需要 [x, y] 或 [x, y, k]，实际 {} 个元素，降级为 Eq(Null)",
            arr.len()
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
            tracing::error!("$near 坐标参数含非数字，降级为 Eq(Null)");
            FilterOp::Eq(Value::Null)
        }
    }
}

/// 解析 $between：需要恰好 2 个数字元素，否则降级为 Eq(Null)。
fn parse_between_op(arr: &[Value]) -> FilterOp {
    // B25: $between 需要恰好 2 个元素，不能静默忽略多余参数。
    if arr.len() != 2 {
        tracing::error!(
            "$between 需要恰好两个数字参数，实际: {:?}，降级为 Eq(Null)（永不匹配）",
            arr
        );
        return FilterOp::Eq(Value::Null);
    }
    let lo = arr.first().and_then(|v| v.as_f64());
    let hi = arr.get(1).and_then(|v| v.as_f64());
    match (lo, hi) {
        (Some(lo), Some(hi)) => FilterOp::Between(lo, hi),
        _ => {
            // A-82-2: 参数无效降级为 Eq(Null) 而非 Eq(整个过滤器对象)
            tracing::error!(
                "$between 需要两个数字参数，实际: {:?}，降级为 Eq(Null)（永不匹配）",
                arr
            );
            FilterOp::Eq(Value::Null)
        }
    }
}

/// 根据 Object 内的算子键匹配对应的 FilterOp。
///
/// 用对 key 的 match 替代原来 ~15 个 `else if let Some(op) = map.get(...)` 分支，
/// 把认知复杂度从 42 压到个位数。遇到不认识的键返回 None，由调用方回退到 Eq(value)。
///
/// 安全修复：当 filter 对象包含**多个**数值/比较运算符（如 `{"$gte": 30, "$lte": 40}`），
/// 必须全部满足（AND 语义）。修复前只取第一个 return，丢弃后续运算符，
/// 导致 `30 <= age <= 40` 实际只执行了 `age >= 30`。
fn match_object_operator(
    map: &serde_json::Map<String, Value>,
    value: &Value,
    depth: usize,
    cond_count: &mut usize,
) -> FilterOp {
    // 数值/范围运算符（$gt/$gte/$lt/$lte/$between），支持多键 AND 组合
    if let Some(op) = try_numeric_ops(map) {
        return op;
    }

    // v5.0: 空间谓词
    if let Some(op) = try_spatial_op(map) {
        return op;
    }

    // 剩余算子均为「取值→构造」的简单映射，用 match 一次分发
    for (op_key, mapped) in [
        ("$in", map.get("$in")),
        ("$nin", map.get("$nin")),
        ("$ne", map.get("$ne")),
        ("$like", map.get("$like")),
        ("$not_like", map.get("$not_like")),
        ("$is_null", map.get("$is_null")),
        ("$exists", map.get("$exists")),
        ("$regex", map.get("$regex")),
        ("$contains", map.get("$contains")),
        ("$type", map.get("$type")),
        ("$all", map.get("$all")),
        ("$size", map.get("$size")),
    ] {
        if let Some(op) = mapped {
            return build_simple_op(op_key, op);
        }
    }

    // $nor 在 Object 分支也支持（从对象内取数组）
    if let Some(op) = try_nor_op(map, depth, cond_count) {
        return op;
    }

    // 无任何已知算子键：整体作为等值匹配
    FilterOp::Eq(value.clone())
}

/// 收集并合并数值/范围运算符（$gt/$gte/$lt/$lte/$between）。
/// - 单个 → 直接返回
/// - $gte+$lte → Between 闭区间；$gt+$lt 双开区间不合并（落 AllOf 精确求值）
/// - 其他多运算符组合 → 取第一个 + warning
/// - 无 → None（继续后续算子匹配）
fn try_numeric_ops(map: &serde_json::Map<String, Value>) -> Option<FilterOp> {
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
        "filter 含多个数值运算符，合成 AllOf（同值 AND）"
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
fn numeric_to_between(numeric_ops: &[FilterOp]) -> Option<FilterOp> {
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
    None
}

/// v5.0: 空间谓词（$within/$intersects/$near）。命中返回对应 FilterOp，否则 None。
fn try_spatial_op(map: &serde_json::Map<String, Value>) -> Option<FilterOp> {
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

/// $nor 在 Object 分支也支持（从对象内取数组）。无 $nor 键返回 None。
fn try_nor_op(
    map: &serde_json::Map<String, Value>,
    depth: usize,
    cond_count: &mut usize,
) -> Option<FilterOp> {
    let arr = map.get("$nor").and_then(|v| v.as_array())?;
    let branches = parse_obj_array_of_conditions(arr, depth, cond_count);
    if contains_eq_null(&branches) {
        Some(FilterOp::Eq(Value::Null))
    } else {
        Some(FilterOp::Nor(branches))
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
pub(super) fn build_simple_op(op_key: &str, op: &Value) -> FilterOp {
    // 类型不匹配时的安全降级：等值匹配 Null（永不命中非 null 值）
    let mismatch = || FilterOp::Eq(Value::Null);
    // 安全防护（Bug 8）：$in/$nin/$all 数组元素上限，防止 50 万元素的
    // 巨大数组导致内存/CPU 耗尽（每个元素都要与每行做 eq_json 比较）。
    const MAX_IN_LIST_ITEMS: usize = 10_000;
    // 🟠-17.21：$regex 模式最大长度（字符数），防止超长正则 DoS。
    const MAX_REGEX_LEN: usize = 256;
    match op_key {
        "$in" => match op.as_array() {
            Some(arr) if arr.len() <= MAX_IN_LIST_ITEMS => FilterOp::In(arr.clone()),
            Some(arr) => {
                tracing::warn!(
                    len = arr.len(),
                    "$in 列表过长（max {}），降级为 Eq(Null)（永不匹配）",
                    MAX_IN_LIST_ITEMS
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
                    "$nin 列表过长（max {}），降级为 Eq(Null)（永不匹配）",
                    MAX_IN_LIST_ITEMS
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
                            "$regex 模式编译失败，降级为 Eq(Null)（永不匹配）"
                        );
                        mismatch()
                    }
                }
            }
            Some(s) => {
                tracing::warn!(
                    len = s.len(),
                    "$regex 模式过长（max {} 字符），降级为 Eq(Null)（永不匹配）",
                    MAX_REGEX_LEN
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
                    "$all 列表过长（max {}），降级为 Eq(Null)（永不匹配）",
                    MAX_IN_LIST_ITEMS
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

fn parse_filter_depth(key: &str, value: &Value, depth: usize, cond_count: &mut usize) -> FilterOp {
    // 上限检查：超限则直接降级，不再继续解析
    if let Some(fallback) = check_filter_limits(key, cond_count, depth) {
        return fallback;
    }
    // 顶层逻辑算子：value 为数组形式（标准用法）
    if let Some(op) = parse_logical_array_op(key, value, depth, cond_count) {
        return op;
    }
    // Object 形式的算子解析
    match value {
        Value::Object(map) => {
            // Object 内嵌同名键的兼容路径（$or/$and 传入 Object 而非 Array）
            if let Some(op) = parse_logical_object_op(key, map, depth, cond_count) {
                return op;
            }
            // 顶层 $not 标准形态：{"$not": {cond}}——key 即逻辑关键字，value 本身
            // 就是条件对象（parse_logical_object_op 只认内嵌同名键的双重嵌套形态，
            // 标准形态会落入 Eq(整对象)；块路径对 Eq+未知键是"跳过放行"，
            // 行过滤静默全放行）。$or/$and/$nor 的标准形态是数组，由上方
            // parse_logical_array_op 覆盖；$not 的标准形态是单对象，仅此分支处理。
            // guard 必须是"不含同名键"：含 "$not" 键且值为对象的已由
            // parse_logical_object_op 消费；含 "$not" 键但值为非对象的畸形输入
            // （如 {"$not": {"$not": "str"}}）保持 Eq(整对象) 降级——若塞进 Not，
            // row.get("$not")=None → all=false → 取反成"匹配所有行"，方向不安全。
            if key == "$not" && !map.contains_key("$not") {
                return FilterOp::Not(
                    map.iter()
                        .map(|(k, v)| (k.clone(), parse_filter_depth(k, v, depth + 1, cond_count)))
                        .collect(),
                );
            }
            match_object_operator(map, value, depth, cond_count)
        }
        _ => FilterOp::Eq(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn is_never_match(op: &FilterOp) -> bool {
        matches!(op, FilterOp::Eq(Value::Null))
    }

    // ===== mutants grad2 补测（plan41 第 37 轮）：build_simple_op 降级矩阵 =====
    // 首跑 missed 32 条集中在各操作符的类型不匹配降级分支（mismatch = Eq(Null)）。

    #[test]
    fn build_simple_op_type_mismatch_degrades_to_never_match() {
        // 每个操作符的非法值类型 → Eq(Null)（永不匹配，安全默认）
        assert!(is_never_match(&build_simple_op("$in", &json!("not-array"))));
        assert!(is_never_match(&build_simple_op("$nin", &json!(42))));
        assert!(is_never_match(&build_simple_op("$like", &json!(1))));
        assert!(is_never_match(&build_simple_op("$not_like", &json!([1]))));
        assert!(is_never_match(&build_simple_op("$is_null", &json!("yes"))));
        assert!(is_never_match(&build_simple_op("$exists", &json!(1))));
        assert!(is_never_match(&build_simple_op("$contains", &json!(1))));
        assert!(is_never_match(&build_simple_op("$type", &json!(1))));
        assert!(is_never_match(&build_simple_op("$regex", &json!(1))));
    }

    #[test]
    fn build_simple_op_happy_paths() {
        assert!(matches!(build_simple_op("$in", &json!([1, 2])), FilterOp::In(_)));
        assert!(matches!(build_simple_op("$nin", &json!([1])), FilterOp::Nin(_)));
        assert!(matches!(build_simple_op("$ne", &json!(5)), FilterOp::Ne(_)));
        assert!(matches!(build_simple_op("$like", &json!("a%")), FilterOp::Like(_)));
        assert!(matches!(build_simple_op("$not_like", &json!("a%")), FilterOp::NotLike(_)));
        assert!(matches!(build_simple_op("$is_null", &json!(true)), FilterOp::IsNull(true)));
        assert!(matches!(build_simple_op("$exists", &json!(false)), FilterOp::Exists(false)));
        assert!(matches!(build_simple_op("$contains", &json!("x")), FilterOp::Contains(_)));
        assert!(matches!(build_simple_op("$type", &json!("number")), FilterOp::Type(_)));
        assert!(matches!(build_simple_op("$all", &json!([1])), FilterOp::All(_)));
    }

    #[test]
    fn build_simple_op_regex_dry_run_guards() {
        // 🟠-17.21 parse 期防护：合法 → Regex；编译失败/超长 → Eq(Null)
        assert!(matches!(build_simple_op("$regex", &json!("^ab+c$")), FilterOp::Regex(_)));
        assert!(is_never_match(&build_simple_op("$regex", &json!("(?P<"))));
        assert!(is_never_match(&build_simple_op("$regex", &json!("a".repeat(300)))));
        // 256 边界内合法模式正常通过
        assert!(matches!(
            build_simple_op("$regex", &json!(format!("^{}$", "a".repeat(200)))),
            FilterOp::Regex(_)
        ));
        // size_limit 边界：a{20000} 编译体积约 40KB+（10MB 内正常，
        // 10*1024+1024=11264 / 10+1024+1024 等算术 mutant 下编译失败→Eq(Null)）
        assert!(
            matches!(build_simple_op("$regex", &json!("a{20000}")), FilterOp::Regex(_)),
            "a{{20000}} 编译体积远小于 10MB size_limit，应正常编译"
        );
        // 1MB mutant 杀手：a{200000} 编译体积 1-2MB（10MB 内正常，
        // 10+1024*1024≈1MB mutant 下编译失败→Eq(Null)）
        assert!(
            matches!(build_simple_op("$regex", &json!("a{200000}")), FilterOp::Regex(_)),
            "a{{200000}} 编译体积在 10MB size_limit 内，应正常编译"
        );
    }

    #[test]
    fn build_simple_op_in_list_limit_guard() {
        // Bug 8 防护：>10000 元素降级 Eq(Null)；恰边界 10000 正常
        let huge: Vec<Value> = (0..10_001).map(Value::from).collect();
        assert!(is_never_match(&build_simple_op("$in", &Value::Array(huge))));
        let ok: Vec<Value> = (0..10_000).map(Value::from).collect();
        assert!(matches!(build_simple_op("$in", &Value::Array(ok)), FilterOp::In(_)));
        // $all 同款上限
        let huge_all: Vec<Value> = (0..10_001).map(Value::from).collect();
        assert!(is_never_match(&build_simple_op("$all", &Value::Array(huge_all))));
    }

    #[test]
    fn parse_numeric_op_string_coercion_and_mismatch() {
        // DSQP §7.1：字符串数字 parse 期转数值（eval 链零改动）
        assert!(matches!(
            parse_numeric_op(&json!("26"), FilterOp::Gt, "$gt"),
            FilterOp::Gt(v) if v == 26.0
        ));
        assert!(matches!(
            parse_numeric_op(&json!(26), FilterOp::Lt, "$lt"),
            FilterOp::Lt(v) if v == 26.0
        ));
        // A-82-2：非数字 → Eq(Null)（永不匹配）
        assert!(is_never_match(&parse_numeric_op(&json!("abc"), FilterOp::Gt, "$gt")));
        assert!(is_never_match(&parse_numeric_op(&json!([1]), FilterOp::Gt, "$gt")));
    }

    #[test]
    fn parse_near_op_forms_and_guards() {
        // [x,y] 默认 k=10；[x,y,k] 自定义
        assert!(matches!(
            parse_near_op(json!([1.0, 2.0]).as_array().unwrap()),
            FilterOp::Near(1.0, 2.0, 10)
        ));
        assert!(matches!(
            parse_near_op(json!([1.0, 2.0, 50]).as_array().unwrap()),
            FilterOp::Near(1.0, 2.0, 50)
        ));
        // 元素数非法 / 坐标非数字 → Eq(Null)
        assert!(is_never_match(&parse_near_op(json!([1.0]).as_array().unwrap())));
        assert!(is_never_match(
            &parse_near_op(json!([1.0, 2.0, 3.0, 4.0]).as_array().unwrap())
        ));
        assert!(is_never_match(&parse_near_op(json!(["a", "b"]).as_array().unwrap())));
    }

    #[test]
    fn parse_logical_array_op_shapes() {
        let mut cond = 0usize;
        // 数组 of object → Or（组间 OR）
        let or = parse_logical_array_op(
            "$or",
            &json!([{"age": {"$gt": 18}}, {"city": "BJ"}]),
            0,
            &mut cond,
        );
        assert!(matches!(or, Some(FilterOp::Or(_))));
        // $and 同款
        let and = parse_logical_array_op(
            "$and",
            &json!([{"age": {"$gt": 18}}, {"city": "BJ"}]),
            0,
            &mut cond,
        );
        assert!(matches!(and, Some(FilterOp::And(_))));
        // 非数组 → None（落回其他解析路径）
        assert!(parse_logical_array_op("$or", &json!("x"), 0, &mut cond).is_none());
    }
    // ===== 59 missed 第二批补测（第 37 轮四续）=====

    #[test]
    fn parse_logical_array_op_nor_arm() {
        let mut cond = 0usize;
        let nor = parse_logical_array_op(
            "$nor",
            &json!([{"age": {"$gt": 18}}]),
            0,
            &mut cond,
        );
        assert!(matches!(nor, Some(FilterOp::Nor(_))), "$nor 数组应产出 Nor");
    }

    #[test]
    fn check_filter_limits_exact_boundary() {
        // 63 行 > 与 >= mutant 区分输入：cond_count 恰达 MAX 时（第 MAX 次）
        // 正常语义 > 不触发（只在 MAX+1 次触发），>= mutant 会提前触发
        let mut cond = MAX_TOTAL_CONDITIONS - 1;
        let r = check_filter_limits("k", &mut cond, 0);
        assert!(r.is_none(), "第 MAX 次调用（count==MAX）不应触发上限（>语义）");
        assert_eq!(cond, MAX_TOTAL_CONDITIONS);
        // 第 MAX+1 次触发降级
        let r2 = check_filter_limits("k", &mut cond, 0);
        assert!(r2.is_some(), "第 MAX+1 次调用应触发上限降级");
    }

    #[test]
    fn check_filter_limits_depth_boundary() {
        // 72 行 >= 与 < mutant：depth 恰为 MAX_FILTER_DEPTH 时触发
        let mut cond = 0usize;
        let r = check_filter_limits("k", &mut cond, MAX_FILTER_DEPTH);
        assert!(r.is_some(), "depth == MAX_FILTER_DEPTH 应触发降级");
        let r2 = check_filter_limits("k", &mut cond, MAX_FILTER_DEPTH - 1);
        assert!(r2.is_none(), "depth == MAX-1 不应触发");
    }

    #[test]
    fn check_filter_limits_increments_counter() {
        // 检查调用递增计数器（而非触发上限）
        let mut cond = 0usize;
        // 前 5 次不触发上限（MAX_TOTAL_CONDITIONS=10000）
        for _ in 0..5 {
            let r = check_filter_limits("k", &mut cond, 0);
            assert!(r.is_none(), "前几次应返回 None（未超限）");
        }
        assert_eq!(cond, 5, "每次调用 cond_count += 1");
        // 第 10001 次才触发上限（10000 + 1）
        for i in 5..10002 {
            let r = check_filter_limits("k", &mut cond, 0);
            if i == 10001 {
                assert!(matches!(r, Some(FilterOp::Eq(Value::Null))), "第10001次应触发上限");
            }
        }
    }
    #[test]
    fn check_filter_limits_depth_cap() {
        // depth >= MAX_FILTER_DEPTH 时降级（replace >= with < mutant）
        let mut cond = 0usize;
        // 模拟递归深度超限（MAX_FILTER_DEPTH 约 32-64，测 100 层）
        let r = check_filter_limits("k", &mut cond, 200);
        assert!(matches!(r, Some(FilterOp::Eq(Value::Null))), "深度超限应降级");
    }

    #[test]
    fn parse_logical_object_op_all_arms() {
        let mut cond = 0usize;
        // $or Object 形态
        let or_map = json!({"$or": [{"a": 1}]}).as_object().unwrap().clone();
        assert!(matches!(
            parse_logical_object_op("$or", &or_map, 0, &mut cond),
            Some(FilterOp::Or(_))
        ));
        // $and Object 形态
        let and_map = json!({"$and": [{"a": 1}]}).as_object().unwrap().clone();
        assert!(matches!(
            parse_logical_object_op("$and", &and_map, 0, &mut cond),
            Some(FilterOp::And(_))
        ));
        // $not Object 形态
        let not_map = json!({"$not": {"a": 1}}).as_object().unwrap().clone();
        assert!(matches!(
            parse_logical_object_op("$not", &not_map, 0, &mut cond),
            Some(FilterOp::Not(_))
        ));
        // 未知 key → None
        assert!(parse_logical_object_op("$whatever", &or_map, 0, &mut cond).is_none());
    }

    #[test]
    fn parse_logical_object_op_eq_null_contagion() {
        let mut cond = 0usize;
        // 含 Eq(Null) 分支的 $or → contains_eq_null 触发整体降级 Eq(Null)
        let map = json!({"$or": [{"a": null}]}).as_object().unwrap().clone();
        let op = parse_logical_object_op("$or", &map, 0, &mut cond);
        assert!(matches!(op, Some(FilterOp::Eq(Value::Null))), "Eq(Null) 传染");
    }

    // ===== 顶层 $not 三形态回归（6beb2a43 守卫写反成死代码的教训）=====

    #[test]
    fn top_level_not_standard_form_parses_to_not() {
        // 标准形态 {"$not": {cond}}：value 即条件对象 → Not([(score, Eq(30))])
        let op = parse_filter("$not", &json!({"score": 30}));
        match op {
            FilterOp::Not(conds) => {
                assert_eq!(conds.len(), 1);
                assert_eq!(conds[0].0, "score");
                assert!(matches!(conds[0].1, FilterOp::Eq(ref v) if v == &json!(30)));
            }
            other => panic!("标准形态应产出 Not，实际 {:?}", other),
        }
    }

    #[test]
    fn top_level_not_with_range_cond_parses_to_not() {
        // 标准形态 + 范围子条件：内层照常走 match_object_operator → Gte
        let op = parse_filter("$not", &json!({"score": {"$gte": 30}}));
        match op {
            FilterOp::Not(conds) => {
                assert!(matches!(conds[0].1, FilterOp::Gte(v) if v == 30.0));
            }
            other => panic!("标准形态(范围)应产出 Not，实际 {:?}", other),
        }
    }

    #[test]
    fn top_level_not_malformed_inner_stays_eq() {
        // 畸形输入 {"$not": {"$not": "str"}}（内层同名键非对象）：
        // parse_logical_object_op 返回 None，guard 排除 → Eq(整对象) 降级，
        // 不得产出 Not（否则 row.get("$not")=None 取反成"匹配所有行"）
        let op = parse_filter("$not", &json!({"$not": "str"}));
        assert!(
            matches!(op, FilterOp::Eq(ref v) if v == &json!({"$not": "str"})),
            "畸形输入应保持 Eq(整对象) 降级"
        );
    }

    #[test]
    fn top_level_not_double_nested_object_form_still_not() {
        // 双重嵌套对象形态（兼容路径）：仍由 parse_logical_object_op 消费
        let op = parse_filter("$not", &json!({"$not": {"score": 30}}));
        assert!(matches!(op, FilterOp::Not(_)), "双重嵌套对象形态应产出 Not");
    }

    #[test]
    fn top_level_not_non_object_value_stays_eq() {
        // 非对象值 {"$not": "str"}：不进 Object 分支 → Eq(整值)
        let op = parse_filter("$not", &json!("str"));
        assert!(matches!(op, FilterOp::Eq(ref v) if v == &json!("str")));
    }

    #[test]
    fn parse_between_op_both_bounds() {
        // (Some, Some) match arm + 恰 2 元素边界（!= -> == mutant）
        assert!(matches!(
            parse_between_op(json!([1.0, 10.0]).as_array().unwrap()),
            FilterOp::Between(lo, hi) if lo == 1.0 && hi == 10.0
        ));
        // 非 2 元素 → Eq(Null)
        assert!(is_never_match(&parse_between_op(json!([1.0]).as_array().unwrap())));
        assert!(is_never_match(&parse_between_op(json!([1.0, 2.0, 3.0]).as_array().unwrap())));
        // 元素非数字 → Eq(Null)
        assert!(is_never_match(&parse_between_op(json!(["a", 2.0]).as_array().unwrap())));
    }

    #[test]
    fn try_nor_op_object_form() {
        let mut cond = 0usize;
        let map = json!({"$nor": [{"a": 1}]}).as_object().unwrap().clone();
        assert!(matches!(try_nor_op(&map, 0, &mut cond), Some(FilterOp::Nor(_))));
        // 无 $nor 键 → None
        let empty = json!({"a": 1}).as_object().unwrap().clone();
        assert!(try_nor_op(&empty, 0, &mut cond).is_none());
    }

    #[test]
    fn build_simple_op_all_list_limit_guard() {
        // match guard arr.len() <= MAX_IN_LIST_ITEMS（replace with true mutant）
        let ok: Vec<Value> = (0..10_000).map(Value::from).collect();
        assert!(matches!(build_simple_op("$all", &Value::Array(ok)), FilterOp::All(_)));
    }

    #[test]
    fn build_simple_op_regex_size_limit_arithmetic() {
        // 481 行 10 * 1024 * 1024 算术 mutants：合法模式必须编译成功返回 Regex
        assert!(matches!(
            build_simple_op("$regex", &json!("^(a|b)+c$")),
            FilterOp::Regex(_)
        ));
        assert!(matches!(
            build_simple_op("$regex", &json!("(?i)hello")),
            FilterOp::Regex(_)
        ));
    }
}
