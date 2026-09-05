/// Filter operations and parse_filter
///
/// DSQP 协议过滤器解析模块，提供查询条件解析功能。
use serde_json::Value;

// 重新导出更新操作解析函数
pub use super::update_operations::parse_update_operation;

// ========================================================================
// FilterOp
// ========================================================================

#[derive(Debug, Clone)]
pub enum FilterOp {
    Eq(Value),
    Ne(Value),
    Gt(f64),
    Gte(f64),
    Lt(f64),
    Lte(f64),
    In(Vec<Value>),
    Nin(Vec<Value>),
    Like(String),
    NotLike(String),
    IsNull(bool),
    Exists(bool),
    Regex(String),
    Between(f64, f64),
    /// 字符串包含（纯 substring 匹配，不转正则）
    Contains(String),
    /// 逻辑 NOR（所有条件都不满足）
    Nor(Vec<Vec<(String, FilterOp)>>),
    /// 类型检查（"string", "number", "bool", "array", "null"）
    Type(String),
    /// 数组包含全部指定元素
    All(Vec<Value>),
    /// 数组长度等于指定值
    Size(usize),
    Not(Vec<(String, FilterOp)>),
    Or(Vec<Vec<(String, FilterOp)>>),
    And(Vec<Vec<(String, FilterOp)>>),
    /// 同一值上多个算子的逻辑 AND（如 `{"$gte": 36, "$lt": 48}`）。
    /// SLT commute 实锤修复（2026-09-04）：此前多算子组合不在 Between 白名单时
    /// 「取第一个 + warning」静默丢条件（`$gte:36` 保留、`$lt:48` 丢弃 →
    /// 错误多返回行）。与 And 的区别：And 的分支是 `(字段, op)` 列表（跨字段），
    /// AllOf 是**同一字段**的裸 op 列表，eval 时对同一个值逐个求值。
    AllOf(Vec<FilterOp>),
    // ── v5.0: 空间谓词 ──────────────────────────────────────
    /// 空间包含：几何体的 MBR 完全落在给定 bbox 内
    /// 参数: (xmin, ymin, xmax, ymax)
    Within(f64, f64, f64, f64),
    /// 空间相交：几何体的 MBR 与给定 bbox 相交
    /// 参数: (xmin, ymin, xmax, ymax)
    Intersects(f64, f64, f64, f64),
    /// KNN 近邻查询：找离给定点最近的 k 个条目
    /// 参数: (x, y, k) —— 行级求值恒为 false，需索引支持
    Near(f64, f64, usize),
}

/// 最大递归深度，防止恶意构造的深度嵌套 JSON 导致栈溢出
const MAX_FILTER_DEPTH: usize = 32;

/// PR4 修复：最大总条件数上限，防止宽而浅的过滤器导致内存/CPU 耗尽
const MAX_TOTAL_CONDITIONS: usize = 10_000;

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
    match kind {
        SpatialOpKind::Within => FilterOp::Within(coords[0], coords[1], coords[2], coords[3]),
        SpatialOpKind::Intersects => {
            FilterOp::Intersects(coords[0], coords[1], coords[2], coords[3])
        }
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
    let x = arr[0].as_f64();
    let y = arr[1].as_f64();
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
fn build_simple_op(op_key: &str, op: &Value) -> FilterOp {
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
            match_object_operator(map, value, depth, cond_count)
        }
        _ => FilterOp::Eq(value.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// L261 可达性验证：build_simple_op 收到未知 key 时 fallback 为 Eq(value)。
    #[test]
    fn build_simple_op_unknown_key_falls_back_to_eq() {
        let val = json!("payload");
        let op = build_simple_op("$unknown_future_op", &val);
        match op {
            FilterOp::Eq(ref v) => assert_eq!(v.as_str().unwrap(), "payload"),
            other => panic!("expected Eq(payload), got {:?}", other),
        }
    }

    // ── SLT commute 实锤回归（2026-09-04）：多算子不再「取第一个」丢条件 ──

    #[test]
    fn multi_op_gte_lt_parses_to_allof() {
        // {"$gte":36,"$lt":48} 不在 Between 白名单 → AllOf（两条件都生效）
        let filter = json!({"$gte": 36, "$lt": 48});
        let op = parse_filter("col3", &filter);
        match &op {
            FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
            other => panic!("expected AllOf, got {:?}", other),
        }
        // eval 语义：38 命中、36 命中、35 不命中、48 不命中
        use crate::backend_utils::eval_filter_op;
        use crate::value::CompactValue;
        let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
        assert!(eval(38.0) && eval(36.0));
        assert!(!eval(35.0) && !eval(48.0));
    }

    #[test]
    fn multi_op_gt_gte_parses_to_allof() {
        let filter = json!({"$gt": 57, "$gte": 86});
        let op = parse_filter("col3", &filter);
        match &op {
            FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
            other => panic!("expected AllOf, got {:?}", other),
        }
        use crate::backend_utils::eval_filter_op;
        use crate::value::CompactValue;
        let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
        assert!(eval(86.0));
        assert!(!eval(68.0) && !eval(57.0)); // 68 只满足 $gt:57 不满足 $gte:86
    }

    #[test]
    fn multi_op_gte_lte_still_between() {
        // 白名单组合继续走 Between（zone map 裁剪路径可消费）
        let filter = json!({"$gte": 36, "$lte": 48});
        let op = parse_filter("col3", &filter);
        assert!(matches!(op, FilterOp::Between(36.0, 48.0)));
    }

    #[test]
    fn triple_op_gt_gte_lte_not_collapsed_to_between() {
        // 🔴 回归（SLT index/between/10 实锤）：`$gt:99 + $gte:0 + $lte:90`
        // 此前只要含 gte+lte 就合并 Between(0,90)——多余的 $gt:99 被静默丢弃，
        // 矛盾范围 `col0 > 99 AND col0 <= 90` 错误返回 9 行。修复后恰好互补对
        // 才合并，三算子走 AllOf 精确求值。
        let filter = json!({"$gt": 99, "$gte": 0, "$lte": 90});
        let op = parse_filter("col0", &filter);
        match &op {
            FilterOp::AllOf(ops) => assert_eq!(ops.len(), 3),
            FilterOp::Between(..) => panic!("三算子不得折叠成 Between（丢 $gt）"),
            other => panic!("expected AllOf, got {:?}", other),
        }
        use crate::backend_utils::eval_filter_op;
        use crate::value::CompactValue;
        let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
        // 99<x<=90 恒假；单独看每段都有值满足，但 AND 全空
        assert!(!eval(50.0) && !eval(95.0) && !eval(100.0));
    }

    #[test]
    fn multi_op_gt_lt_open_interval_not_approximated() {
        // 🔴 回归：双开区间不再被近似成闭区间 Between（浮点列边界值会被错误包含）。
        // `x > 0.42 AND x < 24.93`：0.42 与 24.93 本身都不满足谓词。
        let filter = json!({"$gt": 0.42, "$lt": 24.93});
        let op = parse_filter("col1", &filter);
        match &op {
            FilterOp::AllOf(ops) => assert_eq!(ops.len(), 2),
            other => panic!("expected AllOf, got {:?}", other),
        }
        use crate::backend_utils::eval_filter_op;
        use crate::value::CompactValue;
        let eval = |n: f64| eval_filter_op(&CompactValue::F64(n), &op);
        assert!(eval(1.0) && eval(24.92));
        assert!(!eval(0.42) && !eval(24.93), "开区间边界值必须排除");
    }

    // ── v5.0: 空间谓词解析测试 ──

    #[test]
    fn parse_within_correct_bbox() {
        let filter = json!({"$within": [116.3, 39.8, 116.5, 40.0]});
        let op = parse_filter("location", &filter);
        match op {
            FilterOp::Within(x0, y0, x1, y1) => {
                assert!((x0 - 116.3).abs() < 1e-9);
                assert!((y0 - 39.8).abs() < 1e-9);
                assert!((x1 - 116.5).abs() < 1e-9);
                assert!((y1 - 40.0).abs() < 1e-9);
            }
            other => panic!("expected Within, got {:?}", other),
        }
    }

    #[test]
    fn parse_intersects_correct_bbox() {
        let filter = json!({"$intersects": [0.0, 0.0, 10.0, 10.0]});
        let op = parse_filter("rect_col", &filter);
        assert!(matches!(op, FilterOp::Intersects(0.0, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn parse_near_with_k() {
        let filter = json!({"$near": [116.4, 39.9, 5]});
        let op = parse_filter("location", &filter);
        match op {
            FilterOp::Near(x, y, k) => {
                assert!((x - 116.4).abs() < 1e-9);
                assert!((y - 39.9).abs() < 1e-9);
                assert_eq!(k, 5);
            }
            other => panic!("expected Near, got {:?}", other),
        }
    }

    #[test]
    fn parse_near_default_k_is_10() {
        let filter = json!({"$near": [1.0, 2.0]});
        let op = parse_filter("location", &filter);
        match op {
            FilterOp::Near(_, _, k) => assert_eq!(k, 10),
            other => panic!("expected Near, got {:?}", other),
        }
    }

    #[test]
    fn parse_within_wrong_arg_count_degrades() {
        let filter = json!({"$within": [1.0, 2.0, 3.0]});
        let op = parse_filter("loc", &filter);
        match op {
            FilterOp::Eq(ref v) => assert!(v.is_null()),
            other => panic!("expected Eq(Null), got {:?}", other),
        }
    }

    #[test]
    fn parse_near_non_numeric_degrades() {
        let filter = json!({"$near": ["abc", 2.0]});
        let op = parse_filter("loc", &filter);
        match op {
            FilterOp::Eq(ref v) => assert!(v.is_null()),
            other => panic!("expected Eq(Null), got {:?}", other),
        }
    }
}
